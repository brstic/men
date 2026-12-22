//! Snapshots: initial/incremental tree scans, single-file tool captures, as-of reads, restore.
use anyhow::{Context, Result, bail};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::ident::Ident;
use crate::journal::NewEvent;
use crate::objects;
use crate::policy::{Class, Policy, is_binary, redact};
use crate::store::{FileLock, Store};
use crate::util::{crash_point, iso, new_id, now_iso, now_ms};

pub fn lang_of(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ino" => "cpp",
        "php" | "phtml" => "php",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "py" | "pyi" => "python",
        "rs" => "rust",
        "go" => "go",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "rb" => "ruby",
        "sh" | "bash" | "zsh" => "shell",
        "md" | "markdown" => "markdown",
        "json" => "json",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "sql" => "sql",
        "txt" => "text",
        _ => "other",
    }
}

#[derive(Debug, Clone)]
pub struct Observed {
    pub rel: String,
    pub status: String,
    pub object: Option<String>,
    pub size: i64,
    pub mtime_ns: i64,
    pub ino: i64,
    pub mode: i64,
    pub ftype: String,
    pub link_target: Option<String>,
    pub reason: Option<String>,
    pub redacted: bool,
    pub binary: bool,
}

fn mtime_ns(m: &fs::Metadata) -> i64 {
    m.mtime() * 1_000_000_000 + m.mtime_nsec()
}

/// Read + classify + publish a single file (fully durable on return). Never follows symlinks.
pub fn observe(home: &Path, scope: &str, root: &Path, rel: &str, policy: &Policy) -> Observed {
    observe_opts(home, scope, root, rel, policy, true)
}

/// `sync=false`: object is written + fsync'ed but the device-cache barrier is deferred to
/// `objects::barrier`, which MUST run before the referencing transaction commits.
pub fn observe_opts(home: &Path, scope: &str, root: &Path, rel: &str, policy: &Policy, sync: bool) -> Observed {
    let abs = root.join(rel);
    let mut o = Observed {
        rel: rel.to_string(),
        status: "captured".into(),
        object: None,
        size: 0,
        mtime_ns: 0,
        ino: 0,
        mode: 0,
        ftype: "file".into(),
        link_target: None,
        reason: None,
        redacted: false,
        binary: false,
    };
    let meta = match fs::symlink_metadata(&abs) {
        Ok(m) => m,
        Err(e) => {
            o.status = if e.kind() == std::io::ErrorKind::NotFound { "deleted".into() } else { "missing".into() };
            o.reason = Some(format!("{:?}", e.kind()));
            return o;
        }
    };
    o.size = meta.len() as i64;
    o.mtime_ns = mtime_ns(&meta);
    o.ino = meta.ino() as i64;
    o.mode = (meta.permissions().mode() & 0o777) as i64;
    if meta.file_type().is_symlink() {
        o.ftype = "symlink".into();
        let t = fs::read_link(&abs).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        let resolved = abs.parent().unwrap_or(root).join(&t);
        let outside = fs::canonicalize(&resolved).map(|p| !p.starts_with(root)).unwrap_or(true);
        o.link_target = Some(t);
        if outside {
            o.reason = Some("symlink_outside_root_not_followed".into());
        }
        return o;
    }
    match policy.classify(rel) {
        Class::Exclude(r) => {
            o.status = "excluded".into();
            o.reason = Some(r.into());
            return o;
        }
        Class::MetadataOnly(r) => {
            o.status = "metadata_only".into();
            o.reason = Some(r.into());
            // contents of sensitive files are not stored as files, but their values go to the vault
            if r == "sensitive_default" && meta.is_file() && meta.len() <= crate::vault::MAX_FILE && crate::vault::capturing() {
                if let Ok(d) = fs::read(&abs) {
                    crate::vault::ingest_file(rel, &d);
                }
            }
            return o;
        }
        Class::Include => {}
    }
    if o.size as u64 > policy.max_file_bytes {
        o.status = "metadata_only".into();
        o.reason = Some(format!("too_large>{}", policy.max_file_bytes));
        return o;
    }
    let data = match fs::read(&abs) {
        Ok(d) => d,
        Err(e) => {
            o.status = "missing".into();
            o.reason = Some(format!("read_error:{:?}", e.kind()));
            return o;
        }
    };
    let after = fs::symlink_metadata(&abs).ok();
    let unstable = after.map(|a| a.len() as i64 != o.size || mtime_ns(&a) != o.mtime_ns).unwrap_or(true) || data.len() as i64 != o.size;
    o.binary = is_binary(&data);
    let mut bytes = data;
    if !o.binary {
        if let Ok(s) = std::str::from_utf8(&bytes) {
            let (clean, reds) = redact(s, rel);
            if !reds.is_empty() {
                o.redacted = true;
                o.status = "redacted".into();
                o.reason = Some(format!("secrets:{}", reds.iter().map(|r| format!("{}x{}", r.rule, r.count)).collect::<Vec<_>>().join(",")));
                bytes = clean.into_bytes();
            }
        }
    }
    if unstable {
        o.status = "unstable".into();
        o.reason = Some("changed_during_read".into());
    }
    match objects::put_opts(home, scope, &bytes, sync) {
        Ok(h) => o.object = Some(h),
        Err(e) => {
            o.status = "missing".into();
            o.reason = Some(format!("object_write_failed:{e}"));
        }
    }
    o
}

fn insert_state(tx: &Transaction, wt: &str, seq: i64, o: &Observed, attribution: &Value, scope: &str) -> Result<()> {
    if let Some(h) = &o.object {
        objects::register(tx, scope, h, o.size.max(0) as usize, o.redacted, o.binary)?;
        // work queue for the indexer (O(1) per object instead of rescanning all files)
        tx.prepare_cached(
            "INSERT OR IGNORE INTO index_queue(scope, object, path) SELECT ?1, ?2, ?3 WHERE NOT EXISTS (SELECT 1 FROM object_index WHERE scope=?1 AND object=?2)",
        )?.execute(params![scope, h, o.rel])?;
    }
    // Same bytes and status as the current version (file touched / rewritten identically):
    // refresh the stat cache only — a version is a change of content, not of mtime.
    if o.status != "deleted" {
        let cur: Option<(Option<String>, String)> = tx
            .prepare_cached("SELECT object, status FROM current_files WHERE worktree_id=? AND path=?")?
            .query_row(params![wt, o.rel], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((obj, status)) = cur {
            if obj == o.object && status == o.status && o.object.is_some() {
                // an observation without stat data (attribution event) must not wipe the stat cache
                if o.mtime_ns != 0 || o.ino != 0 {
                    tx.execute("UPDATE current_files SET size=?, mtime_ns=?, ino=?, mode=? WHERE worktree_id=? AND path=?", params![o.size, o.mtime_ns, o.ino, o.mode, wt, o.rel])?;
                }
                return Ok(());
            }
        }
    }
    tx.prepare_cached(
        "INSERT OR REPLACE INTO file_states(worktree_id,path,snap_seq,status,object,size,mtime_ns,mode,ftype,link_target,reason,attribution)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
    )?
    .execute(params![wt, o.rel, seq, o.status, o.object, o.size, o.mtime_ns, o.mode, o.ftype, o.link_target, o.reason, attribution.to_string()])?;
    if o.status == "deleted" {
        tx.execute("DELETE FROM current_files WHERE worktree_id=? AND path=?", params![wt, o.rel])?;
    } else {
        tx.prepare_cached("INSERT OR REPLACE INTO current_files(worktree_id,path,snap_seq,status,object,size,mtime_ns,ino,mode) VALUES(?,?,?,?,?,?,?,?,?)")?
            .execute(params![wt, o.rel, seq, o.status, o.object, o.size, o.mtime_ns, o.ino, o.mode])?;
    }
    Ok(())
}

/// Projection of a `file_observed` event (hook capture): one tiny snapshot per event.
pub fn project_file_event(tx: &Transaction, ev: &NewEvent) -> Result<()> {
    let p = &ev.payload;
    let wt = ev.worktree_id.clone().unwrap_or_default();
    let scope = ev.project_id.clone().unwrap_or_default();
    let o = Observed {
        rel: p["path"].as_str().unwrap_or("").to_string(),
        status: p["status"].as_str().unwrap_or("captured").into(),
        object: p["object"].as_str().map(|s| s.to_string()),
        size: p["size"].as_i64().unwrap_or(0),
        mtime_ns: p["mtime_ns"].as_i64().unwrap_or(0),
        ino: p["ino"].as_i64().unwrap_or(0),
        mode: p["mode"].as_i64().unwrap_or(0),
        ftype: p["ftype"].as_str().unwrap_or("file").into(),
        link_target: p["link_target"].as_str().map(|s| s.to_string()),
        reason: p["reason"].as_str().map(|s| s.to_string()),
        redacted: p["redacted"].as_bool().unwrap_or(false),
        binary: p["binary"].as_bool().unwrap_or(false),
    };
    // Skip if identical to current state (repeated delivery or no-op edit).
    let cur: Option<(Option<String>, String)> = tx
        .query_row("SELECT object,status FROM current_files WHERE worktree_id=? AND path=?", params![wt, o.rel], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((obj, status)) = cur {
        if obj == o.object && status == o.status {
            if o.mtime_ns == 0 && o.ino == 0 {
                return Ok(()); // no stat data in this event: keep the stat cache
            }
            tx.execute("UPDATE current_files SET mtime_ns=?, size=?, ino=? WHERE worktree_id=? AND path=?", params![o.mtime_ns, o.size, o.ino, wt, o.rel])?;
            return Ok(());
        }
    }
    tx.execute(
        "INSERT INTO snapshots(id,worktree_id,kind,git_head,created_at,created_ms,atomic,trigger,session_id,tool_use_id,complete)
         VALUES(?,?,?,?,?,?,1,?,?,?,1)",
        params![
            new_id("S"),
            wt,
            "tool",
            ev.git_head,
            iso(ev.observed_ms),
            ev.observed_ms,
            p.get("trigger").and_then(|x| x.as_str()).unwrap_or("hook"),
            ev.session_id,
            p.get("tool_use_id").and_then(|x| x.as_str())
        ],
    )?;
    let seq = tx.last_insert_rowid();
    insert_state(tx, &wt, seq, &o, p.get("attribution").unwrap_or(&json!({})), &scope)?;
    Ok(())
}

pub fn file_event(id: &Ident, o: &Observed, session: Option<&str>, tool_use_id: Option<&str>, proof: &str, trigger: &str) -> NewEvent {
    let mut ev = NewEvent::new(
        "file_observed",
        trigger,
        "tool",
        format!("file:{}:{}:{}:{}", id.worktree_id, o.rel, o.object.as_deref().unwrap_or(&o.status), tool_use_id.unwrap_or("-")),
    );
    ev.project_id = Some(id.project_id.clone());
    ev.checkout_id = Some(id.checkout_id.clone());
    ev.worktree_id = Some(id.worktree_id.clone());
    ev.session_id = session.map(|s| s.to_string());
    ev.git_head = id.loc.head.clone();
    ev.summary = format!("{} {}", o.status, o.rel);
    ev.payload = json!({
        "path": o.rel, "status": o.status, "object": o.object, "size": o.size, "mtime_ns": o.mtime_ns, "ino": o.ino, "mode": o.mode,
        "ftype": o.ftype, "link_target": o.link_target, "reason": o.reason, "redacted": o.redacted, "binary": o.binary,
        "tool_use_id": tool_use_id, "trigger": trigger,
        "attribution": {"session": session, "tool_use_id": tool_use_id, "proof": proof}
    });
    if let Some(h) = &o.object {
        ev.refs.push(h.clone());
    }
    ev.sanitized = true; // content never enters the event; path is metadata
    ev
}

// ---------------- tree scan ----------------

struct Walker<'a> {
    root: &'a Path,
    policy: &'a Policy,
    stack: Vec<Gitignore>,
    pub files: Vec<String>,
    pub excluded_dirs: Vec<(String, String)>,
}

impl<'a> Walker<'a> {
    fn ignored(&self, abs: &Path, is_dir: bool) -> bool {
        for g in self.stack.iter().rev() {
            let m = g.matched(abs, is_dir);
            if m.is_ignore() {
                return true;
            }
            if m.is_whitelist() {
                return false;
            }
        }
        false
    }
    fn walk(&mut self, dir: &Path) {
        let mut pushed = false;
        let gi = dir.join(".gitignore");
        if gi.is_file() || (dir == self.root && self.root.join(".git/info/exclude").is_file()) {
            let mut b = GitignoreBuilder::new(dir);
            if gi.is_file() {
                b.add(&gi);
            }
            if dir == self.root {
                b.add(self.root.join(".git/info/exclude"));
            }
            if let Ok(g) = b.build() {
                self.stack.push(g);
                pushed = true;
            }
        }
        let mut entries: Vec<_> = match fs::read_dir(dir) {
            Ok(rd) => rd.flatten().collect(),
            Err(_) => {
                let rel = rel_of(self.root, dir);
                self.excluded_dirs.push((rel, "permission_denied".into()));
                vec![]
            }
        };
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = rel_of(self.root, &p);
            let ft = match e.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            let is_dir = ft.is_dir();
            if is_dir {
                if p.join(".git").exists() && p != self.root {
                    self.excluded_dirs.push((rel, "nested_repository".into()));
                    continue;
                }
                // a folder set up as its own MEN project is that project's, not this one's
                if p.join(".men-id").is_file() && p != self.root {
                    self.excluded_dirs.push((rel, "nested_project".into()));
                    continue;
                }
                match self.policy.classify(&rel) {
                    Class::Exclude(r) => {
                        if rel != ".git" {
                            self.excluded_dirs.push((rel, r.into()));
                        }
                        continue;
                    }
                    _ => {}
                }
                if self.ignored(&p, true) {
                    self.excluded_dirs.push((rel, "gitignore".into()));
                    continue;
                }
                self.walk(&p);
            } else {
                if self.ignored(&p, false) {
                    continue; // gitignored file: counted in stats as gitignore (not individually listed)
                }
                if rel == ".men-id" {
                    continue; // MEN's own marker is not the project's content
                }
                self.files.push(rel);
            }
        }
        if pushed {
            self.stack.pop();
        }
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

pub fn list_files(root: &Path, policy: &Policy) -> (Vec<String>, Vec<(String, String)>) {
    let mut w = Walker { root, policy, stack: vec![], files: vec![], excluded_dirs: vec![] };
    w.walk(root);
    (w.files, w.excluded_dirs)
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ScanResult {
    pub snap_seq: i64,
    pub snap_id: String,
    pub walked: usize,
    pub changed: usize,
    pub deleted: usize,
    pub by_status: BTreeMap<String, usize>,
    pub by_lang: BTreeMap<String, usize>,
    pub excluded_dirs: usize,
    pub resumed: bool,
    pub skipped_locked: bool,
    pub changed_paths: Vec<String>,
    pub unchanged: bool,
    pub millis: i64,
}

/// The project's configuration alone (no glob/rule compilation: cheap enough for every hook).
pub fn config_for(st: &Store, id: &Ident) -> Result<crate::policy::ProjectConfig> {
    let cfg_json: String = st.conn.query_row("SELECT config FROM projects WHERE id=?", [&id.project_id], |r| r.get(0))?;
    Ok(crate::policy::ProjectConfig::load(&cfg_json, &id.loc.root))
}

pub fn policy_for(st: &Store, id: &Ident) -> Result<(Policy, crate::policy::ProjectConfig)> {
    let cfg_json: String = st.conn.query_row("SELECT config FROM projects WHERE id=?", [&id.project_id], |r| r.get(0))?;
    let cfg = crate::policy::ProjectConfig::load(&cfg_json, &id.loc.root);
    Ok((Policy::new(&cfg), cfg))
}

/// Reconciliation scan: walk, stat-compare with `current_files`, hash only changed files.
/// Single owner per worktree (flock). Resumable: a crashed scan leaves `scan_state=running`
/// and the next scan continues the same snapshot; already-processed files compare equal.
/// Files the running scan has to read / has read (for a progress bar in `men init`).
pub static SCAN_TOTAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static SCAN_DONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn scan_progress() -> (usize, usize) {
    (SCAN_DONE.load(std::sync::atomic::Ordering::Relaxed), SCAN_TOTAL.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn scan(st: &mut Store, id: &Ident, trigger: &str, session: Option<&str>, pause_after: Option<usize>) -> Result<ScanResult> {
    let t0 = now_ms();
    let lockp = st.locks_dir().join(format!("scan-{}.lock", id.worktree_id));
    let Some(_lock) = FileLock::try_lock(&lockp, true)? else {
        return Ok(ScanResult { skipped_locked: true, ..Default::default() });
    };
    let (policy, _cfg) = policy_for(st, id)?;
    if !crate::vault::capturing() {
        crate::vault::enter(st, id, session, &format!("file scan ({trigger})"));
    }
    let wt = id.worktree_id.clone();
    let scope = id.project_id.clone();
    // Resume or start.
    let running: Option<i64> =
        // (a state that points at a snapshot which is gone is not resumed: it would fail on every scan from then on)
        st.conn.query_row("SELECT s.snap_seq FROM scan_state s JOIN snapshots n ON n.seq=s.snap_seq WHERE s.worktree_id=? AND s.status='running'", [&wt], |r| r.get(0)).optional()?;
    let mut res = ScanResult::default();
    let first: bool = st.conn.query_row("SELECT COUNT(*)=0 FROM current_files WHERE worktree_id=?", [&wt], |r| r.get(0))?;
    let seq = match running {
        Some(s) => {
            res.resumed = true;
            s
        }
        None => {
            let parent: Option<i64> =
                st.conn.query_row("SELECT MAX(seq) FROM snapshots WHERE worktree_id=? AND complete=1", [&wt], |r| r.get(0)).optional()?.flatten();
            let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO snapshots(id,worktree_id,kind,parent_seq,git_head,git_branch,created_at,created_ms,atomic,trigger,session_id,complete)
                 VALUES(?,?,?,?,?,?,?,?,0,?,?,0)",
                params![new_id("S"), wt, if first { "initial" } else { "incremental" }, parent, id.loc.head, id.loc.branch, now_iso(), now_ms(), trigger, session],
            )?;
            let s = tx.last_insert_rowid();
            tx.execute(
                "INSERT OR REPLACE INTO scan_state(worktree_id,status,cursor,snap_seq,started_at,updated_at,owner_pid) VALUES(?, 'running', NULL, ?, ?, ?, ?)",
                params![wt, s, now_iso(), now_iso(), std::process::id()],
            )?;
            tx.commit()?;
            s
        }
    };
    res.snap_seq = seq;
    res.snap_id = st.conn.query_row("SELECT id FROM snapshots WHERE seq=?", [seq], |r| r.get(0))?;
    let (files, excluded_dirs) = list_files(&id.loc.root, &policy);
    res.walked = files.len();
    res.excluded_dirs = excluded_dirs.len();
    // current state map
    let mut cur: std::collections::HashMap<String, (i64, i64, i64, String)> = std::collections::HashMap::new();
    {
        let mut s = st.conn.prepare("SELECT path,size,mtime_ns,ino,status FROM current_files WHERE worktree_id=?")?;
        let rows = s.query_map([&wt], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?))))?;
        for r in rows {
            let (p, v) = r?;
            cur.insert(p, v);
        }
    }
    let seen: HashSet<&str> = files.iter().map(|s| s.as_str()).collect();
    let mut batch: Vec<Observed> = vec![];
    let mut processed = 0usize;
    let guard = objects::writer_guard(&st.home)?;
    let scan_started = crate::util::iso(t0);
    let scan_head = id.loc.head.clone();
    let flush = |st: &mut Store, batch: &mut Vec<Observed>, cursor: Option<&str>| -> Result<()> {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // both per-file checks below are needed only if something happened while this scan was walking
        let any_forgotten: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tombstones WHERE target_kind='object' AND created_at>=?)", [&scan_started], |r| r.get(0))?;
        let any_newer: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM snapshots WHERE worktree_id=? AND seq>?)", params![wt, seq], |r| r.get(0))?;
        for o in batch.iter() {
            // content the user forgot while this scan was walking is not recorded again by it
            if let (true, Some(h)) = (any_forgotten, &o.object) {
                let forgotten: bool = tx
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM tombstones WHERE target_kind='object' AND target=? AND created_at>=?)")?
                    .query_row(params![h, scan_started], |r| r.get(0))?;
                if forgotten {
                    continue;
                }
            }
            // A tool snapshot taken while this scan was walking has a higher sequence than the scan's
            // own snapshot. Recording what the scan read later under the older sequence would leave
            // the tool's version as "latest" forever; such an observation gets its own new snapshot.
            let mut target = seq;
            let newer: bool = any_newer
                && tx
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM file_states WHERE worktree_id=? AND path=? AND snap_seq>?)")?
                    .query_row(params![wt, o.rel, seq], |r| r.get(0))?;
            if newer {
                let cur: Option<(Option<String>, String, i64)> = tx
                    .prepare_cached("SELECT object, status, mtime_ns FROM current_files WHERE worktree_id=? AND path=?")?
                    .query_row(params![wt, o.rel], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
                let same = matches!(&cur, Some((obj, status, _)) if *obj == o.object && *status == o.status);
                // what the scan saw is older than what the tool snapshot recorded (file read, or found
                // missing, before the tool wrote it): the newer record stands
                let stale = o.status == "deleted" || matches!(&cur, Some((_, _, m)) if o.mtime_ns < *m);
                if !same && stale {
                    continue;
                }
                if !same {
                    tx.execute(
                        "INSERT INTO snapshots(id,worktree_id,kind,git_head,created_at,created_ms,atomic,trigger,session_id,complete) VALUES(?,?,'tool',?,?,?,1,?,?,1)",
                        params![new_id("S"), wt, scan_head, now_iso(), now_ms(), trigger, session],
                    )?;
                    target = tx.last_insert_rowid();
                }
            }
            insert_state(&tx, &wt, target, o, &json!({"proof": "scan", "trigger": trigger}), &scope)?;
        }
        tx.execute("UPDATE scan_state SET cursor=?, updated_at=? WHERE worktree_id=?", params![cursor, now_iso(), wt])?;
        crash_point("scan_batch_before_commit");
        tx.commit()?;
        batch.clear();
        Ok(())
    };
    // 1) cheap stat comparison (sequential), 2) read+hash+publish changed files in parallel,
    // 3) one durability barrier per batch, 4) one transaction per batch.
    let mut todo: Vec<&String> = vec![];
    for rel in &files {
        let abs = id.loc.root.join(rel);
        let meta = match fs::symlink_metadata(&abs) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if let Some((size, mt, ino, status)) = cur.get(rel) {
            let class_now = policy.classify(rel);
            let class_same = match (&class_now, status.as_str()) {
                (Class::Include, s) => s != "excluded" && s != "metadata_only" || (s == "metadata_only" && *size as u64 > policy.max_file_bytes),
                (Class::MetadataOnly(_), "metadata_only") => true,
                (Class::Exclude(_), "excluded") => true,
                _ => false,
            };
            if *size == meta.len() as i64 && *mt == mtime_ns(&meta) && *ino == meta.ino() as i64 && class_same && status != "unstable" {
                continue;
            }
        }
        todo.push(rel);
    }
    let paused = pause_after.map(|n| todo.len() > n).unwrap_or(false);
    if let Some(n) = pause_after {
        todo.truncate(n);
    }
    SCAN_TOTAL.store(todo.len(), std::sync::atomic::Ordering::Relaxed);
    SCAN_DONE.store(0, std::sync::atomic::Ordering::Relaxed);
    // Leave CPU for concurrent hooks: half the cores, small batches (short write-lock hold).
    let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).clamp(1, 4);
    for chunk in todo.chunks(192) {
        let home = st.home.clone();
        let root = id.loc.root.clone();
        let per = chunk.len().div_ceil(threads).max(1);
        let observed: Vec<Observed> = std::thread::scope(|sc| {
            let hs: Vec<_> = chunk
                .chunks(per)
                .map(|c| {
                    let (home, root, scope, policy) = (&home, &root, &scope, &policy);
                    sc.spawn(move || c.iter().map(|rel| observe_opts(home, scope, root, rel, policy, false)).collect::<Vec<_>>())
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        let hashes: Vec<String> = observed.iter().filter_map(|o| o.object.clone()).collect();
        objects::barrier(&st.home, &scope, &hashes)?;
        for o in observed {
            *res.by_status.entry(o.status.clone()).or_default() += 1;
            *res.by_lang.entry(lang_of(&o.rel).to_string()).or_default() += 1;
            res.changed += 1;
            if res.changed_paths.len() < 5000 {
                res.changed_paths.push(o.rel.clone());
            }
            batch.push(o);
            processed += 1;
        }
        let last = chunk.last().map(|s| s.as_str());
        let wrote = batch.len();
        flush(st, &mut batch, last)?;
        breathe(wrote);
        SCAN_DONE.fetch_add(chunk.len(), std::sync::atomic::Ordering::Relaxed);
    }
    if paused {
        drop(guard);
        res.millis = now_ms() - t0;
        return Ok(res); // paused; scan_state stays 'running'
    }
    let _ = processed;
    // deletions
    for (p, (_, _, _, status)) in cur.iter() {
        if !seen.contains(p.as_str()) && status != "deleted" {
            let still = id.loc.root.join(p);
            let there = still.symlink_metadata().is_ok();
            if there && status == "excluded" {
                continue; // recorded once when it became ignored, not again by every scan
            }
            let o = if there {
                // exists but now excluded by ignore rules or dir exclusion
                Observed { rel: p.clone(), status: "excluded".into(), object: None, size: 0, mtime_ns: 0, ino: 0, mode: 0, ftype: "file".into(), link_target: None, reason: Some("now_ignored".into()), redacted: false, binary: false }
            } else {
                res.deleted += 1;
                res.changed_paths.push(p.clone());
                Observed { rel: p.clone(), status: "deleted".into(), object: None, size: 0, mtime_ns: 0, ino: 0, mode: 0, ftype: "file".into(), link_target: None, reason: None, redacted: false, binary: false }
            };
            *res.by_status.entry(o.status.clone()).or_default() += 1;
            batch.push(o);
            if batch.len() >= 400 {
                flush(st, &mut batch, None)?;
                breathe(400);
            }
        }
    }
    flush(st, &mut batch, None)?;
    drop(guard);
    let mut excl_list: Vec<Value> = excluded_dirs.iter().take(100).map(|(p, r)| json!({"path": p, "reason": r})).collect();
    if excluded_dirs.len() > 100 {
        excl_list.push(json!({"more": excluded_dirs.len() - 100}));
    }
    let stats = json!({"walked": res.walked, "changed": res.changed, "deleted": res.deleted, "by_status": res.by_status,
        "by_lang": res.by_lang, "excluded_dirs": excl_list, "gitignore": "applied (ignored files not listed individually)",
        "atomic": false, "note": "a full-tree scan is not atomic: files were read at different moments"});
    let recorded: i64 = st.conn.query_row("SELECT COUNT(*) FROM file_states WHERE snap_seq=?", [seq], |r| r.get(0)).unwrap_or(1);
    if recorded == 0 && !first {
        res.changed = 0;
        res.changed_paths.clear();
        // nothing changed: don't keep an empty snapshot row (a Bash-heavy session would create thousands)
        // (together with the end of the scan: a process stopped between the two left the folder stuck)
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM snapshots WHERE seq=? AND NOT EXISTS (SELECT 1 FROM file_states WHERE snap_seq=?1)", params![seq])?;
        tx.execute("UPDATE scan_state SET status='done', cursor=NULL, snap_seq=NULL, updated_at=? WHERE worktree_id=?", params![now_iso(), wt])?;
        tx.commit()?;
        res.snap_seq = latest_seq(st, &wt)?;
        res.snap_id = st.conn.query_row("SELECT id FROM snapshots WHERE seq=?", [res.snap_seq], |r| r.get(0)).unwrap_or_default();
        res.unchanged = true;
        res.millis = now_ms() - t0;
        return Ok(res);
    }
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("UPDATE snapshots SET complete=1, stats=? WHERE seq=?", params![stats.to_string(), seq])?;
    tx.execute("UPDATE scan_state SET status='done', cursor=NULL, updated_at=? WHERE worktree_id=?", params![now_iso(), wt])?;
    tx.commit()?;
    res.millis = now_ms() - t0;
    Ok(res)
}

/// SQLite's write lock is not a queue: back-to-back large commits would keep every waiting hook out.
fn breathe(wrote: usize) {
    if wrote >= 100 {
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

/// Quickly re-observe a known set of paths (hook path) and return events for the changed ones.
pub fn observe_paths(st: &Store, id: &Ident, rels: &[String]) -> Result<Vec<Observed>> {
    let (policy, _) = policy_for(st, id)?;
    let mut out = vec![];
    for rel in rels {
        let cur: Option<(i64, i64, String)> = st
            .conn
            .query_row("SELECT size, mtime_ns, status FROM current_files WHERE worktree_id=? AND path=?", params![id.worktree_id, rel], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let abs = id.loc.root.join(rel);
        if let (Some((size, mt, status)), Ok(m)) = (&cur, fs::symlink_metadata(&abs)) {
            if *size == m.len() as i64 && *mt == mtime_ns(&m) && status != "unstable" {
                continue;
            }
        }
        if cur.is_none() && !abs.exists() {
            continue;
        }
        out.push(observe(&st.home, &id.project_id, &id.loc.root, rel, &policy));
    }
    Ok(out)
}

pub fn rel_path(id: &Ident, p: &str) -> Option<String> {
    let pb = PathBuf::from(p);
    let abs = if pb.is_absolute() { pb } else { id.loc.root.join(pb) };
    let abs = fs::canonicalize(&abs).unwrap_or_else(|_| {
        // deleted file: canonicalize parent
        abs.parent().and_then(|d| fs::canonicalize(d).ok()).map(|d| d.join(abs.file_name().unwrap_or_default())).unwrap_or(abs.clone())
    });
    abs.strip_prefix(&id.loc.root).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
}

// ---------------- reads ----------------

#[derive(Debug, Clone, serde::Serialize)]
pub struct FileVersion {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    pub path: String,
    pub snap_seq: i64,
    pub snap_id: String,
    pub created_at: String,
    pub created_ms: i64,
    pub status: String,
    pub object: Option<String>,
    pub git_head: Option<String>,
    pub session_id: Option<String>,
    pub reason: Option<String>,
}

pub fn file_at(st: &Store, wt: &str, path: &str, max_seq: Option<i64>, max_ms: Option<i64>) -> Result<Option<FileVersion>> {
    let r = st
        .conn
        .query_row(
            "SELECT f.path,f.snap_seq,s.id,s.created_at,s.created_ms,f.status,f.object,s.git_head,s.session_id,f.reason
             FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq
             WHERE f.worktree_id=? AND f.path=? AND f.snap_seq<=? AND s.created_ms<=? ORDER BY f.snap_seq DESC LIMIT 1",
            params![wt, path, max_seq.unwrap_or(i64::MAX), max_ms.unwrap_or(i64::MAX)],
            |r| {
                Ok(FileVersion {
                    coverage: None,
                    path: r.get(0)?,
                    snap_seq: r.get(1)?,
                    snap_id: r.get(2)?,
                    created_at: r.get(3)?,
                    created_ms: r.get(4)?,
                    status: r.get(5)?,
                    object: r.get(6)?,
                    git_head: r.get(7)?,
                    session_id: r.get(8)?,
                    reason: r.get(9)?,
                })
            },
        )
        .optional()?;
    Ok(r)
}

pub fn history(st: &Store, wt: &str, path: &str) -> Result<Vec<FileVersion>> {
    let mut s = st.conn.prepare(
        "SELECT f.path,f.snap_seq,s.id,s.created_at,s.created_ms,f.status,f.object,s.git_head,s.session_id,f.reason,
           CASE WHEN json_extract(f.attribution,'$.proof') IN ('scan') OR s.kind IN ('initial','incremental')
                THEN 'reconcile_scan: intermediate states before this version were not observed (coverage gap)'
                ELSE 'observed at the time of the change: ' || COALESCE(json_extract(f.attribution,'$.proof'),'?') END
         FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq WHERE f.worktree_id=? AND f.path=? ORDER BY f.snap_seq",
    )?;
    let v = s
        .query_map(params![wt, path], |r| {
            Ok(FileVersion {
                coverage: r.get::<_, Option<String>>(10)?,
                path: r.get(0)?,
                snap_seq: r.get(1)?,
                snap_id: r.get(2)?,
                created_at: r.get(3)?,
                created_ms: r.get(4)?,
                status: r.get(5)?,
                object: r.get(6)?,
                git_head: r.get(7)?,
                session_id: r.get(8)?,
                reason: r.get(9)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn latest_seq(st: &Store, wt: &str) -> Result<i64> {
    Ok(st.conn.query_row("SELECT COALESCE(MAX(seq),0) FROM snapshots WHERE worktree_id=?", [wt], |r| r.get(0))?)
}

pub fn resolve_snap(st: &Store, s: &str) -> Result<i64> {
    let s = s.strip_prefix("S#").unwrap_or(s);
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    if let Some(seq) = st.conn.query_row("SELECT seq FROM snapshots WHERE id=?", [s], |r| r.get(0)).optional()? {
        return Ok(seq);
    }
    if let Some(seq) = st.conn.query_row("SELECT snap_seq FROM checkpoints WHERE id=?", [s], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten() {
        return Ok(seq);
    }
    bail!("unknown snapshot/checkpoint: {s}")
}

/// An explicit snapshot reference (`S-…` id or `S#n`) must exist and belong to this worktree; a
/// checkpoint id is resolved by `resolve_snap` and is not checked here.
pub fn check_snap_owner(st: &Store, s: &str, wt: &str) -> Result<()> {
    let key = s.strip_prefix("S#").unwrap_or(s);
    let owner: Option<String> = if let Ok(n) = key.parse::<i64>() {
        match st.conn.query_row("SELECT worktree_id FROM snapshots WHERE seq=?", [n], |r| r.get(0)).optional()? {
            Some(w) => Some(w),
            None => bail!("unknown snapshot: {s}"),
        }
    } else {
        st.conn.query_row("SELECT worktree_id FROM snapshots WHERE id=?", [key], |r| r.get(0)).optional()?
    };
    match owner {
        Some(w) if w != wt => bail!("SCOPE_VIOLATION: snapshot {s} belongs to another worktree or project"),
        _ => Ok(()),
    }
}

/// Restore the tree as of `seq` into a NEW (non-existing or empty) directory.
pub fn restore(st: &Store, wt: &str, seq: i64, scope: &str, dest: &Path) -> Result<Value> {
    if dest.exists() && fs::read_dir(dest)?.next().is_some() {
        bail!("destination {} is not empty; restore goes into a new directory by default", dest.display());
    }
    fs::create_dir_all(dest)?;
    let mut s = st.conn.prepare(
        "SELECT f.path, f.status, f.object, f.mode, f.ftype, f.link_target FROM file_states f
         WHERE f.worktree_id=?1 AND f.snap_seq = (SELECT MAX(g.snap_seq) FROM file_states g WHERE g.worktree_id=?1 AND g.path=f.path AND g.snap_seq<=?2)",
    )?;
    let rows = s.query_map(params![wt, seq], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?))
    })?;
    let mut written = 0;
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut redacted = vec![];
    for r in rows {
        let (path, status, obj, mode, ftype, link) = r?;
        let target = dest.join(&path);
        if let Some(d) = target.parent() {
            fs::create_dir_all(d)?;
        }
        if ftype == "symlink" {
            if let Some(l) = link {
                let _ = std::os::unix::fs::symlink(l, &target);
                written += 1;
            }
            continue;
        }
        match (status.as_str(), obj) {
            ("captured" | "unstable" | "redacted", Some(h)) => {
                let data = objects::get_verified(&st.home, scope, &h).with_context(|| format!("restore {path}"))?;
                fs::write(&target, data)?;
                if mode > 0 {
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode as u32));
                }
                if status == "redacted" {
                    redacted.push(path.clone());
                }
                written += 1;
            }
            (other, _) => *skipped.entry(other.to_string()).or_default() += 1,
        }
    }
    Ok(json!({"dest": dest, "written": written, "skipped_by_status": skipped, "redacted_not_identical": redacted}))
}

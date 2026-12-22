//! Event journal: idempotent append, durable spool fallback, replay, projections.
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::policy::{Redaction, redact, redact_json};
use crate::store::{EVENT_SCHEMA, FileLock, Store, fsync_dir};
use crate::util::{crash_point, iso, new_id, now_iso, now_ms, rand_u64};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NewEvent {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub provenance: String, // user | tool | model | system
    pub idem_key: String,
    pub installation_id: Option<String>,
    pub project_id: Option<String>,
    pub checkout_id: Option<String>,
    pub worktree_id: Option<String>,
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub task_id: Option<String>,
    pub observed_ms: i64,
    pub git_head: Option<String>,
    pub snap_seq: Option<i64>,
    pub summary: String,
    pub payload: Value,
    pub refs: Vec<String>,
    pub coverage: String,
    pub redactions: Vec<Redaction>,
    #[serde(default)]
    pub sanitized: bool,
}

impl NewEvent {
    pub fn new(kind: &str, source: &str, provenance: &str, idem_key: String) -> NewEvent {
        NewEvent {
            id: new_id("E"),
            kind: kind.into(),
            source: source.into(),
            provenance: provenance.into(),
            idem_key,
            observed_ms: now_ms(),
            payload: json!({}),
            coverage: "complete".into(),
            ..Default::default()
        }
    }
    /// Apply secret redaction to all text. Must run before journal OR spool.
    pub fn sanitize(&mut self) {
        if self.sanitized {
            return;
        }
        let (s, mut r) = redact(&self.summary, "summary");
        self.summary = s;
        redact_json(&mut self.payload, "payload", &mut r);
        if !r.is_empty() && self.coverage == "complete" {
            self.coverage = "redacted".into();
        }
        self.redactions.extend(r);
        self.sanitized = true;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Appended {
    pub seq: i64,
    pub id: String,
    pub duplicate: bool,
    pub tombstoned: bool,
}

pub fn is_tombstoned(conn: &Connection, kind: &str, target: &str) -> Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM tombstones WHERE target_kind=? AND target=?", params![kind, target], |r| r.get(0))?;
    Ok(n > 0)
}

/// Insert one event + its projections inside an open transaction.
pub fn append_tx(tx: &Transaction, ev: &mut NewEvent) -> Result<Appended> {
    ev.sanitize();
    if is_tombstoned(tx, "idem", &ev.idem_key)? {
        return Ok(Appended { seq: 0, id: ev.id.clone(), duplicate: false, tombstoned: true });
    }
    if ev.task_id.is_none() {
        if let Some(s) = &ev.session_id {
            ev.task_id = tx.query_row("SELECT active_task FROM sessions WHERE id=?", [s], |r| r.get(0)).optional()?.flatten();
        }
    }
    let n = tx.execute(
        "INSERT INTO events(id,schema_ver,idem_key,installation_id,project_id,checkout_id,worktree_id,session_id,agent_id,task_id,
          kind,source,provenance,observed_at,accepted_at,observed_ms,git_head,snap_seq,summary,payload,refs,coverage,redactions)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(idem_key) DO NOTHING",
        params![
            ev.id,
            EVENT_SCHEMA,
            ev.idem_key,
            ev.installation_id,
            ev.project_id,
            ev.checkout_id,
            ev.worktree_id,
            ev.session_id,
            ev.agent_id,
            ev.task_id,
            ev.kind,
            ev.source,
            ev.provenance,
            iso(ev.observed_ms),
            now_iso(),
            ev.observed_ms,
            ev.git_head,
            ev.snap_seq,
            ev.summary,
            ev.payload.to_string(),
            serde_json::to_string(&ev.refs)?,
            ev.coverage,
            serde_json::to_string(&ev.redactions)?
        ],
    )?;
    if n == 0 {
        let (seq, id): (i64, String) = tx.query_row("SELECT seq,id FROM events WHERE idem_key=?", [&ev.idem_key], |r| Ok((r.get(0)?, r.get(1)?)))?;
        return Ok(Appended { seq, id, duplicate: true, tombstoned: false });
    }
    let seq = tx.last_insert_rowid();
    project(tx, seq, ev)?;
    Ok(Appended { seq, id: ev.id.clone(), duplicate: false, tombstoned: false })
}

/// Derived state maintained transactionally with the journal (replayable).
fn project(tx: &Transaction, seq: i64, ev: &NewEvent) -> Result<()> {
    let p = &ev.payload;
    match ev.kind.as_str() {
        "session_start" => {
            let src = p.get("source").and_then(|x| x.as_str()).unwrap_or("startup");
            tx.execute(
                "INSERT INTO sessions(id,worktree_id,project_id,started_at,last_seen,source,transcript_path,agent_id)
                 VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET last_seen=excluded.last_seen, source=excluded.source,
                 worktree_id=excluded.worktree_id,
                 active_task = CASE WHEN excluded.source='clear' THEN NULL ELSE active_task END,
                 context_epoch = context_epoch + (CASE WHEN excluded.source IN ('compact','clear','resume') THEN 1 ELSE 0 END)",
                params![
                    ev.session_id,
                    ev.worktree_id,
                    ev.project_id,
                    iso(ev.observed_ms),
                    iso(ev.observed_ms),
                    src,
                    p.get("transcript_path").and_then(|x| x.as_str()),
                    ev.agent_id
                ],
            )?;
        }
        "tool_start" => {
            tx.execute(
                "INSERT INTO tool_calls(tool_use_id,session_id,worktree_id,task_id,tool_name,start_seq,started_ms,command,is_test,git_head)
                 VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(tool_use_id) DO NOTHING",
                params![
                    p.get("tool_use_id").and_then(|x| x.as_str()),
                    ev.session_id,
                    ev.worktree_id,
                    ev.task_id,
                    p.get("tool_name").and_then(|x| x.as_str()),
                    seq,
                    ev.observed_ms,
                    p.get("command").and_then(|x| x.as_str()),
                    p.get("is_test").and_then(|x| x.as_bool()).unwrap_or(false) as i64,
                    ev.git_head
                ],
            )?;
        }
        "tool_ok" | "tool_fail" | "tool_unknown" => {
            let outcome = match ev.kind.as_str() {
                "tool_ok" => "ok",
                "tool_fail" => {
                    if p.get("interrupted").and_then(|x| x.as_bool()).unwrap_or(false) { "interrupted" } else { "fail" }
                }
                _ => "unknown",
            };
            // test whose exit code is not trustworthy (pipe / `;`) and whose output is indecisive
            let outcome = p.get("outcome_override").and_then(|x| x.as_str()).unwrap_or(outcome);
            let tid = p.get("tool_use_id").and_then(|x| x.as_str()).map(|s| s.to_string()).unwrap_or_else(|| ev.id.clone());
            tx.execute(
                "INSERT INTO tool_calls(tool_use_id,session_id,worktree_id,task_id,tool_name,start_seq,end_seq,started_ms,ended_ms,outcome,command,is_test,error,git_head,snap_seq,files)
                 VALUES(?1,?2,?3,?4,?5,?6,?6,?7,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(tool_use_id) DO UPDATE SET end_seq=?6, ended_ms=?7, outcome=?8, error=?11, snap_seq=?13, files=?14,
                   command=COALESCE(tool_calls.command, ?9), is_test=MAX(tool_calls.is_test, ?10)",
                params![
                    tid,
                    ev.session_id,
                    ev.worktree_id,
                    ev.task_id,
                    p.get("tool_name").and_then(|x| x.as_str()),
                    seq,
                    ev.observed_ms,
                    outcome,
                    p.get("command").and_then(|x| x.as_str()),
                    p.get("is_test").and_then(|x| x.as_bool()).unwrap_or(false) as i64,
                    p.get("error").and_then(|x| x.as_str()).map(|s| crate::util::trunc(s, 2000)),
                    ev.git_head,
                    ev.snap_seq,
                    p.get("files").map(|x| x.to_string()).unwrap_or("[]".into())
                ],
            )?;
        }
        "tool_denied" => {
            tx.execute(
                "UPDATE tool_calls SET outcome='denied', ended_ms=?, end_seq=? WHERE tool_use_id=? AND outcome='running'",
                params![ev.observed_ms, seq, p.get("tool_use_id").and_then(|x| x.as_str())],
            )?;
        }
        "file_observed" => {
            crate::snapshot::project_file_event(tx, ev)?;
        }
        _ => {}
    }
    if let (Some(s), true) = (&ev.session_id, ev.kind != "session_start") {
        tx.execute("UPDATE sessions SET last_seen=? WHERE id=?", params![iso(ev.observed_ms), s])?;
    }
    // a prompt keeps its task recent (in the same commit as the event: one fsync per prompt, not two)
    if let (Some(t), "user_prompt") = (&ev.task_id, ev.kind.as_str()) {
        tx.execute("UPDATE tasks SET updated_ms=MAX(updated_ms, ?), last_session=COALESCE(?, last_session) WHERE id=?", params![ev.observed_ms, ev.session_id, t])?;
    }
    Ok(())
}

pub fn append(st: &mut Store, ev: &mut NewEvent) -> Result<Appended> {
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let a = append_tx(&tx, ev)?;
    crash_point("event_before_commit");
    tx.commit()?;
    crash_point("event_after_commit");
    Ok(a)
}

// ---------------- spool ----------------

pub struct Spool {
    path: PathBuf,
    _lock: FileLock,
}

impl Spool {
    pub fn create(home: &Path) -> Result<Spool> {
        Spool::create_in(&home.join("spool"))
    }
    fn create_in(dir: &Path) -> Result<Spool> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{:013}-{}-{:x}.jsonl", now_ms(), std::process::id(), rand_u64() & 0xffff));
        let lock = FileLock::try_lock(&path.with_extension("lock"), true)?.context("spool lock")?;
        Ok(Spool { path, _lock: lock })
    }
    /// Durable append (fsync). The event must already be sanitized.
    pub fn write(&self, ev: &mut NewEvent) -> Result<()> {
        ev.sanitize();
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path).context("spool open")?;
        let mut line = serde_json::to_string(ev)?;
        line.push('\n');
        if std::env::var("MEN_SIMULATE_DISK_FULL").is_ok() {
            anyhow::bail!("No space left on device (simulated)");
        }
        f.write_all(line.as_bytes()).context("spool write (disk full?)")?;
        f.sync_all()?;
        fsync_dir(self.path.parent().unwrap())?;
        crash_point("spool_after_write");
        Ok(())
    }
}

/// Replay all spool files not locked by a live writer. Idempotent.
pub fn replay_spool(st: &mut Store) -> Result<(usize, usize)> {
    if !st.group {
        return replay_files(st);
    }
    // a spool file is deleted right after the commit, so that commit must be on the disk by itself
    st.conn.pragma_update(None, "synchronous", "FULL")?;
    let r = replay_files(st);
    st.conn.pragma_update(None, "synchronous", "NORMAL")?;
    r
}

fn replay_files(st: &mut Store) -> Result<(usize, usize)> {
    let mut files: Vec<PathBuf> = spool_dirs(&st.home)
        .into_iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "jsonl").unwrap_or(false))
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    let mut applied = 0;
    let mut dups = 0;
    for f in files {
        let lockp = f.with_extension("lock");
        let Some(_l) = FileLock::try_lock(&lockp, true)? else { continue };
        // another process replayed and removed this file between our directory listing and the lock
        let Ok(data) = fs::read_to_string(&f) else {
            let _ = fs::remove_file(&lockp);
            continue;
        };
        let mut evs = vec![];
        for line in data.split_inclusive('\n') {
            if !line.ends_with('\n') {
                break; // partial line from a crashed writer: never ACKed, ignore
            }
            let Ok(mut ev) = serde_json::from_str::<NewEvent>(line.trim_end()) else { continue };
            if ev.kind == "hook_unresolved" && ev.payload.get("input").is_some() {
                match crate::hooks::from_late(st, &ev)? {
                    Some(e) => ev = e,
                    None => continue, // not a project MEN records
                }
            }
            ev.source = format!("{}+spool", ev.source.trim_end_matches("+spool"));
            evs.push(ev);
        }
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for ev in &mut evs {
            let a = append_tx(&tx, ev)?;
            if a.duplicate { dups += 1 } else { applied += 1 }
        }
        crash_point("replay_before_commit");
        tx.commit()?;
        crash_point("replay_after_commit");
        if let Err(e) = fs::remove_file(&f) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        let _ = fs::remove_file(&lockp);
    }
    Ok((applied, dups))
}

pub fn spool_backlog(home: &Path) -> usize {
    spool_dirs(home)
        .into_iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .map(|rd| rd.flatten().filter(|e| e.path().extension().map(|x| x == "jsonl").unwrap_or(false)).count())
        .sum()
}

/// Every place where events may wait for the store.
pub fn spool_dirs(home: &Path) -> Vec<PathBuf> {
    std::iter::once(home.join("spool")).chain(near_dir(home)).collect()
}

/// A small spool on the user's own disk, for when the disk that holds the store does not answer.
/// Only events waiting to be moved into the store are ever here.
fn near_dir(home: &Path) -> Option<PathBuf> {
    let user = std::env::var_os("HOME")?;
    Some(Path::new(&user).join(".config/men/spool").join(&crate::util::sha256_hex(home.to_string_lossy().as_bytes())[..16]))
}

/// Used by the watchdog (hooks.rs): never touches the store's disk.
pub fn spool_near(home: &Path, ev: &mut NewEvent) -> Durability {
    use std::os::unix::fs::PermissionsExt;
    let write = |ev: &mut NewEvent| -> Result<()> {
        let dir = near_dir(home).context("HOME is not set")?;
        let s = Spool::create_in(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        s.write(ev)
    };
    match write(ev) {
        Ok(()) => Durability::Spooled,
        Err(e) => Durability::Degraded(format!("{e:#}")),
    }
}

/// The store's disk did not answer a moment ago: for a minute hooks wait less for it.
pub fn slow_disk(home: &Path) -> bool {
    near_dir(home).and_then(|d| fs::metadata(d.with_extension("slow")).ok()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() < 60).unwrap_or(false)
}

pub fn mark_slow_disk(home: &Path) {
    if let Some(d) = near_dir(home) {
        let _ = d.parent().map(fs::create_dir_all);
        let _ = fs::write(d.with_extension("slow"), b"");
    }
}

/// Write with fallback: DB transaction, else durable spool, else degraded.
pub enum Durability {
    Committed(Appended),
    Spooled,
    Degraded(String),
}

pub fn append_or_spool(home: &Path, st: Option<&mut Store>, ev: &mut NewEvent) -> Durability {
    ev.sanitize();
    if st.is_some() {
        *IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(ev.clone()));
    }
    let d = append_or_spool_inner(home, st, ev);
    let mut f = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    *f = Some(None);
    d
}

/// The event being written right now; Some(None): the last one is safe; None: nothing was written yet.
static IN_FLIGHT: std::sync::Mutex<Option<Option<NewEvent>>> = std::sync::Mutex::new(None);

/// An event that will be written further on: saved by the watchdog if the hook never gets there.
pub fn intend(ev: &NewEvent) {
    let mut ev = ev.clone();
    ev.sanitize();
    *IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(ev));
}

/// For the watchdog of a hook that ran out of time (hooks.rs): the event it was writing; Some(None): it
/// is safe already; None: the hook did not get as far as making one.
pub fn unsaved() -> Option<Option<NewEvent>> {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn append_or_spool_inner(home: &Path, st: Option<&mut Store>, ev: &mut NewEvent) -> Durability {
    let st = if std::env::var("MEN_FORCE_SPOOL").is_ok() { None } else { st }; // test knob: DB "unavailable"
    if let Some(st) = st {
        match append(st, ev) {
            Ok(a) => return Durability::Committed(a),
            Err(e) => eprintln!("men: journal write failed, spooling: {e:#}"),
        }
    }
    match Spool::create(home).and_then(|s| s.write(ev)) {
        Ok(()) => Durability::Spooled,
        Err(e) => {
            let _ = fs::write(home.join("DEGRADED"), format!("{} {}\n", now_iso(), e));
            Durability::Degraded(format!("{e:#}"))
        }
    }
}

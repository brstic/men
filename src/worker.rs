//! Background work: `men drain` (bounded one-shot) and `men worker` (watcher + periodic reconcile).
use anyhow::Result;
use notify::{RecursiveMode, Watcher};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::ident::{self, Ident};
use crate::journal::{append_or_spool, replay_spool};
use crate::snapshot::{self, Observed};
use crate::store::{FileLock, Store};
use crate::util::now_ms;

/// Attribute an observed change to sessions by tool-call windows (Bash) around the file mtime.
/// Exactly one candidate session → "probable"; several → "uncertain"; none → "unknown".
pub fn attribute(st: &Store, id: &Ident, o: &Observed, hint_session: Option<&str>, hint_tool: Option<&str>) -> (Option<String>, Value) {
    let mt_ms = if o.mtime_ns > 0 { o.mtime_ns / 1_000_000 } else { now_ms() };
    let mut s = match st.conn.prepare(
        "SELECT DISTINCT session_id, tool_use_id FROM tool_calls WHERE worktree_id=? AND started_ms-1500<=? AND COALESCE(ended_ms, ?+1)+1500>=?",
    ) {
        Ok(s) => s,
        Err(_) => return (None, json!({"proof": "scan", "certainty": "unknown"})),
    };
    let cands: Vec<(Option<String>, String)> = s
        .query_map(params![id.worktree_id, mt_ms, mt_ms, mt_ms], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|it| it.flatten().collect())
        .unwrap_or_default();
    let sessions: BTreeSet<String> = cands.iter().filter_map(|c| c.0.clone()).collect();
    if sessions.len() == 1 {
        let s0 = sessions.into_iter().next().unwrap();
        let tools: Vec<String> = cands.iter().map(|c| c.1.clone()).collect();
        (Some(s0.clone()), json!({"session": s0, "tool_use_ids": tools, "proof": "tool_window+mtime", "certainty": "probable"}))
    } else if sessions.len() > 1 {
        (None, json!({"candidates": sessions, "proof": "tool_window+mtime", "certainty": "uncertain", "note": "concurrent changes by several sessions"}))
    } else {
        match hint_session {
            Some(h) if o.mtime_ns == 0 => (Some(h.to_string()), json!({"session": h, "tool_use_id": hint_tool, "proof": "bash_hint_deleted", "certainty": "possible"})),
            _ => (None, json!({"proof": "scan", "certainty": "unknown", "note": "change outside any known tool call (editor/another process)"})),
        }
    }
}

pub struct DrainOpts {
    pub scan: bool,
    pub session: Option<String>,
    pub tool_use_id: Option<String>,
    pub budget_ms: i64,
    pub export: bool,
}

pub fn drain(cwd: &Path, o: DrainOpts) -> Result<Value> {
    let mut st = Store::open(3000)?;
    // one drain at a time per store: every command of every session starts one, and on a slow disk they
    // would fight each other (and the hooks) for the write lock
    let lock = st.locks_dir().join("drain.lock");
    let waited = now_ms();
    let _turn = loop {
        match FileLock::try_lock(&lock, true)? {
            Some(l) => break l,
            None if now_ms() - waited > 30_000 => return Ok(json!({"skipped": "another drain is running; the next one takes over"})),
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    };
    let t0 = now_ms();
    let (applied, dups) = replay_spool(&mut st)?;
    let _ = crate::knowledge::reclassify(&mut st);
    let _ = crate::indexer::dedup_event_fts(&mut st);
    let Some(mut id) = ident::resolve(&st, cwd)? else { return Ok(json!({"error": "NOT_INITIALIZED"})) };
    ident::refresh_head(&mut id);
    let mut scan_out = Value::Null;
    if o.scan {
        let r = snapshot::scan(&mut st, &id, if o.session.is_some() { "bash_reconcile" } else { "reconcile" }, o.session.as_deref(), None)?;
        // Attribution events (provenance tool) for changed files; projection dedups state.
        let _g = crate::objects::writer_guard(&st.home)?;
        let home = st.home.clone();
        let mut attributed = 0;
        for p in r.changed_paths.iter().take(500) {
            let cur = snapshot::file_at(&st, &id.worktree_id, p, None, None)?;
            let Some(v) = cur else { continue };
            let ob = Observed {
                rel: p.clone(),
                status: v.status.clone(),
                object: v.object.clone(),
                size: 0,
                mtime_ns: std::fs::symlink_metadata(id.loc.root.join(p)).ok().map(|m| {
                    use std::os::unix::fs::MetadataExt;
                    m.mtime() * 1_000_000_000 + m.mtime_nsec()
                }).unwrap_or(0),
                ino: 0,
                mode: 0,
                ftype: "file".into(),
                link_target: None,
                reason: v.reason.clone(),
                redacted: v.status == "redacted",
                binary: false,
            };
            let (sess, attr) = attribute(&st, &id, &ob, o.session.as_deref(), o.tool_use_id.as_deref());
            if r.walked > 0 && sess.is_none() && attr["certainty"] == "unknown" && r.changed_paths.len() > 200 {
                continue; // initial scan: don't emit thousands of unknown-author events
            }
            let mut ev = snapshot::file_event(&id, &ob, sess.as_deref(), None, attr["proof"].as_str().unwrap_or("scan"), "scan");
            ev.idem_key = format!("{}:attr", ev.idem_key);
            ev.payload["attribution"] = attr;
            let _ = append_or_spool(&home, Some(&mut st), &mut ev);
            attributed += 1;
        }
        scan_out = json!({"result": r, "attributed": attributed});
    }
    let remaining = (o.budget_ms - (now_ms() - t0)).max(200);
    let idx = crate::indexer::drain(&mut st, remaining)?;
    if std::env::var("MEN_NO_BACKGROUND").is_err() {
        let _ = crate::near::mirror(&st, &id);
    }
    let recipes = crate::recipe::mine(&mut st, &id, 1500).unwrap_or(0);
    let _ = crate::replay::refresh_habits(&st, &id);
    let mut exp = Value::Null;
    if o.export {
        let left = (o.budget_ms - (now_ms() - t0)).max(1000);
        let e = crate::export::export_within(&mut st, &id, Some(left))?;
        crate::export::export_now(&mut st, &id)?;
        exp = json!({"dir": e.dir, "written": e.written, "unchanged": e.unchanged, "conflicts": e.conflicts, "notes_imported": e.notes_imported});
    }
    // people / servers named in new events and memories are recognized right away, not at the next
    // maintenance tick (incremental: a no-op when nothing is new)
    let _ = crate::entities::scan(&mut st, 2000);
    // once per store: secrets already in projects and in older records go into the vault
    if crate::vault::key(false).is_some() || std::env::var("MEN_VAULT_KEYSTORE").map(|v| v != "off").unwrap_or(true) {
        let done: bool = st.conn.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE k='vault_backfill_v3')", [], |r| r.get(0)).unwrap_or(true);
        if !done && st.conn.execute("INSERT OR IGNORE INTO meta(k,v) VALUES('vault_backfill_v3', ?)", [crate::util::now_iso()]).map(|n| n > 0).unwrap_or(false) {
            let _ = crate::vault::backfill(&st, false);
        }
    }
    crate::store::set_health(&st.conn, "last_drain", &crate::util::now_iso());
    let auto = crate::backup::auto_backup_if_due(&mut st).map(|v| json!({"backup_id": v["backup_id"], "last_event_seq": v["last_event_seq"]}));
    crate::remote::auto_sync_if_due(&mut st);
    Ok(json!({"spool_replayed": applied, "spool_duplicates": dups, "scan": scan_out, "index": idx, "recipes": recipes, "export": exp, "auto_backup": auto, "millis": now_ms() - t0}))
}

/// Long-running watcher. One per store (flock). Watcher overflow / errors → reconciliation scan.
pub fn run(cwd: Option<&Path>) -> Result<()> {
    let st = Store::open(3000)?;
    let Some(_lock) = FileLock::try_lock(&st.locks_dir().join("worker.lock"), true)? else {
        eprintln!("men worker: another worker is already running for this store");
        return Ok(());
    };
    let roots: Vec<(PathBuf, String)> = {
        let mut s = st.conn.prepare("SELECT root, id FROM worktrees")?;
        s.query_map([], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?)))?.flatten().filter(|(p, _)| p.exists()).filter(|(p, _)| cwd.map(|c| p.starts_with(c) || c.starts_with(p)).unwrap_or(true)).collect()
    };
    drop(st);
    let (tx, rx) = mpsc::channel();
    let mut w = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })?;
    for (r, _) in &roots {
        w.watch(r, RecursiveMode::Recursive)?;
        eprintln!("men worker: watching {}", r.display());
    }
    let mut pending: BTreeSet<PathBuf> = BTreeSet::new();
    let mut need_rescan = true;
    let mut last_periodic = Instant::now() - Duration::from_secs(3600);
    loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(Ok(ev)) => {
                if ev.need_rescan() {
                    need_rescan = true;
                }
                for p in ev.paths {
                    pending.insert(p);
                }
                continue; // debounce: keep collecting until quiet
            }
            Ok(Err(e)) => {
                eprintln!("men worker: watcher error ({e}); starting reconciliation");
                need_rescan = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let periodic = last_periodic.elapsed() > Duration::from_secs(60);
        if pending.is_empty() && !need_rescan && !periodic {
            continue;
        }
        let mut st = match Store::open(3000) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("men worker: database unavailable: {e}");
                continue;
            }
        };
        let _ = replay_spool(&mut st);
        for (root, _) in &roots {
            let Ok(Some(mut id)) = ident::resolve(&st, root) else { continue };
            ident::refresh_head(&mut id);
            if need_rescan || periodic {
                if let Ok(r) = snapshot::scan(&mut st, &id, "watcher_reconcile", None, None) {
                    if r.changed > 0 {
                        eprintln!("men worker: reconcile {} → {} change(s)", root.display(), r.changed);
                    }
                }
                continue;
            }
            let rels: Vec<String> = pending.iter().filter(|p| p.starts_with(root)).filter_map(|p| snapshot::rel_path(&id, &p.to_string_lossy())).filter(|r| !r.starts_with(".git/") && r != ".git").collect();
            if rels.is_empty() {
                continue;
            }
            let (policy, _) = match snapshot::policy_for(&st, &id) {
                Ok(x) => x,
                Err(_) => continue,
            };
            let rels: Vec<String> = rels.into_iter().filter(|r| !matches!(policy.classify(r), crate::policy::Class::Exclude(_))).collect();
            let obs = snapshot::observe_paths(&st, &id, &rels).unwrap_or_default();
            let _g = crate::objects::writer_guard(&st.home);
            let home = st.home.clone();
            for o in obs {
                let (sess, attr) = attribute(&st, &id, &o, None, None);
                let mut ev = snapshot::file_event(&id, &o, sess.as_deref(), None, attr["proof"].as_str().unwrap_or("watcher"), "watcher");
                ev.payload["attribution"] = attr;
                let _ = append_or_spool(&home, Some(&mut st), &mut ev);
            }
        }
        let _ = crate::indexer::drain(&mut st, 2000);
        pending.clear();
        need_rescan = false;
        if periodic {
            last_periodic = Instant::now();
        }
    }
    Ok(())
}

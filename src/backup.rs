//! Consistent incremental backup, restore into an empty installation, verification, forget.
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use crate::objects;
use crate::store::Store;
use crate::util::{iso, new_id, now_iso, now_ms, sha256_hex};

fn copy_tree_objects(src: &Path, dst: &Path) -> Result<(usize, u64, Vec<String>)> {
    let mut n = 0;
    let mut bytes = 0;
    let mut bad = vec![];
    let mut last = None;
    let Ok(scopes) = fs::read_dir(src) else { return Ok((0, 0, bad)) };
    for sc in scopes.flatten() {
        let Ok(pres) = fs::read_dir(sc.path()) else { continue };
        for pre in pres.flatten() {
            let pn = pre.file_name().to_string_lossy().to_string();
            if pn == "tmp" {
                continue;
            }
            let Ok(objs) = fs::read_dir(pre.path()) else { continue };
            for o in objs.flatten() {
                let rel = o.path().strip_prefix(src).unwrap().to_path_buf();
                let target = dst.join(&rel);
                // (a copy cut short by a power failure has another length and is written again)
                if fs::metadata(&target).is_ok_and(|t| o.metadata().is_ok_and(|s| s.len() == t.len())) {
                    continue;
                }
                let data = fs::read(o.path())?;
                let hash = format!("{pn}{}", o.file_name().to_string_lossy());
                if sha256_hex(&data) != hash {
                    bad.push(rel.to_string_lossy().to_string());
                    continue; // never propagate corruption
                }
                fs::create_dir_all(target.parent().unwrap())?;
                let tmp = target.with_extension("tmp");
                fs::write(&tmp, &data)?;
                objects::plain_fsync(&fs::File::open(&tmp)?)?;
                fs::rename(&tmp, &target)?;
                last = Some(target);
                n += 1;
                bytes += data.len() as u64;
            }
        }
    }
    // one flush of the drive for all of them: one per file takes 20 minutes for 37,000 files on a USB disk
    if let Some(l) = last {
        fs::File::open(l)?.sync_all()?;
    }
    Ok((n, bytes, bad))
}

pub fn tombstone_ledger(st: &Store) -> Result<Vec<Value>> {
    let mut s = st.conn.prepare("SELECT id, target_kind, target, created_at, reason, project_id FROM tombstones ORDER BY created_at")?;
    let v = s
        .query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "target_kind": r.get::<_, String>(1)?, "target": r.get::<_, String>(2)?, "created_at": r.get::<_, String>(3)?, "reason": r.get::<_, Option<String>>(4)?, "project_id": r.get::<_, Option<String>>(5)?})))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn backup(st: &mut Store, dest: &Path) -> Result<Value> {
    backup_keep(st, dest, true)
}

/// `keep_last_3`: a manual backup keeps the newest 3 database copies; an automatic one leaves the
/// copies to `prune_db_snapshots` (7 daily + 4 weekly).
fn backup_keep(st: &mut Store, dest: &Path, keep_last_3: bool) -> Result<Value> {
    let t0 = now_ms();
    // a backup inside the store it backs up protects nothing and can corrupt later backups
    {
        let home = fs::canonicalize(&st.home).unwrap_or_else(|_| st.home.clone());
        let mut probe = dest.to_path_buf();
        while !probe.exists() {
            if !probe.pop() {
                break;
            }
        }
        let d = fs::canonicalize(&probe).unwrap_or(probe);
        if d.starts_with(&home) {
            bail!("backup destination is inside the MEN store ({}); choose another disk or directory", home.display());
        }
    }
    let root = dest.join("men-backup");
    fs::create_dir_all(root.join("db"))?;
    let last_seq: i64 = st.conn.query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |r| r.get(0))?;
    let bid = new_id("B");
    let db_file = root.join("db").join(format!("{bid}.db"));
    {
        // Online backup API = consistent snapshot of the DB while writers continue.
        let mut dst = Connection::open(&db_file)?;
        let b = rusqlite::backup::Backup::new(&st.conn, &mut dst)?;
        b.run_to_completion(1000, std::time::Duration::from_millis(0), None)?;
    }
    fs::File::open(&db_file)?.sync_all()?;
    // DB first, objects second: every object referenced by the DB copy exists in the live store
    // (objects are published before reference), so copying after the DB is complete.
    let (n, bytes, bad) = copy_tree_objects(&st.objects_dir(), &root.join("objects"))?;
    // forgotten content must not survive in an incremental backup: drop tombstoned objects copied earlier
    {
        let mut s = st.conn.prepare("SELECT project_id, target FROM tombstones WHERE target_kind='object'")?;
        let rows: Vec<(Option<String>, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        for (proj, hash) in rows {
            let (Some(proj), true) = (proj, hash.len() > 2) else { continue };
            let still_referenced: bool = st.conn.query_row("SELECT EXISTS(SELECT 1 FROM objects WHERE scope=? AND hash=?)", params![proj, hash], |r| r.get(0))?;
            if !still_referenced {
                let _ = fs::remove_file(root.join("objects").join(&proj).join(&hash[..2]).join(&hash[2..]));
            }
        }
    }
    // the vault: values stay encrypted (the key is in the Keychain, not in the backup)
    let vault_copied = if crate::vault::db_path().exists() {
        let src = crate::vault::open()?;
        let tmp = root.join("vault.db.tmp");
        let _ = fs::remove_file(&tmp);
        {
            let mut dst = Connection::open(&tmp)?;
            let b = rusqlite::backup::Backup::new(&src, &mut dst)?;
            b.run_to_completion(1000, std::time::Duration::from_millis(0), None)?;
        }
        fs::File::open(&tmp)?.sync_all()?;
        fs::rename(&tmp, root.join("vault.db"))?;
        true
    } else {
        false
    };
    let db_hash = sha256_hex(&fs::read(&db_file)?);
    let ledger = tombstone_ledger(st)?;
    fs::write(root.join("tombstones.json"), serde_json::to_string_pretty(&ledger)?)?;
    let manifest = json!({"backup_id": bid, "created_at": now_iso(), "db": format!("db/{bid}.db"), "db_sha256": db_hash, "last_event_seq": last_seq,
        "objects_copied": n, "bytes_copied": bytes, "corrupt_objects_skipped": bad, "schema": crate::store::SCHEMA_VERSION, "vault": vault_copied, "home": st.home});
    let tmp = root.join("manifest.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&manifest)?)?;
    fs::rename(&tmp, root.join("manifest.json"))?;
    // keep last 3 DB copies
    let mut dbs: Vec<PathBuf> = fs::read_dir(root.join("db"))?.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "db").unwrap_or(false)).collect();
    dbs.sort();
    while keep_last_3 && dbs.len() > 3 {
        let _ = fs::remove_file(dbs.remove(0));
    }
    st.conn.execute(
        "INSERT INTO backups(id,dest,created_at,created_ms,last_seq,objects,bytes,ok) VALUES(?,?,?,?,?,?,?,?)",
        params![bid, dest.to_string_lossy(), now_iso(), now_ms(), last_seq, n as i64, bytes as i64, bad.is_empty() as i64],
    )?;
    let mut m = manifest;
    m["millis"] = json!(now_ms() - t0);
    Ok(m)
}

pub fn restore(src: &Path, into: &Path, extra_tombstones: Option<&Path>) -> Result<Value> {
    let root = if src.join("men-backup").exists() { src.join("men-backup") } else { src.to_path_buf() };
    let manifest: Value = serde_json::from_str(&fs::read_to_string(root.join("manifest.json")).context("manifest.json is missing")?)?;
    if into.exists() && fs::read_dir(into)?.next().is_some() {
        bail!("destination {} is not empty; restore works only into an empty installation", into.display());
    }
    fs::create_dir_all(into)?;
    let dbsrc = root.join(manifest["db"].as_str().unwrap_or(""));
    let data = fs::read(&dbsrc)?;
    if sha256_hex(&data) != manifest["db_sha256"].as_str().unwrap_or("") {
        bail!("backup database is corrupt (hash mismatch)");
    }
    fs::write(into.join("men.db"), &data)?;
    if root.join("vault.db").exists() {
        fs::copy(root.join("vault.db"), into.join("vault.db"))?;
    }
    let (n, _bytes, bad) = copy_tree_objects(&root.join("objects"), &into.join("objects"))?;
    let mut st = Store::open_at(into, 5000)?;
    // Apply deletion requests newer than the backup (ledger from backup + optional live ledger).
    let mut ledgers: Vec<Value> = serde_json::from_str(&fs::read_to_string(root.join("tombstones.json")).unwrap_or("[]".into())).unwrap_or_default();
    if let Some(p) = extra_tombstones {
        let more: Vec<Value> = serde_json::from_str(&fs::read_to_string(p)?)?;
        ledgers.extend(more);
    }
    let mut applied = 0;
    for t in &ledgers {
        let (k, tg) = (t["target_kind"].as_str().unwrap_or(""), t["target"].as_str().unwrap_or(""));
        let exists: i64 = st.conn.query_row("SELECT COUNT(*) FROM tombstones WHERE target_kind=? AND target=?", params![k, tg], |r| r.get(0))?;
        if exists == 0 {
            apply_forget_target(&mut st, k, tg, t["project_id"].as_str(), t["reason"].as_str().unwrap_or("restore-ledger"))?;
            applied += 1;
        }
    }
    let v = verify(&st)?;
    Ok(json!({"restored_into": into, "objects": n, "corrupt_in_backup": bad, "tombstones_reapplied": applied, "backup": manifest, "verify": v}))
}

pub fn verify(st: &Store) -> Result<Value> {
    let integrity: String = st.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let fk: i64 = st.conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0)).unwrap_or(-1);
    let mut s = st.conn.prepare(
        "SELECT DISTINCT w.project_id, f.object FROM file_states f JOIN worktrees w ON w.id=f.worktree_id WHERE f.object IS NOT NULL",
    )?;
    let objs: Vec<(String, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut missing = vec![];
    let mut corrupt = vec![];
    for (scope, h) in &objs {
        match objects::get(&st.home, scope, h) {
            Ok(d) => {
                if sha256_hex(&d) != *h {
                    corrupt.push(h.clone());
                }
            }
            Err(_) => missing.push(h.clone()),
        }
    }
    let dup_idem: i64 = st.conn.query_row("SELECT COUNT(*) FROM (SELECT idem_key FROM events GROUP BY idem_key HAVING COUNT(*)>1)", [], |r| r.get(0))?;
    let events: i64 = st.conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?;
    let ok = integrity == "ok" && fk == 0 && missing.is_empty() && corrupt.is_empty() && dup_idem == 0;
    Ok(json!({"ok": ok, "integrity_check": integrity, "foreign_key_violations": fk, "objects_checked": objs.len(), "objects_missing": missing.len(),
        "objects_corrupt": corrupt.len(), "corrupt": corrupt.iter().take(10).collect::<Vec<_>>(), "missing": missing.iter().take(10).collect::<Vec<_>>(),
        "duplicate_idem_keys": dup_idem, "events": events, "spool_backlog": crate::journal::spool_backlog(&st.home)}))
}

// ---------------- forget ----------------

#[derive(Debug, serde::Serialize, Default)]
pub struct ForgetPlan {
    pub target: String,
    pub events: Vec<String>,
    pub memories: Vec<String>,
    pub file_states: i64,
    pub objects_to_delete: Vec<String>,
    pub fts_rows: i64,
    pub spool_files: usize,
    pub export_pages: Vec<String>,
    pub backups: Vec<String>,
}

pub fn forget_plan(st: &Store, project: &str, kind: &str, target: &str) -> Result<ForgetPlan> {
    let mut p = ForgetPlan { target: format!("{kind}:{target}"), ..Default::default() };
    match kind {
        "memory" => {
            let key: Option<String> = st.conn.query_row("SELECT key FROM memories WHERE (id=?1 OR key=?1) AND project_id IS ?2 LIMIT 1", params![target, project], |r| r.get(0)).optional()?;
            let key = key.unwrap_or(target.to_string());
            let mut s = st.conn.prepare("SELECT id, source_seq FROM memories WHERE key=?")?;
            for r in s.query_map([&key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)))? {
                let (id, seq) = r?;
                p.memories.push(id);
                if let Some(seq) = seq {
                    if let Some(e) = st.conn.query_row("SELECT id FROM events WHERE seq=?", [seq], |r| r.get::<_, String>(0)).optional()? {
                        p.events.push(e);
                    }
                }
            }
        }
        "event" => p.events.push(target.to_string()),
        "path" => {
            let mut s = st.conn.prepare(
                "SELECT f.object, COUNT(*) FROM file_states f JOIN worktrees w ON w.id=f.worktree_id WHERE w.project_id=? AND (f.path=?2 OR f.path LIKE ?2||'/%') GROUP BY f.object",
            )?;
            for r in s.query_map(params![project, target], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?)))? {
                let (o, n) = r?;
                p.file_states += n;
                if let Some(o) = o {
                    let other: i64 = st.conn.query_row(
                        "SELECT COUNT(*) FROM file_states f JOIN worktrees w ON w.id=f.worktree_id WHERE f.object=? AND NOT (w.project_id=? AND (f.path=?3 OR f.path LIKE ?3||'/%'))",
                        params![o, project, target],
                        |r| r.get(0),
                    )?;
                    if other == 0 {
                        p.objects_to_delete.push(o);
                    }
                }
            }
            let mut s = st.conn.prepare("SELECT id FROM events WHERE project_id=? AND kind='file_observed' AND (json_extract(payload,'$.path')=?2 OR json_extract(payload,'$.path') LIKE ?2||'/%')")?;
            p.events = s.query_map(params![project, target], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
        }
        "text" => {
            if target.trim().chars().count() < 3 {
                bail!("forget text: the text must be at least 3 characters long");
            }
            // literal match: % and _ in the text are not wildcards
            let like = format!("%{}%", target.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
            let mut s = st.conn.prepare("SELECT id FROM events WHERE project_id=? AND (summary LIKE ?2 ESCAPE '\\' OR payload LIKE ?2 ESCAPE '\\')")?;
            p.events = s.query_map(params![project, like], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
            let mut s = st.conn.prepare("SELECT id FROM memories WHERE project_id IS ? AND (title LIKE ?2 ESCAPE '\\' OR body LIKE ?2 ESCAPE '\\' OR rationale LIKE ?2 ESCAPE '\\')")?;
            p.memories = s.query_map(params![project, like], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
        }
        _ => bail!("unknown forget target kind: {kind} (memory|event|path|text)"),
    }
    let refs: Vec<String> = p.events.iter().chain(p.memories.iter()).cloned().collect();
    for r in &refs {
        p.fts_rows += st.conn.query_row("SELECT COUNT(*) FROM fts_mem WHERE ref=?", [r], |r| r.get::<_, i64>(0))?;
    }
    p.spool_files = crate::journal::spool_backlog(&st.home);
    let mut s = st.conn.prepare("SELECT dest, created_at FROM backups ORDER BY created_ms")?;
    p.backups = s.query_map([], |r| Ok(format!("{} ({})", r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut s = st.conn.prepare("SELECT path FROM export_pages WHERE project_id=?")?;
    let pages: Vec<String> = s.query_map([project], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
    p.export_pages = pages.into_iter().filter(|pg| refs.iter().any(|r| pg.contains(r.split(".v").next().unwrap_or(r)))).collect();
    Ok(p)
}

/// Execute a forget. Primary records, derived indexes, objects, spool lines, then tombstone.
pub fn apply_forget_target(st: &mut Store, kind: &str, target: &str, project: Option<&str>, reason: &str) -> Result<ForgetPlan> {
    let project = project.unwrap_or("").to_string();
    let plan = forget_plan(st, &project, kind, target)?;
    let home = st.home.clone();
    if kind == "text" {
        // a forgotten secret leaves the vault too
        let _ = crate::vault::remove_value(target);
    }
    // freed cells/pages are zeroed instead of being left readable in the database file
    let _ = st.conn.execute_batch("PRAGMA secure_delete=ON;");
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO tombstones(id,target_kind,target,created_at,reason,project_id) VALUES(?,?,?,?,?,?)", params![new_id("X"), kind, target, now_iso(), reason, project])?;
    for e in &plan.events {
        let ik: Option<String> = tx.query_row("SELECT idem_key FROM events WHERE id=?", [e], |r| r.get(0)).optional()?;
        tx.execute("UPDATE events SET summary='[forgotten]', payload='{}', refs='[]', tombstoned=1 WHERE id=?", [e])?;
        tx.execute("DELETE FROM fts_mem WHERE ref=?", [e])?;
        tx.execute("DELETE FROM vectors WHERE ref=?", [e])?;
        tx.execute("DELETE FROM entity_mentions WHERE ref=?", [e])?;
        if let Some(ik) = ik {
            tx.execute("INSERT INTO tombstones(id,target_kind,target,created_at,reason,project_id) VALUES(?,?,?,?,?,?)", params![new_id("X"), "idem", ik, now_iso(), reason, project])?;
        }
    }
    for m in &plan.memories {
        tx.execute("DELETE FROM fts_mem WHERE ref=?", [m])?;
        tx.execute("DELETE FROM vectors WHERE ref=?", [m])?;
        tx.execute("DELETE FROM entity_mentions WHERE ref=?", [m])?;
        tx.execute("DELETE FROM links WHERE from_id=? OR to_id=?", params![m, m])?;
        tx.execute("UPDATE memories SET title='[forgotten]', body='', rationale=NULL, alternatives='[]', tombstoned=1 WHERE id=?", [m])?;
    }
    // questions written about files may name what is forgotten
    let gone: &str = if kind == "path" { "SELECT ref FROM asked WHERE kind='file' AND project=?1 AND (ref='file:'||?1||':'||?2 OR ref LIKE 'file:'||?1||':'||?2||'/%')" } else { "SELECT ref FROM asked WHERE ?1 IS NOT NULL AND instr(lower(qs), lower(?2))>0" };
    if kind == "path" || kind == "text" {
        let refs: Vec<String> = { let mut s = tx.prepare(gone)?; let v = s.query_map(params![project, target], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?; v };
        for r in refs {
            tx.execute("DELETE FROM asked WHERE ref=?", [&r])?;
            tx.execute("DELETE FROM vectors WHERE ref=?", [&r])?;
        }
    }
    if kind == "text" {
        // titles copied from a forgotten prompt
        tx.execute("UPDATE tasks SET title='[forgotten]' WHERE project_id=?1 AND instr(title, ?2)>0", params![project, target])?;
        // checkpoints quote prompts, commands and decisions
        let cps: Vec<String> = {
            let mut s = tx.prepare(
                "SELECT c.id, c.beliefs, COALESCE(c.done,'')||COALESCE(c.tried,'')||COALESCE(c.open,'')||COALESCE(c.next_step,'')||COALESCE(c.last_prompt,'')||COALESCE(c.evidence,'')
                 FROM checkpoints c JOIN worktrees w ON w.id=c.worktree_id WHERE w.project_id=?1",
            )?;
            // inside JSON a quote or a backslash of the text is written with an escape
            let quoted = serde_json::to_string(target)?;
            let quoted = &quoted[1..quoted.len() - 1];
            let v = s.query_map([&project], |r| Ok((r.get::<_, String>(0)?, crate::knowledge::read_beliefs(r, 1)?.to_string(), r.get::<_, String>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
            v.into_iter().filter(|(_, b, t)| b.contains(quoted) || t.contains(quoted) || t.contains(target)).map(|x| x.0).collect()
        };
        for c in cps {
            tx.execute("UPDATE checkpoints SET beliefs='{}', done='[]', tried='[]', open='[]', evidence='[]', next_step=NULL, last_prompt=NULL WHERE id=?", [c])?;
        }
        // entities named by / carrying the forgotten text (an e-mail, a host, a person)
        tx.execute(
            "UPDATE entities SET name='[forgotten]', norm='[forgotten]:'||id, aliases='[]', summary='', attrs='{}', tombstoned=1
             WHERE instr(lower(name||' '||aliases||' '||summary||' '||attrs), lower(?1))>0",
            params![target],
        )?;
        tx.execute("DELETE FROM vectors WHERE ref IN (SELECT id FROM entities WHERE tombstoned=1)", [])?;
    }
    if kind == "path" {
        tx.execute(
            "UPDATE file_states SET object=NULL, status='forgotten', reason='user_forget' WHERE worktree_id IN (SELECT id FROM worktrees WHERE project_id=?1) AND (path=?2 OR path LIKE ?2||'/%')",
            params![project, target],
        )?;
        tx.execute("DELETE FROM current_files WHERE worktree_id IN (SELECT id FROM worktrees WHERE project_id=?1) AND (path=?2 OR path LIKE ?2||'/%')", params![project, target])?;
        for o in &plan.objects_to_delete {
            tx.execute("INSERT INTO tombstones(id,target_kind,target,created_at,reason,project_id) VALUES(?,?,?,?,?,?)", params![new_id("X"), "object", o, now_iso(), reason, project])?;
            let oid: Option<i64> = tx.query_row("SELECT oid FROM object_index WHERE scope=? AND object=?", params![project, o], |r| r.get(0)).optional()?;
            if let Some(oid) = oid {
                tx.execute("DELETE FROM fts_code WHERE rowid=?", [oid])?;
                tx.execute("DELETE FROM fts_tri WHERE rowid=?", [oid])?;
            }
            tx.execute("DELETE FROM object_index WHERE scope=? AND object=?", params![project, o])?;
            tx.execute("DELETE FROM fts_sym WHERE rowid IN (SELECT id FROM symbols WHERE scope=? AND object=?)", params![project, o])?;
            tx.execute("DELETE FROM symbols WHERE scope=? AND object=?", params![project, o])?;
            tx.execute("DELETE FROM objects WHERE scope=? AND hash=?", params![project, o])?;
        }
    }
    tx.commit()?;
    crate::near::drop_all(&home);
    // the WAL still holds the pre-forget page images: fold it into the database and truncate it
    let _ = st.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    for o in &plan.objects_to_delete {
        let _ = fs::remove_file(objects::obj_path(&home, &project, o));
    }
    // Spool: replay would be blocked by idem tombstones anyway; also scrub lines physically.
    for dir in crate::journal::spool_dirs(&home) {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().map(|x| x == "jsonl").unwrap_or(false) {
                if let Ok(s) = fs::read_to_string(&p) {
                    let kept: Vec<&str> = s.lines().filter(|l| !plan.events.iter().any(|e| l.contains(e.as_str())) && !(kind == "text" && l.contains(target))).collect();
                    let _ = fs::write(&p, if kept.is_empty() { String::new() } else { format!("{}\n", kept.join("\n")) });
                }
            }
        }
    }
    // Append to a plain ledger file so future restores of older backups re-apply this deletion.
    let ledger = home.join("tombstones-ledger.json");
    let mut all: Vec<Value> = serde_json::from_str(&fs::read_to_string(&ledger).unwrap_or("[]".into())).unwrap_or_default();
    all.push(json!({"target_kind": kind, "target": target, "project_id": project, "reason": reason, "created_at": now_iso()}));
    fs::write(&ledger, serde_json::to_string_pretty(&all)?)?;
    let _ = iso(0);
    Ok(plan)
}

/// Automatic backup (opt-in: meta `auto_backup_dest`, `auto_backup_hours`; optional second destination
/// `auto_backup_dest2`, e.g. another disk or an iCloud Drive folder): run from the background drain when the
/// last successful backup *to that destination* is older than the interval. Single runner via flock.
pub fn auto_backup_if_due(st: &mut Store) -> Option<Value> {
    let hours: i64 = st.meta_get("auto_backup_hours").ok().flatten().and_then(|h| h.parse().ok()).unwrap_or(24).max(1);
    let _lock = crate::store::FileLock::try_lock(&st.locks_dir().join("backup.lock"), true).ok().flatten()?;
    let mut first = None;
    for (key, health) in [("auto_backup_dest", "auto_backup"), ("auto_backup_dest2", "auto_backup2")] {
        let Some(dest) = st.meta_get(key).ok().flatten().filter(|d| !d.is_empty()) else { continue };
        if let Some(v) = backup_one_if_due(st, &dest, health, hours) {
            first.get_or_insert(v);
        }
    }
    first
}

/// A copy of a store keeps its settings: run once (a test, a second machine), it would put its own older
/// state in place of the real backup and rotate the real one out.
fn belongs_to_another(st: &Store, dest: &Path, cur_seq: i64) -> Option<String> {
    let m: Value = serde_json::from_str(&fs::read_to_string(dest.join("men-backup/manifest.json")).ok()?).ok()?;
    if let Some(h) = m["home"].as_str() {
        // a store that was moved or restored elsewhere goes on with its backup
        let same = Path::new(h) == st.home || fs::canonicalize(h).ok().is_some_and(|a| fs::canonicalize(&st.home).ok() == Some(a));
        return (!same && Path::new(h).join("men.db").exists()).then(|| h.to_string());
    }
    // written before backups named their store
    let ours: bool = st.conn.query_row("SELECT EXISTS(SELECT 1 FROM backups WHERE id=?)", [m["backup_id"].as_str().unwrap_or("")], |r| r.get(0)).unwrap_or(true);
    (!ours && m["last_event_seq"].as_i64().unwrap_or(0) > cur_seq).then(|| "it covers more than this store holds".to_string())
}

fn backup_one_if_due(st: &mut Store, dest: &str, health: &str, hours: i64) -> Option<Value> {
    let path = Path::new(dest);
    let canon = path.to_string_lossy().to_string();
    let last: i64 = st.conn.query_row("SELECT COALESCE(MAX(created_ms),0) FROM backups WHERE ok=1 AND dest=?", [&canon], |r| r.get(0)).unwrap_or(0);
    let last_seq: i64 = st.conn.query_row("SELECT COALESCE(MAX(last_seq),0) FROM backups WHERE ok=1 AND dest=?", [&canon], |r| r.get(0)).unwrap_or(0);
    let cur_seq: i64 = st.conn.query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |r| r.get(0)).unwrap_or(0);
    if now_ms() - last < hours * 3_600_000 || cur_seq == last_seq {
        return None;
    }
    if !path.parent().map(|p| p.exists()).unwrap_or(false) && !path.exists() {
        crate::store::set_health(&st.conn, health, &format!("destination unavailable: {dest}"));
        return None; // e.g. external disk not mounted: try again next time
    }
    if let Some(other) = belongs_to_another(st, path, cur_seq) {
        crate::store::set_health(&st.conn, health, &format!("error: {dest} holds the backup of another store ({other}); choose another destination: men settings set auto_backup_dest <path>"));
        return None;
    }
    match backup_keep(st, path, false) {
        Ok(v) => {
            let pruned = prune_db_snapshots(&path.join("men-backup").join("db"), now_ms()).unwrap_or(0);
            crate::store::set_health(&st.conn, health, &if pruned > 0 { format!("ok (rotated out {pruned} old snapshots)") } else { "ok".into() });
            Some(v)
        }
        Err(e) => {
            crate::store::set_health(&st.conn, health, &format!("error: {e:#}"));
            None
        }
    }
}

/// Rotation of the database snapshots of an automatic backup: the newest one per day for 7 days and
/// the newest one per week for 4 weeks are kept (plus always the newest). Objects are shared by all
/// snapshots and are never rotated out here.
pub fn prune_db_snapshots(dir: &Path, now: i64) -> Result<usize> {
    let mut snaps: Vec<(i64, std::path::PathBuf)> = vec![];
    for e in fs::read_dir(dir)?.flatten() {
        let p = e.path();
        if p.extension().map(|x| x == "db").unwrap_or(false) {
            let m = e.metadata()?.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            snaps.push((m, p));
        }
    }
    snaps.sort_by(|a, b| b.0.cmp(&a.0));
    let day = 86_400_000i64;
    let mut keep_days = std::collections::HashSet::new();
    let mut keep_weeks = std::collections::HashSet::new();
    let mut removed = 0;
    for (i, (m, p)) in snaps.iter().enumerate() {
        let age = (now - m).max(0);
        let d = m.div_euclid(day);
        let w = m.div_euclid(7 * day);
        let keep = i == 0 || (age < 7 * day && keep_days.insert(d)) || (age < 28 * day && keep_weeks.insert(w));
        if !keep {
            fs::remove_file(p)?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod rotation_tests {
    #[test]
    fn keeps_seven_daily_and_four_weekly() {
        let dir = std::env::temp_dir().join(format!("men-rot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = 1_800_000_000_000i64;
        // two snapshots a day for 40 days
        for h in 0..80 {
            let t = now - h * 12 * 3_600_000;
            let f = dir.join(format!("B-{h}.db"));
            std::fs::write(&f, b"x").unwrap();
            let ft = std::fs::File::options().write(true).open(&f).unwrap();
            ft.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(t as u64)).unwrap();
        }
        let removed = super::prune_db_snapshots(&dir, now).unwrap();
        let left = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(left + removed, 80);
        assert!((8..=13).contains(&left), "7 daily + up to 4 weekly + newest: {left}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What `men forget project` removes: counts for the preview.
pub struct ProjectPlan {
    pub id: String,
    pub name: String,
    pub roots: Vec<PathBuf>,
    pub files: i64,
    pub events: i64,
    pub memories: i64,
    pub bytes: u64,
}

/// Find a project by id or name.
pub fn project_plan(st: &Store, target: &str) -> Result<ProjectPlan> {
    let rows: Vec<(String, String)> = st
        .conn
        .prepare("SELECT id, name FROM projects WHERE id=?1 OR name=?1")?
        .query_map([target], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let (id, name) = match rows.len() {
        0 => anyhow::bail!("no project named '{target}' (men status --all lists them)"),
        1 => rows[0].clone(),
        _ => anyhow::bail!("several projects are named '{target}': use the id ({})", rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>().join(", ")),
    };
    let roots: Vec<PathBuf> = st.conn.prepare("SELECT root FROM worktrees WHERE project_id=?")?.query_map([&id], |r| r.get::<_, String>(0))?.flatten().map(PathBuf::from).collect();
    let one = |sql: &str| st.conn.query_row(sql, [&id], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let files = one("SELECT COUNT(*) FROM current_files c JOIN worktrees w ON w.id=c.worktree_id WHERE w.project_id=? AND c.status NOT IN ('deleted','excluded')");
    let events = one("SELECT COUNT(*) FROM events WHERE project_id=?");
    let memories = one("SELECT COUNT(*) FROM memories WHERE project_id=? AND tombstoned=0 AND status='active'");
    let bytes = dir_bytes(&st.home.join("objects").join(&id));
    Ok(ProjectPlan { id, name, roots, files, events, memories, bytes })
}

fn dir_bytes(p: &Path) -> u64 {
    let mut n = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => n += dir_bytes(&e.path()),
                Ok(m) => n += m.len(),
                Err(_) => {}
            }
        }
    }
    n
}

/// Remove a whole project: its records, indexes, stored file contents and the `.men-id` marker in its
/// folders. Personal and global knowledge (not tied to the project) stays. A tombstone prevents a
/// restore or a hub sync from bringing it back silently.
pub fn forget_project(st: &mut Store, plan: &ProjectPlan) -> Result<()> {
    let pid = plan.id.as_str();
    let _ = st.conn.execute_batch("PRAGMA secure_delete=ON;");
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let wt = "(SELECT id FROM worktrees WHERE project_id=?1)";
    for sql in [
        "INSERT INTO tombstones(id,target_kind,target,created_at,reason,project_id) VALUES(?2,'project',?1,?3,'user_forget_project',?1)",
    ] {
        tx.execute(sql, params![pid, new_id("X"), now_iso()])?;
    }
    let stmts: Vec<String> = vec![
        "DELETE FROM fts_code WHERE rowid IN (SELECT oid FROM object_index WHERE scope=?1)".into(),
        "DELETE FROM fts_tri WHERE rowid IN (SELECT oid FROM object_index WHERE scope=?1)".into(),
        "DELETE FROM fts_sym WHERE rowid IN (SELECT id FROM symbols WHERE scope=?1)".into(),
        "DELETE FROM symbols WHERE scope=?1".into(),
        "DELETE FROM object_index WHERE scope=?1".into(),
        "DELETE FROM index_queue WHERE scope=?1".into(),
        "DELETE FROM objects WHERE scope=?1".into(),
        "DELETE FROM fts_mem WHERE project=?1".into(),
        "DELETE FROM vectors WHERE project=?1".into(),
        "DELETE FROM asked WHERE project=?1".into(),
        "DELETE FROM links WHERE from_id IN (SELECT id FROM memories WHERE project_id=?1) OR to_id IN (SELECT id FROM memories WHERE project_id=?1)".into(),
        "DELETE FROM links WHERE from_id IN (SELECT id FROM events WHERE project_id=?1)".into(),
        "DELETE FROM entity_mentions WHERE project_id=?1".into(),
        "DELETE FROM entities WHERE project_id=?1".into(),
        "DELETE FROM memories WHERE project_id=?1".into(),
        "DELETE FROM task_versions WHERE task_id IN (SELECT id FROM tasks WHERE project_id=?1)".into(),
        "DELETE FROM tasks WHERE project_id=?1".into(),
        "DELETE FROM consolidation WHERE project_id=?1".into(),
        "DELETE FROM export_pages WHERE project_id=?1".into(),
        "DELETE FROM notes_state WHERE project_id=?1".into(),
        format!("DELETE FROM checkpoints WHERE worktree_id IN {wt}"),
        format!("DELETE FROM tool_calls WHERE worktree_id IN {wt}"),
        format!("DELETE FROM current_files WHERE worktree_id IN {wt}"),
        format!("DELETE FROM file_states WHERE worktree_id IN {wt}"),
        format!("DELETE FROM scan_state WHERE worktree_id IN {wt}"),
        format!("DELETE FROM snapshots WHERE worktree_id IN {wt}"),
        "DELETE FROM sessions WHERE project_id=?1".into(),
        "DELETE FROM events WHERE project_id=?1".into(),
        "DELETE FROM worktrees WHERE project_id=?1".into(),
        "DELETE FROM checkouts WHERE project_id=?1".into(),
        "DELETE FROM projects WHERE id=?1".into(),
    ];
    for s in &stmts {
        tx.execute(s, [pid]).with_context(|| s.clone())?;
    }
    tx.commit()?;
    let _ = st.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    let _ = fs::remove_dir_all(st.home.join("objects").join(pid));
    for r in &plan.roots {
        let m = r.join(".men-id");
        if fs::read_to_string(&m).map(|s| s.contains("MEN identity")).unwrap_or(false) {
            let _ = fs::remove_file(m);
        }
    }
    Ok(())
}

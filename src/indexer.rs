//! Derived indexes (FTS code, trigram, symbols, event text). Rebuildable from journal + objects.
use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::objects;
use crate::snapshot::lang_of;
use crate::store::Store;
use crate::symbols;
use crate::util::{now_iso, now_ms};

pub const TEXT_INDEX_MAX: usize = 2 * 1024 * 1024;

/// camelCase / PascalCase → "camel case" extra tokens so lexical search finds parts.
pub fn split_identifiers(s: &str) -> String {
    let mut extra = String::new();
    let mut seen = std::collections::HashSet::new();
    for tok in s.split(|c: char| !c.is_alphanumeric()) {
        if tok.len() < 4 || !tok.chars().any(|c| c.is_uppercase()) || !tok.chars().any(|c| c.is_lowercase()) {
            continue;
        }
        if !seen.insert(tok) {
            continue;
        }
        let mut parts = vec![];
        let mut cur = String::new();
        let chars: Vec<char> = tok.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            let boundary = i > 0 && c.is_uppercase() && (chars[i - 1].is_lowercase() || (i + 1 < chars.len() && chars[i + 1].is_lowercase()));
            if boundary && !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
            cur.push(c);
        }
        if !cur.is_empty() {
            parts.push(cur);
        }
        if parts.len() > 1 {
            extra.push_str(&parts.join(" "));
            extra.push('\n');
        }
        if extra.len() > 64 * 1024 {
            break;
        }
    }
    extra
}

#[derive(Debug, Default, serde::Serialize)]
pub struct DrainStats {
    pub objects: usize,
    pub symbols: usize,
    pub events: usize,
    pub remaining_objects: i64,
    pub millis: i64,
}

pub fn trigram_enabled(st: &Store, project: &str) -> bool {
    let cfg: String = st.conn.query_row("SELECT config FROM projects WHERE id=?", [project], |r| r.get(0)).unwrap_or_else(|_| "{}".into());
    serde_json::from_str::<crate::policy::ProjectConfig>(&cfg).map(|c| c.trigram).unwrap_or(true)
}

struct Prepared {
    scope: String,
    obj: String,
    lang: &'static str,
    text_ok: bool,
    reason: Option<String>,
    body: Option<String>,
    tri: Option<String>,
    syms: Vec<symbols::Sym>,
}

fn prepare(home: &std::path::Path, scope: &str, obj: &str, path: &str, tri: bool) -> Prepared {
    let lang = lang_of(path);
    let data = objects::get(home, scope, obj);
    let mut p = Prepared { scope: scope.to_string(), obj: obj.to_string(), lang, text_ok: false, reason: None, body: None, tri: None, syms: vec![] };
    match &data {
        Err(_) => p.reason = Some("object_missing".into()),
        Ok(d) if crate::policy::is_binary(d) => p.reason = Some("binary".into()),
        Ok(d) if d.len() > TEXT_INDEX_MAX => p.reason = Some("too_large_for_text_index".into()),
        Ok(d) => {
            let s = String::from_utf8_lossy(d);
            if symbols::supported(lang) {
                p.syms = symbols::extract(lang, d);
            }
            if std::str::from_utf8(d).is_err() {
                p.reason = Some("invalid_utf8_lossy".into());
            }
            let mut body = s.to_string();
            body.push('\n');
            body.push_str(&path.replace(['/', '.', '_', '-'], " "));
            body.push('\n');
            body.push_str(&split_identifiers(&s));
            p.body = Some(body);
            if tri && d.len() <= TRIGRAM_MAX {
                p.tri = Some(s.to_string());
            }
            p.text_ok = true;
        }
    }
    p
}

pub const TRIGRAM_MAX: usize = 512 * 1024;

/// Symbol name words for the symbol FTS (snake_case and camelCase split).
pub fn sym_words(name: &str, qual: &str) -> String {
    let mut w = format!("{name} {}", qual.replace(['.', ':', '\\'], " "));
    w.push(' ');
    w.push_str(&name.replace('_', " "));
    w.push(' ');
    w.push_str(&split_identifiers(name));
    w
}

/// Bounded indexing pass. Parsing/extraction runs in parallel; each batch of objects is written in
/// ONE transaction together with their `object_index` rows (crash/retry never double-indexes).
pub fn drain(st: &mut Store, budget_ms: i64) -> Result<DrainStats> {
    // Derived indexes are rebuildable from journal + objects, so this connection does not need an
    // fsync (F_FULLFSYNC) per batch: synchronous=NORMAL keeps the WAL consistent, and any durable
    // commit from a hook connection (synchronous=FULL) still syncs the WAL. Restored on return.
    // Checkpoints (two F_FULLFSYNCs each) are batched: one per ~32 MB of WAL instead of one per commit.
    // A larger page cache keeps the symbol B-trees (random inserts) in memory on big repositories.
    let _ = st.conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=8000; PRAGMA cache_size=-262144;");
    let r = drain_inner(st, budget_ms);
    let _ = st.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=1000; PRAGMA cache_size=-32000;");
    r
}

fn drain_inner(st: &mut Store, budget_ms: i64) -> Result<DrainStats> {
    let t0 = now_ms();
    let mut ds = DrainStats::default();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let mut tri_cache: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    loop {
        // FIFO: a scan enqueues in walk order; hook captures are enqueued as they happen
        let batch: Vec<(String, String, String)> = {
            let mut s = st.conn.prepare_cached(
                "SELECT q.scope, q.object, q.path FROM index_queue q ORDER BY q.qid LIMIT 1024",
            )?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?
        };
        if batch.is_empty() {
            break;
        }
        for (scope, _, _) in &batch {
            if !tri_cache.contains_key(scope) {
                let t = trigram_enabled(st, scope);
                tri_cache.insert(scope.clone(), t);
            }
        }
        let home = st.home.clone();
        let chunk = batch.len().div_ceil(threads).max(1);
        let prepared: Vec<Prepared> = std::thread::scope(|sc| {
            let hs: Vec<_> = batch
                .chunks(chunk)
                .map(|c| {
                    let home = &home;
                    let tc = &tri_cache;
                    sc.spawn(move || c.iter().map(|(s, o, p)| prepare(home, s, o, p, *tc.get(s).unwrap_or(&true))).collect::<Vec<_>>())
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for p in &prepared {
            tx.prepare_cached("DELETE FROM index_queue WHERE scope=? AND object=?")?.execute(params![p.scope, p.obj])?;
            let n = tx.prepare_cached(
                "INSERT OR IGNORE INTO object_index(scope,object,lang,text_indexed,symbols,reason,indexed_at,tri) VALUES(?,?,?,?,?,?,?,?)",
            )?.execute(params![p.scope, p.obj, p.lang, p.text_ok as i64, p.syms.len() as i64, p.reason, now_iso(), if p.tri.is_some() { 1 } else { 2 }])?;
            if n == 0 {
                continue; // indexed concurrently by another drainer
            }
            let oid = tx.last_insert_rowid();
            // cached statements: millions of symbol rows must not re-prepare SQL per row
            if let Some(b) = &p.body {
                tx.prepare_cached("INSERT INTO fts_code(rowid, body) VALUES(?,?)")?.execute(params![oid, b])?;
            }
            if let Some(t) = &p.tri {
                tx.prepare_cached("INSERT INTO fts_tri(rowid, body) VALUES(?,?)")?.execute(params![oid, t])?;
            }
            let mut ins_sym = tx.prepare_cached(
                "INSERT INTO symbols(scope,object,lang,kind,name,qualname,signature,start_line,end_line,start_byte,end_byte,body_hash)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            )?;
            let mut ins_fsym = tx.prepare_cached("INSERT INTO fts_sym(rowid, words) VALUES(?,?)")?;
            for sy in &p.syms {
                ins_sym.execute(params![p.scope, p.obj, p.lang, sy.kind, sy.name, sy.qualname, sy.signature, sy.start_line as i64, sy.end_line as i64, sy.start_byte as i64, sy.end_byte as i64, sy.body_hash])?;
                let sid = tx.last_insert_rowid();
                ins_fsym.execute(params![sid, sym_words(&sy.name, &sy.qualname)])?;
            }
            ds.objects += 1;
            ds.symbols += p.syms.len();
        }
        tx.commit()?;
        if now_ms() - t0 > budget_ms {
            break;
        }
    }
    // Trigram backfill after a schema change that rebuilt fts_tri (rows with tri=0).
    while now_ms() - t0 <= budget_ms {
        let rows: Vec<(i64, String, String)> = {
            let mut s = st.conn.prepare_cached("SELECT oid, scope, object FROM object_index WHERE tri=0 LIMIT 512")?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?
        };
        if rows.is_empty() {
            break;
        }
        for (_, scope, _) in &rows {
            if !tri_cache.contains_key(scope) {
                let t = trigram_enabled(st, scope);
                tri_cache.insert(scope.clone(), t);
            }
        }
        let home = st.home.clone();
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (oid, scope, obj) in &rows {
            let mut state = 2;
            if *tri_cache.get(scope).unwrap_or(&true) {
                if let Ok(d) = objects::get(&home, scope, obj) {
                    if !crate::policy::is_binary(&d) && d.len() <= TRIGRAM_MAX {
                        tx.execute("INSERT INTO fts_tri(rowid, body) VALUES(?,?)", params![oid, String::from_utf8_lossy(&d).as_ref()])?;
                        state = 1;
                    }
                }
            }
            tx.execute("UPDATE object_index SET tri=? WHERE oid=?", params![state, oid])?;
        }
        tx.commit()?;
        ds.objects += rows.len();
    }
    ds.events = drain_events(st, 2000)?;
    ds.remaining_objects = backlog(st)?;
    // Reclaim space after a big index rebuild (e.g. the v6 trigram change): only when more than
    // 20 MB and a quarter of the file is free. Hooks that hit the brief lock fall back to the spool.
    if ds.remaining_objects == 0 {
        let free: i64 = st.conn.query_row("PRAGMA freelist_count", [], |r| r.get(0)).unwrap_or(0);
        let pages: i64 = st.conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap_or(1);
        let psize: i64 = st.conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap_or(4096);
        if free * psize > 20 * 1024 * 1024 && free * 4 > pages {
            let _ = st.conn.execute_batch("VACUUM;");
        }
    }
    // Planner statistics: without them SQLite picks a full scope scan for symbol lookups.
    if ds.objects >= 500 {
        let _ = st.conn.execute_batch("PRAGMA analysis_limit=1000; ANALYZE;");
    } else if ds.objects > 0 {
        let _ = st.conn.execute_batch("PRAGMA analysis_limit=1000; PRAGMA optimize;");
    }
    ds.millis = now_ms() - t0;
    Ok(ds)
}

pub fn backlog(st: &Store) -> Result<i64> {
    Ok(st.conn.query_row("SELECT (SELECT COUNT(*) FROM index_queue) + (SELECT COUNT(*) FROM object_index WHERE tri=0)", [], |r| r.get(0))?)
}

/// MATCH expression for the position-less trigram index: AND of (a sample of) the needle's trigrams.
/// Candidates must be verified against the bytes (the index only proves all trigrams occur somewhere).
pub fn trigram_match(needle: &str) -> Option<String> {
    let chars: Vec<char> = needle.to_lowercase().chars().collect();
    if chars.len() < 3 {
        return None;
    }
    let n = chars.len() - 2;
    let step = n.div_ceil(24).max(1);
    let mut parts: Vec<String> = (0..n).step_by(step).map(|i| format!("\"{}\"", chars[i..i + 3].iter().collect::<String>().replace('"', "\"\""))).collect();
    let last = format!("\"{}\"", chars[n - 1..].iter().collect::<String>().replace('"', "\"\""));
    if !parts.contains(&last) {
        parts.push(last);
    }
    Some(parts.join(" AND "))
}

fn requeue_all(st: &Store) -> Result<()> {
    st.conn.execute(
        "INSERT OR IGNORE INTO index_queue(scope, object, path)
         SELECT w.project_id, f.object, MIN(f.path) FROM file_states f JOIN worktrees w ON w.id=f.worktree_id
         LEFT JOIN object_index oi ON oi.scope=w.project_id AND oi.object=f.object
         WHERE f.object IS NOT NULL AND oi.oid IS NULL GROUP BY w.project_id, f.object",
        [],
    )?;
    Ok(())
}

pub fn cursor(st: &Store, consumer: &str) -> Result<i64> {
    Ok(st.conn.query_row("SELECT seq FROM cursors WHERE consumer=?", [consumer], |r| r.get(0)).optional()?.unwrap_or(0))
}

/// Events → fts_mem. Cursor read, inserts and cursor update all happen inside one IMMEDIATE
/// transaction, so concurrent callers (parallel UI searches, hooks, drain) cannot index the same
/// events twice.
pub fn drain_events(st: &mut Store, max: usize) -> Result<usize> {
    // cheap lock-free check first: most calls have nothing to do and must not take the write lock
    let from0 = cursor(st, "fts_events")?;
    let pending: bool = st.conn.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE seq>? AND tombstoned=0)", [from0], |r| r.get(0))?;
    if !pending {
        return Ok(0);
    }
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let from: i64 = tx.query_row("SELECT seq FROM cursors WHERE consumer='fts_events'", [], |r| r.get(0)).optional()?.unwrap_or(0);
    let rows: Vec<(i64, String, String, String, Option<String>)> = {
        let mut s = tx.prepare("SELECT seq, id, kind, summary, project_id FROM events WHERE seq>? AND tombstoned=0 ORDER BY seq LIMIT ?")?;
        s.query_map(params![from, max as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let last = rows.last().unwrap().0;
    for (_seq, id, kind, summary, proj) in &rows {
        if matches!(kind.as_str(), "user_prompt" | "tool_ok" | "tool_fail" | "tool_unknown" | "checkpoint" | "note" | "assistant_message" | "session_end") && !summary.is_empty() {
            tx.execute("INSERT INTO fts_mem(text, kind, ref, project) VALUES(?,?,?,?)", params![summary, format!("event:{kind}"), id, proj])?;
        }
    }
    tx.execute(
        "INSERT INTO cursors(consumer,seq,updated_at) VALUES('fts_events',?,?) ON CONFLICT(consumer) DO UPDATE SET seq=excluded.seq, updated_at=excluded.updated_at",
        params![last, now_iso()],
    )?;
    tx.commit()?;
    Ok(rows.len())
}

/// One-time repair: stores written before `drain_events` read its cursor inside the transaction can
/// hold the same event twice in fts_mem. Keeps the first row per event. Guarded by a meta flag.
pub fn dedup_event_fts(st: &mut Store) -> Result<usize> {
    if st.meta_get("fts_mem_dedup")?.as_deref() == Some("1") {
        return Ok(0);
    }
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "DELETE FROM fts_mem WHERE kind LIKE 'event:%' AND rowid NOT IN (SELECT MIN(rowid) FROM fts_mem WHERE kind LIKE 'event:%' GROUP BY ref)",
        [],
    )?;
    tx.execute("INSERT INTO meta(k,v) VALUES('fts_mem_dedup','1') ON CONFLICT(k) DO UPDATE SET v='1'", [])?;
    tx.commit()?;
    Ok(n)
}

/// Drop and rebuild every derived index from journal + objects. Stable IDs are untouched
/// (they live in events/memories/snapshots, not in indexes).
pub fn rebuild(st: &mut Store) -> Result<DrainStats> {
    st.conn.execute_batch(
        "DELETE FROM symbols; DELETE FROM fts_sym; DELETE FROM object_index; DELETE FROM fts_code; DELETE FROM fts_tri; DELETE FROM fts_mem; DELETE FROM cursors WHERE consumer='fts_events';",
    )?;
    // memories are re-indexed from the memories table
    {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut s = tx.prepare("SELECT id, kind, title, body, COALESCE(rationale,''), project_id FROM memories WHERE tombstoned=0")?;
            let rows: Vec<(String, String, String, String, String, Option<String>)> =
                s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<Vec<_>, _>>()?;
            for (id, kind, t, b, ra, p) in rows {
                tx.execute("INSERT INTO fts_mem(text, kind, ref, project) VALUES(?,?,?,?)", params![format!("{t}\n{b}\n{ra}"), format!("memory:{kind}"), id, p])?;
            }
        }
        tx.commit()?;
    }
    requeue_all(st)?;
    let mut total = DrainStats::default();
    loop {
        let d = drain(st, 60_000)?;
        total.objects += d.objects;
        total.symbols += d.symbols;
        total.events += d.events;
        if d.objects == 0 && d.events == 0 {
            break;
        }
    }
    Ok(total)
}

/// Partial reindex: drop derived index rows for objects currently under `prefix`, then re-index them.
pub fn rebuild_partial(st: &mut Store, project: &str, prefix: &str) -> Result<DrainStats> {
    let objs: Vec<(i64, String)> = {
        let mut s = st.conn.prepare(
            "SELECT DISTINCT oi.oid, oi.object FROM object_index oi JOIN current_files cf ON cf.object=oi.object JOIN worktrees w ON w.id=cf.worktree_id AND w.project_id=oi.scope
             WHERE oi.scope=?1 AND (cf.path=?2 OR cf.path LIKE ?2 || '/%' OR ?2='')",
        )?;
        s.query_map(params![project, prefix.trim_end_matches('/')], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?
    };
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (oid, o) in &objs {
        tx.execute("DELETE FROM fts_code WHERE rowid=?", [oid])?;
        tx.execute("DELETE FROM fts_tri WHERE rowid=?", [oid])?;
        tx.execute("DELETE FROM fts_sym WHERE rowid IN (SELECT id FROM symbols WHERE scope=? AND object=?)", params![project, o])?;
        tx.execute("DELETE FROM symbols WHERE scope=? AND object=?", params![project, o])?;
        tx.execute("DELETE FROM object_index WHERE oid=?", [oid])?;
    }
    tx.commit()?;
    requeue_all(st)?;
    let mut d = drain(st, 600_000)?;
    d.remaining_objects = objs.len() as i64;
    Ok(d)
}

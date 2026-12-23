//! Knowledge maintenance, run by the resident process (`men ui`) and by `men maintain`:
//! entity extraction over new journal entries, importance (prior × use × recency − shown in vain), and
//! consolidation of sessions that went quiet without a Stop hook.
use anyhow::Result;
use serde_json::{Value, json};

use crate::store::Store;
use crate::util::now_ms;

/// importance = prior(kind, provenance) + use + slow recency decay (45 days) − what was lost by being shown in
/// vain (trial.rs); user-confirmed rules and reviewed items keep their recency bonus. Use is what a record was
/// good for, not how often it was shown: a record shown by mistake must not rise because of it.
pub fn refresh_importance(st: &mut Store) -> Result<usize> {
    let now = now_ms();
    let rows: Vec<(i64, String, String, i64, i64, String, Option<i64>, i64, f64)> = {
        let mut s = st.conn.prepare("SELECT rid, kind, provenance, access_count, reviewed, status, last_access_ms, created_ms, penalty FROM memories WHERE tombstoned=0")?;
        let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?.flatten().collect();
        v
    };
    let tx = st.conn.transaction()?;
    let mut n = 0;
    for (rid, kind, prov, acc, reviewed, status, last, created, penalty) in rows {
        let age_d = ((now - last.unwrap_or(created)).max(0) as f64) / 86_400_000.0;
        let rec = if reviewed >= 1 || (kind == "instruction" && status == "active") { 1.0 } else { (-age_d / 45.0).exp() };
        let imp = crate::knowledge::base_importance(&kind, &prov) + 0.5 * (1.0 + acc as f64).ln() + rec - penalty.min(1.5);
        n += tx.execute("UPDATE memories SET importance=? WHERE rid=?", rusqlite::params![(imp * 1000.0).round() / 1000.0, rid])?;
    }
    tx.commit()?;
    Ok(n)
}

pub fn tick(st: &mut Store) -> Result<Value> {
    let t0 = now_ms();
    crate::knowledge::retire_expired(st);
    crate::remote::auto_sync_if_due(st);
    let ents = crate::entities::scan(st, 3000).unwrap_or(0);
    let _ = crate::entities::merge_dupes(st);
    let mut imp = 0usize;
    let last: i64 = st.meta_get("importance_ms")?.and_then(|v| v.parse().ok()).unwrap_or(0);
    if now_ms() - last > 10 * 60_000 {
        let _ = crate::trial::update_penalties(st);
        imp = refresh_importance(st)?;
        st.meta_set("importance_ms", &now_ms().to_string())?;
    }
    // sessions that ended without a Stop/SessionEnd hook (closed terminal, crash) or were deferred
    let mut cons = Value::Null;
    if crate::consolidate::enabled(st) && crate::consolidate::calls_today(st) < crate::consolidate::daily_limit(st) && std::env::var("MEN_NO_BACKGROUND").is_err() {
        if let Some(sid) = crate::consolidate::pending_sessions(st, 20 * 60_000, 1)?.into_iter().next() {
            cons = match crate::consolidate::run_session(st, &sid, true, false) {
                Ok(v) => json!({"session": sid, "result": v}),
                Err(e) => json!({"session": sid, "error": format!("{e:#}")}),
            };
        }
    }
    let asked = crate::asked::run_if_due(st).unwrap_or(Value::Null);
    // what consolidation extracted is reviewed by a stronger model, not by the user
    let review = crate::review::run_if_due(st).unwrap_or(Value::Null);
    Ok(json!({"entities": ents, "importance_rows": imp, "consolidation": cons, "auto_review": review, "questions": asked, "millis": now_ms() - t0}))
}

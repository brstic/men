//! Does memory help? A quiet trial on the user's own work: for a share of prompts MEN records what it
//! would have added and stays silent. Comparing what followed shows whether the additions pay off.
//! Rules, personal knowledge, handoffs and vault references are never held back.
use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::store::Store;
use crate::util::{now_ms, sha256_hex};

/// Share of prompts (percent) in which memory is held back; 0 = the trial is off.
pub fn percent(st: &Store) -> i64 {
    st.meta_get("trial_pct").ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0).clamp(0, 50)
}

pub fn set_percent(st: &Store, p: i64) -> Result<()> {
    st.meta_set("trial_pct", &p.clamp(0, 50).to_string())
}

/// The same prompt always falls into the same group (a repeated hook must not flip it).
pub fn held_back(pct: i64, key: &str) -> bool {
    pct > 0 && (u32::from_str_radix(&sha256_hex(format!("trial:{key}").as_bytes())[..8], 16).unwrap_or(0) % 100) < pct as u32
}

pub struct Entry<'a> {
    pub session: &'a str,
    pub project: &'a str,
    pub place: &'a str, // prompt | failure
    pub arm: &'a str,   // on | held
    pub items: &'a [String],
    pub tokens: usize,
}

pub fn record(tx: &rusqlite::Connection, e: &Entry) -> Result<()> {
    tx.execute(
        "INSERT INTO trial(session_id,project_id,at_ms,place,arm,items,tokens) VALUES(?,?,?,?,?,?,?)",
        params![e.session, e.project, now_ms(), e.place, e.arm, serde_json::to_string(e.items)?, e.tokens as i64],
    )?;
    Ok(())
}

/// The user's next message says the result was not right.
pub fn is_correction(p: &str) -> bool {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(r"(?i)^\s*(ne\b|nije\b|nemoj|pogre[sš]n|opet\b|i dalje\b|jo[sš] uvek ne|vrati\b|no\b[ ,.!]|nope|wrong|that'?s not|not what|still (?:not|broken|fail|doesn)|it (?:still|doesn)|undo\b|revert\b|you (?:broke|missed|forgot))|\b(ne radi|nisi (?:uradi|popravi|zavr)|nije (?:to|dobro|re[sš]eno)|rekao sam|rekla sam|i said|doesn'?t work|not working)\b").unwrap()
    })
    .is_match(p)
}

#[derive(Default, Clone)]
struct Turn {
    session: String,
    held: bool,
    items: Vec<String>,
    y: [f64; 4],
}

const MEASURES: [&str; 4] = ["tool calls", "failed calls", "failed tests", "corrected by the user"];

/// What happened between each trial prompt and the next prompt of the same session.
fn turns(st: &Store, project: Option<&str>) -> Result<Vec<Turn>> {
    let mut q = st.conn.prepare("SELECT session_id, at_ms, arm, items FROM trial WHERE place='prompt' AND (?1 IS NULL OR project_id=?1) ORDER BY at_ms")?;
    let rows: Vec<(String, i64, String, String)> = q.query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.flatten().collect();
    let mut next = st.conn.prepare("SELECT observed_ms, summary FROM events WHERE session_id=? AND kind='user_prompt' AND observed_ms>? ORDER BY observed_ms LIMIT 1")?;
    let mut calls = st.conn.prepare(
        "SELECT COUNT(*), COALESCE(SUM(outcome='fail'),0), COALESCE(SUM(outcome='fail' AND is_test=1),0) FROM tool_calls WHERE session_id=? AND started_ms>=? AND started_ms<?",
    )?;
    let now = now_ms();
    let mut out = vec![];
    // the prompt itself is journaled before its trial entry, so a later prompt event is the next one
    for (sid, at, arm, items) in rows {
        let nx: Option<(i64, String)> = next.query_row(params![sid, at], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        // a turn that may still be running is not counted
        if nx.is_none() && now - at < 3_600_000 {
            continue;
        }
        let end = nx.as_ref().map(|n| n.0).unwrap_or(now);
        let (n, f, tf): (i64, i64, i64) = calls.query_row(params![sid, at, end], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        out.push(Turn {
            session: sid,
            held: arm == "held",
            items: serde_json::from_str(&items).unwrap_or_default(),
            y: [n as f64, f as f64, tf as f64, nx.map(|n| is_correction(&n.1) as i64 as f64).unwrap_or(0.0)],
        });
    }
    Ok(out)
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// 95% interval of mean(on) − mean(held), resampling whole sessions (their turns are not independent).
fn interval(ts: &[Turn], k: usize) -> Option<(f64, f64)> {
    let mut by: HashMap<&str, Vec<&Turn>> = HashMap::new();
    for t in ts {
        by.entry(&t.session).or_default().push(t);
    }
    let mut keys: Vec<&&str> = by.keys().collect();
    keys.sort();
    let g: Vec<&Vec<&Turn>> = keys.iter().map(|k| &by[**k]).collect();
    if g.len() < 5 {
        return None;
    }
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut d = vec![];
    for _ in 0..2000 {
        let (mut a, mut b) = (vec![], vec![]);
        for _ in 0..g.len() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            for t in g[(x % g.len() as u64) as usize] {
                if t.held { b.push(t.y[k]) } else { a.push(t.y[k]) }
            }
        }
        if !a.is_empty() && !b.is_empty() {
            d.push(mean(&a) - mean(&b));
        }
    }
    if d.len() < 1000 {
        return None;
    }
    d.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some((d[d.len() * 25 / 1000], d[d.len() * 975 / 1000]))
}

pub fn report(st: &Store, project: Option<&str>) -> Result<Value> {
    let ts = turns(st, project)?;
    let (on, held): (Vec<&Turn>, Vec<&Turn>) = ts.iter().partition(|t| !t.held);
    let mut m = vec![];
    for (k, name) in MEASURES.iter().enumerate() {
        let a = mean(&on.iter().map(|t| t.y[k]).collect::<Vec<_>>());
        let b = mean(&held.iter().map(|t| t.y[k]).collect::<Vec<_>>());
        let ci = interval(&ts, k);
        // every measure is "less is better"
        let verdict = match ci {
            Some((_, hi)) if hi < 0.0 => "memory helps",
            Some((lo, _)) if lo > 0.0 => "memory hurts",
            Some(_) => "no clear difference yet",
            None => "not enough data",
        };
        m.push(json!({"measure": name, "with_memory": a, "without": b, "difference_95": ci.map(|c| vec![c.0, c.1]), "verdict": verdict}));
    }
    let (n, tok): (i64, i64) = st.conn.query_row("SELECT COUNT(*), COALESCE(SUM(tokens),0) FROM trial WHERE arm='on'", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let fails: i64 = st.conn.query_row("SELECT COUNT(*) FROM trial WHERE place='failure' AND arm='on'", [], |r| r.get(0))?;
    Ok(json!({"held_back_percent": percent(st), "turns_with_memory": on.len(), "turns_without": held.len(), "measures": m,
        "added": {"times": n, "tokens": tok, "recipes_at_failure": fails}, "demoted": demoted(st)}))
}

fn demoted(st: &Store) -> i64 {
    st.conn.query_row("SELECT COUNT(*) FROM memories WHERE penalty>0 AND tombstoned=0", [], |r| r.get(0)).unwrap_or(0)
}

/// Verdicts older than this no longer count against a record: it gets another chance.
const FORGIVE_MS: i64 = 120 * 86_400_000;

/// Records shown again and again to work they have nothing to do with (the verdicts are given when a
/// conversation is read, `consolidate.rs`): key → what it loses. One real use clears a record, and it takes
/// three different conversations to blame it. Rules, wishes of the user, constraints, reminders and what holds
/// everywhere are never blamed: they are quiet by nature.
fn in_vain(st: &Store) -> Result<HashMap<String, f64>> {
    let mut q = st.conn.prepare(
        "SELECT substr(d.item,5), d.session_id, d.item_ver FROM delivered d WHERE d.item LIKE 'use:%' AND d.delivered_at>=?1
         AND EXISTS(SELECT 1 FROM memories m WHERE m.key=substr(d.item,5) AND m.project_id IS NOT NULL AND m.kind NOT IN ('instruction','preference','constraint','reminder'))
         ORDER BY d.delivered_at, d.rowid",
    )?;
    let rows: Vec<(String, String, String)> = q.query_map([crate::util::iso(now_ms() - FORGIVE_MS)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
    // key → conversations since its last real use: beside the point, fitting
    let mut by: HashMap<String, (HashSet<String>, HashSet<String>)> = HashMap::new();
    for (key, sid, how) in rows {
        let e = by.entry(key).or_default();
        match how.as_str() {
            "used" => *e = Default::default(),
            "unrelated" => drop(e.0.insert(sid)),
            _ => drop(e.1.insert(sid)),
        }
    }
    Ok(by.into_iter().filter(|(_, (x, f))| x.len() >= 3 && x.len() >= 3 * f.len()).map(|(k, (x, _))| (k, (1.0 + 0.5 * (x.len() as f64 - 3.0)).min(3.0))).collect())
}

/// A memory that is shown in vain, or after which things went worse than when it was held back, loses
/// priority (nothing is deleted; it is recomputed from scratch each time, so it also goes away).
pub fn update_penalties(st: &mut Store) -> Result<usize> {
    let mut lost = in_vain(st)?;
    for (k, d) in worse(st)? {
        let e = lost.entry(k).or_default();
        *e = e.max(d);
    }
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("UPDATE memories SET penalty=0 WHERE penalty<>0", [])?;
    for (k, d) in &lost {
        tx.execute("UPDATE memories SET penalty=? WHERE key=?", params![d, k])?;
    }
    tx.commit()?;
    Ok(lost.len())
}

fn worse(st: &Store) -> Result<Vec<(String, f64)>> {
    let ts = turns(st, None)?;
    if ts.iter().filter(|t| t.held).count() < 4 {
        return Ok(vec![]);
    }
    let bad = |t: &Turn| t.y[1].min(5.0) + 2.0 * t.y[3];
    let mut by: HashMap<&str, (Vec<f64>, Vec<f64>)> = HashMap::new();
    for t in &ts {
        for i in &t.items {
            let e = by.entry(i.as_str()).or_default();
            if t.held { e.1.push(bad(t)) } else { e.0.push(bad(t)) }
        }
    }
    let var = |v: &[f64]| {
        let m = mean(v);
        v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() as f64 - 1.0)
    };
    Ok(by
        .iter()
        .filter(|(_, (a, b))| a.len() >= 8 && b.len() >= 4)
        .filter_map(|(k, (a, b))| {
            let d = mean(a) - mean(b);
            let se = (var(a) / a.len() as f64 + var(b) / b.len() as f64).sqrt();
            (d > 2.0 * se && d > 0.25).then(|| (k.to_string(), d.min(3.0)))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_are_stable_and_sized() {
        assert!((0..500).all(|i| !held_back(0, &i.to_string())));
        let n = (0..10_000).filter(|i| held_back(15, &i.to_string())).count();
        assert!((1300..1700).contains(&n), "{n}");
        assert_eq!(held_back(15, "abc"), held_back(15, "abc"));
    }
    #[test]
    fn corrections() {
        for p in ["ne radi", "nije dobro, probaj opet", "no, use the other file", "it still fails", "Opet ista greška", "i dalje isto"] {
            assert!(is_correction(p), "{p}");
        }
        for p in ["ok, dalje", "now add tests", "nastavi", "sada napravi izveštaj", "note that the port is 80"] {
            assert!(!is_correction(p), "{p}");
        }
    }
}

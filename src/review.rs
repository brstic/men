//! Automatic review of what MEN extracted on its own (`origin auto:*`): a stronger model (default
//! `claude -p --model opus --effort medium`) reads the new entries next to the ones that look like them
//! and decides for each: keep, fix, merge into an existing entry, drop, or — rarely — leave it to the user.
//!
//! `reviewed`: 0 new · 1 reviewed by the user · 2 reviewed automatically · -1 the reviewer was unsure
//! (the only ones the user is asked about). Rules (`instruction`) are never reviewed here: a model can
//! only propose them, the user confirms. A dropped entry is retracted, not deleted, and can be restored.
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::store::Store;
use crate::util::{now_ms, one_line};

const BATCH: usize = 40;
const DEBOUNCE_MS: i64 = 10 * 60_000;
/// entries younger than this wait (consolidation may still add their neighbours)
const MIN_AGE_MS: i64 = 2 * 60_000;

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["decisions"],"properties":{
 "decisions":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["key","action","reason"],"properties":{
  "key":{"type":"string"},
  "action":{"type":"string","enum":["keep","edit","merge","drop","unsure"]},
  "title":{"type":"string"},
  "kind":{"type":"string","enum":["decision","constraint","failure_cause","attempt","procedure","fact","preference"]},
  "scope":{"type":"string","enum":["project","personal","global"]},
  "merge_into":{"type":"string"},
  "reason":{"type":"string"}}}}}}"#;

const INSTRUCTIONS: &str = r#"You are the curator of a developer's long-term memory (MEN). Another model extracted the CANDIDATES below from conversations with Claude Code. Decide for EVERY candidate, so the user does not have to:

- keep: true, useful later (a decision and why, a constraint, a cause of a failure, a procedure, a fact about the user, their projects, people, servers, devices), and not already covered.
- edit: worth keeping but the title is vague, wrong or too long, or the kind/scope is wrong. Give the corrected "title" (one clear sentence, same language as the original) and/or "kind"/"scope". Never invent facts that are not in the candidate or its evidence.
- merge: says the same as an EXISTING entry (or another candidate) — give its key in "merge_into"; the other one stays.
- drop: noise — transient task chatter ("now we will fix X"), a status that was only true for a moment (one that says until when it holds is not noise: it ends by itself), something obvious or generic, a guess with no basis in the evidence, something contradicted by the evidence, or a secret/credential.
- unsure: ONLY when a human must decide (e.g. two candidates contradict each other and the evidence does not say which holds). Use it rarely.

Scope: "personal" = about the user themselves (preferences, setup, how they like to work) and valid in every project; "project" = about this project; "global" = general technical knowledge worth having everywhere.
Be decisive. Answer with one decision per candidate key. "reason" is a few words."#;

pub fn enabled(st: &Store) -> bool {
    crate::consolidate::enabled(st) && st.meta_get("auto_review").ok().flatten().as_deref() != Some("off")
}

fn model(st: &Store) -> String {
    st.meta_get("review_model").ok().flatten().filter(|m| !m.is_empty()).unwrap_or_else(|| "opus".into())
}

fn effort(st: &Store) -> Option<String> {
    match st.meta_get("review_effort").ok().flatten() {
        Some(e) if e == "none" || e == "default" || e.is_empty() => None,
        Some(e) => Some(e),
        None => Some("medium".into()),
    }
}

/// Unreviewed automatic entries waiting for the reviewer.
pub fn pending(st: &Store) -> i64 {
    st.conn
        .query_row(
            "SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=0 AND status='active' AND tombstoned=0 AND kind NOT IN ('instruction','reminder') AND created_ms<=?",
            [now_ms() - MIN_AGE_MS],
            |r| r.get(0),
        )
        .unwrap_or(0)
}

/// Run when due: something is pending, the last run was a while ago, the daily LLM limit allows it.
pub fn run_if_due(st: &mut Store) -> Option<Value> {
    if !enabled(st) || std::env::var("MEN_NO_BACKGROUND").is_ok() || pending(st) == 0 {
        return None;
    }
    let last: i64 = st.meta_get("auto_review_ms").ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0);
    if now_ms() - last < DEBOUNCE_MS || crate::consolidate::calls_today(st) >= crate::consolidate::daily_limit(st) {
        return None;
    }
    Some(run(st).unwrap_or_else(|e| json!({"error": format!("{e:#}")})))
}

struct Cand {
    id: String,
    key: String,
    kind: String,
    scope: String,
    title: String,
    body: String,
    rationale: Option<String>,
    project: Option<String>,
    ends: Option<i64>,
}

/// One review pass over at most `BATCH` pending entries (one model call).
pub fn run(st: &mut Store) -> Result<Value> {
    let Some(_lock) = crate::store::FileLock::try_lock(&st.locks_dir().join("review.lock"), true)? else {
        return Ok(json!({"skipped": "already running"}));
    };
    if crate::consolidate::calls_today(st) >= crate::consolidate::daily_limit(st) && std::env::var("MEN_REVIEW_REPLAY").is_err() {
        return Ok(json!({"skipped": "daily LLM call limit reached"}));
    }
    st.meta_set("auto_review_ms", &now_ms().to_string())?;
    let cands: Vec<Cand> = {
        let mut s = st.conn.prepare(
            "SELECT id, key, kind, scope, title, body, rationale, project_id, expires_ms FROM memories
             WHERE origin LIKE 'auto:%' AND reviewed=0 AND status='active' AND tombstoned=0 AND kind NOT IN ('instruction','reminder') AND created_ms<=?
             ORDER BY created_ms LIMIT ?",
        )?;
        s.query_map(params![now_ms() - MIN_AGE_MS, BATCH as i64], |r| {
            Ok(Cand { id: r.get(0)?, key: r.get(1)?, kind: r.get(2)?, scope: r.get(3)?, title: r.get(4)?, body: r.get(5)?, rationale: r.get(6)?, project: r.get(7)?, ends: r.get(8)? })
        })?
        .flatten()
        .collect()
    };
    if cands.is_empty() {
        return Ok(json!({"skipped": "nothing to review"}));
    }
    // candidates, each with its evidence and the existing entries that look like it
    let mut text = String::new();
    let mut existing: Vec<(String, String)> = vec![];
    for c in &cands {
        let pname: String = c.project.as_deref().and_then(|p| st.conn.query_row("SELECT name FROM projects WHERE id=?", [p], |r| r.get(0)).ok()).unwrap_or_else(|| "-".into());
        text.push_str(&format!("\n### {} [{}|{}] project {}\n{}", c.key, c.kind, c.scope, pname, one_line(&c.title, 300)));
        if !c.body.trim().is_empty() {
            text.push_str(&format!("\n  body: {}", one_line(&c.body, 400)));
        }
        if let Some(e) = c.ends {
            text.push_str(&format!("\n  holds until: {}", &crate::util::local_minute(e)[..10]));
        }
        if let Some(r) = c.rationale.as_deref().filter(|r| !r.trim().is_empty()) {
            text.push_str(&format!("\n  why: {}", one_line(r, 200)));
        }
        let ev: Vec<String> = st
            .conn
            .prepare("SELECT e.summary FROM links l JOIN events e ON e.id=l.to_id WHERE l.from_id=? AND l.to_kind='event' LIMIT 2")?
            .query_map([&c.id], |r| r.get::<_, String>(0))?
            .flatten()
            .collect();
        for e in ev {
            text.push_str(&format!("\n  evidence (the conversation): {}", one_line(&e, 400)));
        }
        if let Ok(sim) = crate::ui::similar(st, &c.key) {
            for x in sim["candidates"].as_array().cloned().unwrap_or_default().into_iter().take(3) {
                let (k, t) = (x["key"].as_str().unwrap_or("").to_string(), x["title"].as_str().unwrap_or("").to_string());
                if !k.is_empty() && !cands.iter().any(|c| c.key == k) && !existing.iter().any(|e| e.0 == k) {
                    existing.push((k, t));
                }
            }
        }
    }
    let ex = existing.iter().map(|(k, t)| format!("{k}: {}", one_line(t, 200))).collect::<Vec<_>>().join("\n");
    let prompt = format!("{INSTRUCTIONS}\n\nEXISTING ENTRIES THAT LOOK SIMILAR (key: title):\n{}\n\nCANDIDATES:{text}\n", if ex.is_empty() { "(none)".into() } else { ex });
    let (prompt, _) = crate::policy::redact(&prompt, "review");
    let (m, e) = (model(st), effort(st));
    let replay = std::env::var("MEN_REVIEW_REPLAY").ok().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let out = match replay.map(Ok).unwrap_or_else(|| crate::consolidate::call_llm_with(&prompt, &m, e.as_deref(), SCHEMA)) {
        Ok(v) => {
            crate::consolidate::record_usage(st, prompt.len(), v.to_string().len(), false);
            v
        }
        Err(err) => {
            crate::consolidate::record_usage(st, prompt.len(), 0, true);
            crate::store::set_health(&st.conn, "auto_review", &format!("error: {}", one_line(&format!("{err:#}"), 200)));
            return Err(err);
        }
    };
    if std::env::var_os("MEN_DEBUG_LLM").is_some() {
        let _ = std::fs::write(st.home.join("tmp").join(format!("review-{}.json", now_ms())), json!({"prompt": prompt, "output": out}).to_string());
    }
    let applied = apply(st, &cands, &out)?;
    crate::store::set_health(&st.conn, "auto_review", &format!("ok: {}", applied["summary"].as_str().unwrap_or("")));
    Ok(applied)
}

fn apply(st: &mut Store, cands: &[Cand], out: &Value) -> Result<Value> {
    let run_id = format!("R-{}", now_ms());
    let (mut kept, mut edited, mut merged, mut dropped, mut unsure, mut failed) = (0, 0, 0, 0, 0, 0);
    let mut log = vec![];
    for d in out["decisions"].as_array().cloned().unwrap_or_default() {
        let Some(key) = crate::util::meant(d["key"].as_str().unwrap_or(""), cands.iter().map(|c| c.key.as_str())) else { continue };
        let Some(c) = cands.iter().find(|c| c.key == key) else { continue };
        let reason = one_line(d["reason"].as_str().unwrap_or(""), 160);
        let action = d["action"].as_str().unwrap_or("unsure");
        let r: Result<()> = (|| {
            match action {
                "keep" => {
                    st.conn.execute("UPDATE memories SET reviewed=2 WHERE id=?", [&c.id])?;
                    kept += 1;
                }
                "edit" => {
                    let mut p = std::collections::HashMap::new();
                    p.insert("key".to_string(), c.key.clone());
                    if let Some(t) = d["title"].as_str().filter(|t| !t.trim().is_empty()) {
                        p.insert("title".into(), t.to_string());
                    }
                    if let Some(k) = d["kind"].as_str() {
                        p.insert("kind".into(), k.to_string());
                    }
                    if let Some(s) = d["scope"].as_str() {
                        p.insert("scope".into(), s.to_string());
                    }
                    let v = crate::ui::memory_edit_as(st, &p, "model", "auto:review")?;
                    let nid = v["id"].as_str().unwrap_or("").to_string();
                    st.conn.execute("UPDATE memories SET reviewed=2 WHERE id=?", [&nid])?;
                    st.conn.execute("UPDATE memories SET reviewed=2 WHERE id=?", [&c.id])?;
                    edited += 1;
                }
                "merge" => {
                    let into = d["merge_into"].as_str().unwrap_or("");
                    crate::ui::merge(st, &c.key, into)?;
                    // the merge marks the survivor as the user's choice; here it was the reviewer's
                    st.conn.execute("UPDATE memories SET reviewed=2 WHERE key=? AND reviewed=1 AND status='active' AND origin LIKE 'auto:%'", [into])?;
                    merged += 1;
                }
                "drop" => {
                    drop_entry(st, &c.key, &run_id)?;
                    dropped += 1;
                }
                _ => {
                    st.conn.execute("UPDATE memories SET reviewed=-1 WHERE id=?", [&c.id])?;
                    unsure += 1;
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            failed += 1;
            log.push(json!({"key": key, "action": action, "error": format!("{e:#}")}));
        } else {
            log.push(json!({"key": key, "title": one_line(&c.title, 120), "action": action, "reason": reason, "into": d["merge_into"]}));
        }
    }
    let summary = format!("kept {kept}, fixed {edited}, merged {merged}, dropped {dropped}, unsure {unsure}{}", if failed > 0 { format!(", failed {failed}") } else { String::new() });
    // the decisions stay readable (Knowledge → Review shows what was done and allows undo)
    let entry = json!({"run": run_id, "at": now_ms(), "summary": summary, "decisions": log});
    let mut hist: Vec<Value> = st.meta_get("auto_review_log").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    hist.insert(0, entry.clone());
    hist.truncate(20);
    st.meta_set("auto_review_log", &serde_json::to_string(&hist)?)?;
    Ok(json!({"run": run_id, "summary": summary, "kept": kept, "edited": edited, "merged": merged, "dropped": dropped, "unsure": unsure, "failed": failed, "decisions": log}))
}

/// Retract a dropped entry (out of recall and handoff; history keeps it; restorable).
fn drop_entry(st: &mut Store, key: &str, run_id: &str) -> Result<()> {
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let ids: Vec<String> = tx.prepare("SELECT id FROM memories WHERE key=? AND status IN ('active','proposed','conflict')")?.query_map([key], |r| r.get(0))?.flatten().collect();
    for i in &ids {
        tx.execute("DELETE FROM fts_mem WHERE ref=?", [i])?;
        tx.execute("DELETE FROM vectors WHERE ref=?", [i])?;
        tx.execute("INSERT OR IGNORE INTO links(from_id,rel,to_kind,to_id,created_at) VALUES(?,'auto_dropped','review',?,?)", params![i, run_id, crate::util::now_iso()])?;
    }
    tx.execute("UPDATE memories SET status='retracted', superseded_ms=?, reviewed=2 WHERE key=? AND status IN ('active','proposed','conflict')", params![now_ms(), key])?;
    tx.commit()?;
    Ok(())
}

/// Undo an automatic drop: the entry is active again and searchable.
pub fn restore(st: &mut Store, key: &str) -> Result<Value> {
    let row: Option<(String, String, String, String, Option<String>, Option<String>)> = st
        .conn
        .query_row(
            "SELECT m.id, m.kind, m.title, m.body, m.rationale, m.project_id FROM memories m JOIN links l ON l.from_id=m.id AND l.rel='auto_dropped'
             WHERE m.key=? AND m.status='retracted' ORDER BY m.version DESC LIMIT 1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    let Some((id, kind, t, b, ra, p)) = row else { anyhow::bail!("{key} was not dropped by the automatic review") };
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("UPDATE memories SET status='active', superseded_ms=NULL, reviewed=1 WHERE id=?", [&id])?;
    tx.execute("DELETE FROM links WHERE from_id=? AND rel='auto_dropped'", [&id])?;
    tx.execute("INSERT INTO fts_mem(text, kind, ref, project) VALUES(?,?,?,?)", params![format!("{t}\n{b}\n{}", ra.unwrap_or_default()), format!("memory:{kind}"), id, p])?;
    tx.commit()?;
    Ok(json!({"ok": true, "restored": key}))
}

/// What the automatic review did lately (for the UI).
pub fn recent(st: &Store) -> Value {
    let hist: Vec<Value> = st.meta_get("auto_review_log").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    json!({"enabled": enabled(st), "model": model(st), "effort": effort(st), "pending": pending(st), "runs": hist})
}

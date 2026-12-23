//! Long-term knowledge (memories, rules), tasks with CAS state, checkpoints, evidence links.
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::ident::Ident;
use crate::journal::{NewEvent, append_tx};
use crate::policy::redact;
use crate::store::Store;
use crate::util::{iso, new_id, now_iso, now_ms, one_line};

pub const KINDS: &[&str] = &["decision", "constraint", "preference", "procedure", "failure_cause", "fact", "instruction", "note", "attempt", "recipe", "reminder"];

/// Kinds Claude, the CLI and the consolidation may write; a recipe is written only by MEN, from evidence.
pub fn writable_kinds() -> Vec<&'static str> {
    KINDS.iter().copied().filter(|k| *k != "recipe").collect()
}

/// Title of a task created by a checkpoint with no request to name it.
pub const UNTITLED_TASK: &str = "untitled task";
/// Prefix of the model's own end-of-turn statement in an automatic checkpoint (a claim, not evidence).
pub const MODEL_CLAIM_PREFIX: &str = "(model, unverified) ";
/// The same prefix as written by older versions (Serbian), still present in stored checkpoints.
const MODEL_CLAIM_PREFIX_LEGACY: &str = "(model, nepotvrđeno) ";

/// The model's claim without its "(model, unverified)" marker (current or legacy spelling).
pub fn strip_model_claim(s: &str) -> &str {
    s.strip_prefix(MODEL_CLAIM_PREFIX).or_else(|| s.strip_prefix(MODEL_CLAIM_PREFIX_LEGACY)).unwrap_or(s)
}

pub fn key_prefix(kind: &str) -> &'static str {
    match kind {
        "decision" => "D",
        "instruction" => "R",
        "constraint" => "K",
        "failure_cause" => "F",
        "preference" => "P",
        "procedure" => "PR",
        "attempt" => "A",
        "note" => "N",
        "recipe" => "RC",
        "reminder" => "RM",
        _ => "M",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Memory {
    pub id: String,
    pub key: String,
    pub version: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub rationale: Option<String>,
    pub alternatives: Value,
    pub scope: String,
    pub project_id: Option<String>,
    pub worktree_id: Option<String>,
    pub task_id: Option<String>,
    pub provenance: String,
    pub status: String,
    pub created_at: String,
    pub created_ms: i64,
    pub confirmed_at: Option<String>,
    pub valid_rev: Option<String>,
    pub valid_snap: Option<i64>,
    pub revalidate: Value,
    pub expires_ms: Option<i64>,
    pub superseded_ms: Option<i64>,
}

pub const MEM_COLS: &str = "id,key,version,kind,title,body,rationale,alternatives,scope,project_id,worktree_id,task_id,provenance,status,created_at,created_ms,confirmed_at,valid_rev,valid_snap,revalidate,expires_ms,superseded_ms";

pub fn mem_from_row(r: &rusqlite::Row) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: r.get(0)?,
        key: r.get(1)?,
        version: r.get(2)?,
        kind: r.get(3)?,
        title: r.get(4)?,
        body: r.get(5)?,
        rationale: r.get(6)?,
        alternatives: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(json!([])),
        scope: r.get(8)?,
        project_id: r.get(9)?,
        worktree_id: r.get(10)?,
        task_id: r.get(11)?,
        provenance: r.get(12)?,
        status: r.get(13)?,
        created_at: r.get(14)?,
        created_ms: r.get(15)?,
        confirmed_at: r.get(16)?,
        valid_rev: r.get(17)?,
        valid_snap: r.get(18)?,
        revalidate: serde_json::from_str(&r.get::<_, String>(19)?).unwrap_or(json!({})),
        expires_ms: r.get(20)?,
        superseded_ms: r.get(21)?,
    })
}

pub fn get_memory(conn: &Connection, id_or_key: &str) -> Result<Option<Memory>> {
    let q = format!("SELECT {MEM_COLS} FROM memories WHERE (id=?1 OR key=?1) AND tombstoned=0 ORDER BY (status='active') DESC, (status='proposed') DESC, (status='conflict'), version DESC LIMIT 1");
    Ok(conn.query_row(&q, [id_or_key], mem_from_row).optional()?)
}

pub fn versions(conn: &Connection, key: &str) -> Result<Vec<Memory>> {
    let q = format!("SELECT {MEM_COLS} FROM memories WHERE key=? AND tombstoned=0 ORDER BY version, rid");
    let mut s = conn.prepare(&q)?;
    let v = s.query_map([key], mem_from_row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

#[derive(Debug, Clone, Default)]
pub struct RememberArgs {
    pub kind: String,
    pub title: String,
    pub body: String,
    pub rationale: Option<String>,
    pub alternatives: Vec<String>,
    pub scope: String,
    pub key: Option<String>,
    pub expected_version: Option<i64>,
    pub idem_key: Option<String>,
    pub sources: Vec<String>,
    pub affects: Vec<String>,
    pub revalidate_paths: Vec<String>,
    pub expires_ms: Option<i64>,
    /// Trusted caller context: "user" (CLI / user's own prompt) or "model" (MCP).
    pub caller: String,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    /// who wrote it: mcp | cli | ui | auto:llm | auto:rule (shown and reviewable in the UI)
    pub origin: Option<String>,
    /// when it started to hold in the world (bi-temporal: created_ms is when MEN learned it)
    pub valid_from_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RememberOut {
    pub id: String,
    pub key: String,
    pub version: i64,
    pub status: String,
    pub provenance: String,
    pub durability: String,
    pub note: Option<String>,
    pub conflict_with: Option<String>,
}

/// Prior importance of a memory: the user's own words and rules matter most, then decisions with
/// reasons and failure causes; `maintain` adds use and recency on top.
pub fn base_importance(kind: &str, provenance: &str) -> f64 {
    let k = match kind {
        "instruction" => 3.0,
        "decision" | "constraint" => 2.0,
        "failure_cause" | "preference" => 1.8,
        "procedure" | "recipe" | "reminder" => 1.5,
        "fact" => 1.2,
        "attempt" => 1.0,
        _ => 0.6,
    };
    k + match provenance {
        "user_claim" => 1.0,
        "tool_observation" => 0.5,
        _ => 0.0,
    }
}

fn add_link(tx: &Transaction, from: &str, rel: &str, to_kind: &str, to: &str) -> Result<()> {
    tx.execute("INSERT OR IGNORE INTO links(from_id,rel,to_kind,to_id,created_at) VALUES(?,?,?,?,?)", params![from, rel, to_kind, to, now_iso()])?;
    Ok(())
}

fn norm(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn remember(st: &mut Store, id: &Ident, a: RememberArgs) -> Result<RememberOut> {
    if !KINDS.contains(&a.kind.as_str()) {
        bail!("INVALID_KIND: {} (allowed: {})", a.kind, writable_kinds().join(", "));
    }
    if a.kind == "recipe" && a.caller != "engine" {
        bail!("INVALID_KIND: recipes are recorded by MEN from a failed and then passed check, not written by hand");
    }
    if a.title.trim().is_empty() {
        bail!("INVALID_ARGUMENT: text is required");
    }
    let (title, r1) = redact(&a.title, "title");
    let (body, r2) = redact(&a.body, "body");
    let rationale = a.rationale.as_ref().map(|r| redact(r, "rationale").0);
    let alternatives: Vec<String> = a.alternatives.iter().map(|x| redact(x, "alt").0).collect();
    let redacted = !r1.is_empty() || !r2.is_empty();
    let scope = match a.scope.as_str() {
        "" | "project" => "project",
        "worktree" => "worktree",
        "task" => "task",
        "global" => "global",
        // about the user (any project): preferences, people, devices, accounts — see `men_profile`
        // ("lično"/"licno" are the Serbian spellings, accepted as input)
        "personal" | "lično" | "licno" | "user" => "personal",
        s => bail!("INVALID_SCOPE: {s}"),
    }
    .to_string();
    // Only the user makes knowledge apply to every project. A model-written fact/decision/constraint
    // asked for as `global` is stored for this project (a proposed rule keeps its requested scope: it
    // takes effect only after the user confirms it).
    let scope_narrowed = scope == "global" && a.caller != "user" && a.kind != "instruction";
    let scope = if scope_narrowed { "project".to_string() } else { scope };
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(ik) = &a.idem_key {
        let full = format!("mem:{}:{}", id.project_id, ik);
        if let Some(m) = tx.query_row(&format!("SELECT {MEM_COLS} FROM memories WHERE idem_key=?"), [&full], mem_from_row).optional()? {
            return Ok(RememberOut { id: m.id, key: m.key, version: m.version, status: m.status, provenance: m.provenance, durability: "committed(duplicate)".into(), note: Some("repeated idem_key: the existing record is returned".into()), conflict_with: None });
        }
    }
    // Provenance from verified sources only.
    let mut provenance = if a.caller == "user" { "user_claim".to_string() } else { "model_inference".to_string() };
    let mut source_links = vec![];
    for s in &a.sources {
        let row: Option<(String, Option<String>)> = tx.query_row("SELECT kind, project_id FROM events WHERE id=?", [s], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        match row {
            Some((k, p)) if p.as_deref() == Some(id.project_id.as_str()) => {
                // an automatic extraction cites the user's words but is still the extractor's reading of them
                let auto = a.origin.as_deref().map(|o| o.starts_with("auto:")).unwrap_or(false);
                if k == "user_prompt" && provenance == "model_inference" && !auto {
                    provenance = "user_claim".into();
                }
                if (k == "tool_ok" || k == "tool_fail") && provenance == "model_inference" && !auto {
                    provenance = "tool_observation".into();
                }
                source_links.push((s.clone(), if k.starts_with("tool_") { "verified_by" } else { "derived_from" }));
            }
            Some(_) => bail!("SCOPE_VIOLATION: source {s} belongs to another project"),
            None => {
                // could be memory/symbol reference
                if get_memory(&tx, s)?.is_some() {
                    source_links.push((s.clone(), "derived_from"));
                } else {
                    bail!("UNKNOWN_SOURCE: {s}");
                }
            }
        }
    }
    // Rule authority: model can only propose; user caller confirms.
    let mut status = if a.kind == "instruction" && a.caller != "user" { "proposed" } else { "active" }.to_string();
    let project_id = if scope == "global" || scope == "personal" { None } else { Some(id.project_id.clone()) };
    // Existing logical key?
    let key_existing: Option<Memory> = match &a.key {
        Some(k) => tx
            // the current version is the newest one that is not a recorded conflict: a conflict row
            // must not become the base that every later compare-and-set is checked against
            .query_row(&format!("SELECT {MEM_COLS} FROM memories WHERE key=? AND tombstoned=0 ORDER BY (status='conflict'), version DESC LIMIT 1"), [k], mem_from_row)
            .optional()?,
        None => None,
    };
    if a.key.is_some() && key_existing.is_none() {
        bail!("UNKNOWN_KEY: {}", a.key.clone().unwrap());
    }
    // Repeated rumor: same normalized text + kind already active, no new evidence → no new confirmation.
    if key_existing.is_none() {
        let dup: Option<Memory> = tx
            .query_row(
                &format!("SELECT {MEM_COLS} FROM memories WHERE project_id IS ? AND kind=? AND status IN ('active','proposed') AND tombstoned=0 AND lower(title)=? LIMIT 1"),
                params![project_id, a.kind, title.to_lowercase()],
                mem_from_row,
            )
            .optional()?;
        if let Some(d) = dup {
            if norm(&d.title) == norm(&title) && source_links.iter().all(|(_, rel)| *rel != "verified_by") {
                return Ok(RememberOut { id: d.id, key: d.key, version: d.version, status: d.status, provenance: d.provenance, durability: "committed(existing)".into(), note: Some("the same claim already exists; repeating it is not independent confirmation".into()), conflict_with: None });
            }
        }
    }
    let (key, version, mut conflict_with) = match &key_existing {
        Some(cur) => {
            let maxv: i64 = tx.query_row("SELECT COALESCE(MAX(version),0) FROM memories WHERE key=?", [&cur.key], |r| r.get(0))?;
            (cur.key.clone(), maxv.max(cur.version) + 1, None::<String>)
        }
        None => (new_id(key_prefix(&a.kind)), 1, None),
    };
    if let (Some(cur), Some(exp)) = (&key_existing, a.expected_version) {
        if exp != cur.version {
            status = "conflict".into();
            conflict_with = Some(cur.id.clone());
        }
    }
    let mid = format!("{key}.v{version}{}", if status == "conflict" { format!("c{}", &new_id("x")[2..8]) } else { String::new() });
    let ms = now_ms();
    let revalidate = json!({"paths": a.revalidate_paths, "affects": a.affects});
    // journal source: user CLI/UI, MCP tool, or the CLI run from the agent's own shell
    let ev_source = match a.caller.as_str() {
        "user" => "cli",
        "model-cli" => "cli:agent",
        "engine" => "engine",
        _ => "mcp:men_remember",
    };
    let mut ev = NewEvent::new("remember", ev_source, if a.caller == "user" { "user" } else { "model" }, format!("remember:{mid}"));
    ev.project_id = Some(id.project_id.clone());
    ev.worktree_id = Some(id.worktree_id.clone());
    ev.checkout_id = Some(id.checkout_id.clone());
    ev.session_id = a.session_id.clone();
    ev.task_id = a.task_id.clone();
    ev.git_head = id.loc.head.clone();
    ev.summary = format!("{} {}: {}", a.kind, key, one_line(&title, 200));
    ev.payload = json!({"memory": mid, "kind": a.kind});
    let ap = append_tx(&tx, &mut ev)?;
    let valid_snap: Option<i64> = tx.query_row("SELECT MAX(seq) FROM snapshots WHERE worktree_id=?", [&id.worktree_id], |r| r.get(0)).optional()?.flatten();
    tx.execute(
        "INSERT INTO memories(id,key,version,kind,title,body,rationale,alternatives,scope,project_id,worktree_id,task_id,session_id,provenance,status,
          created_at,created_ms,confirmed_at,valid_rev,valid_snap,revalidate,expires_ms,idem_key,source_seq,origin,valid_from_ms,importance,reviewed)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            mid,
            key,
            version,
            a.kind,
            title,
            body,
            rationale,
            serde_json::to_string(&alternatives)?,
            scope,
            project_id,
            id.worktree_id,
            a.task_id,
            a.session_id,
            provenance,
            status,
            iso(ms),
            ms,
            if status == "active" && a.kind == "instruction" { Some(now_iso()) } else { None },
            id.loc.head,
            valid_snap,
            revalidate.to_string(),
            a.expires_ms,
            a.idem_key.as_ref().map(|k| format!("mem:{}:{}", id.project_id, k)),
            ap.seq,
            a.origin.clone().unwrap_or_else(|| match a.caller.as_str() { "user" => "cli".into(), "model-cli" => "cli:agent".into(), _ => "mcp".into() }),
            a.valid_from_ms,
            base_importance(&a.kind, &provenance),
            (a.caller == "user") as i64
        ],
    )?;
    if let Some(cur) = &key_existing {
        if status == "conflict" {
            add_link(&tx, &mid, "contradicts", "memory", &cur.id)?;
        } else if status == "active" || status == "proposed" {
            if status == "active" {
                tx.execute("UPDATE memories SET status='superseded', superseded_ms=? WHERE key=? AND id<>? AND status IN ('active','proposed')", params![ms, key, mid])?;
            }
            add_link(&tx, &mid, "supersedes", "memory", &cur.id)?;
            // said first as a new record, then again under the key it replaces: one of them is enough
            if status == "active" {
                tx.execute(
                    "UPDATE memories SET status='superseded', superseded_ms=? WHERE key<>? AND kind=? AND project_id IS ? AND status='active' AND tombstoned=0 AND lower(title)=?",
                    params![ms, key, a.kind, project_id, title.to_lowercase()],
                )?;
            }
        }
    }
    for (s, rel) in &source_links {
        add_link(&tx, &mid, rel, if s.starts_with("E-") { "event" } else { "memory" }, s)?;
    }
    for af in &a.affects {
        add_link(&tx, &mid, "affects_symbol", "symbol", af)?;
    }
    tx.execute(
        "INSERT INTO fts_mem(text, kind, ref, project) VALUES(?,?,?,?)",
        params![format!("{title}\n{body}\n{}\n{}", rationale.clone().unwrap_or_default(), alternatives.join("\n")), format!("memory:{}", a.kind), mid, project_id],
    )?;
    tx.commit()?;
    Ok(RememberOut {
        id: mid,
        key,
        version,
        status: status.clone(),
        provenance,
        durability: "committed".into(),
        note: match status.as_str() {
            "proposed" => Some("the rule is PROPOSED; it becomes permanent only when the user confirms it (men rule confirm <key>, or in their own prompt: `men confirm <key>`)".into()),
            "conflict" => Some("CONFLICT: expected_version is stale; both sources are kept".into()),
            _ if redacted => Some("the text contained a secret and was redacted".into()),
            _ if scope_narrowed => Some("only the user can set scope=global; recorded for this project".into()),
            _ => None,
        },
        conflict_with,
    })
}

/// What held only until a day that has passed ("this week I work from home") becomes history on its own: still
/// found by a question about that time, no longer shown as true. Every reader already leaves out what is replaced.
pub fn retire_expired(st: &mut Store) -> usize {
    let now = now_ms();
    let due = "expires_ms IS NOT NULL AND expires_ms<=? AND status IN ('active','proposed') AND tombstoned=0";
    if !st.conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM memories WHERE {due})"), [now], |r| r.get::<_, bool>(0)).unwrap_or(false) {
        return 0;
    }
    st.relaxed(|st| Ok(st.conn.execute(&format!("UPDATE memories SET status='superseded', superseded_ms=expires_ms WHERE {due}"), [now])?)).unwrap_or(0)
}

/// Records in force that speak about nearly the same thing as a new one: on a large project nobody
/// remembers that a decision from a year ago has just been changed.
pub fn similar_in_force(st: &Store, id: &Ident, new: &str, text: &str) -> Vec<Value> {
    let args = crate::recall::RecallArgs { query: text, kind: Some("memory"), scope: "project", as_of: None, budget: 4000, cursor: 0, limit: 8, lexical_only: false };
    let Ok(r) = crate::recall::recall(st, id, &args) else { return vec![] };
    let mut out = vec![];
    for h in r["results"].as_array().into_iter().flatten() {
        let i = h["id"].as_str().unwrap_or("");
        if i == new {
            continue;
        }
        let row = st.conn.query_row(
            "SELECT key, version, title FROM memories WHERE id=? AND tombstoned=0 AND status='active' AND kind IN ('decision','constraint','fact','procedure','preference','instruction')",
            [i],
            |r| Ok(json!({"key": r.get::<_, String>(0)?, "version": r.get::<_, i64>(1)?, "title": one_line(&r.get::<_, String>(2)?, 160)})),
        );
        out.extend(row.ok());
    }
    out.truncate(3);
    out
}

/// User-verified confirmation of a proposed rule (CLI or user's own prompt).
pub fn confirm_rule(st: &mut Store, key: &str, via: &str) -> Result<Memory> {
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let m = tx
        .query_row(&format!("SELECT {MEM_COLS} FROM memories WHERE (key=?1 OR id=?1) AND status='proposed' AND tombstoned=0 ORDER BY version DESC LIMIT 1"), [key], mem_from_row)
        .optional()?;
    let Some(m) = m else { bail!("NOT_FOUND: no proposed rule {key}") };
    let ms = now_ms();
    tx.execute("UPDATE memories SET status='superseded', superseded_ms=? WHERE key=? AND status='active'", params![ms, m.key])?;
    tx.execute("UPDATE memories SET status='active', confirmed_at=?, provenance='user_claim' WHERE id=?", params![now_iso(), m.id])?;
    let mut ev = NewEvent::new("rule_confirmed", via, "user", format!("confirm:{}:{}", m.id, ms));
    ev.project_id = m.project_id.clone();
    ev.summary = format!("user confirmed rule {}", m.key);
    append_tx(&tx, &mut ev)?;
    tx.commit()?;
    Ok(get_memory(&st.conn, &m.id)?.unwrap())
}

pub fn active_rules(conn: &Connection, project: &str) -> Result<Vec<Memory>> {
    let q = format!(
        "SELECT {MEM_COLS} FROM memories WHERE kind='instruction' AND status IN ('active','proposed') AND tombstoned=0 AND (project_id=? OR scope='global') ORDER BY status, created_ms DESC"
    );
    let mut s = conn.prepare(&q)?;
    let v = s.query_map([project], mem_from_row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

// ---------------- tasks ----------------

#[derive(Debug, Clone, Serialize)]
pub struct Task {
    pub id: String,
    pub project_id: String,
    pub worktree_id: String,
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub updated_ms: i64,
    pub version: i64,
    pub state: Value,
    pub last_session: Option<String>,
}

pub fn task_from_row(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        project_id: r.get(1)?,
        worktree_id: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        created_at: r.get(5)?,
        updated_ms: r.get(6)?,
        version: r.get(7)?,
        state: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or(json!({})),
        last_session: r.get(9)?,
    })
}
pub const TASK_COLS: &str = "id,project_id,worktree_id,title,status,created_at,updated_ms,version,state,last_session";

pub fn get_task(conn: &Connection, id: &str) -> Result<Option<Task>> {
    Ok(conn.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id=?"), [id], task_from_row).optional()?)
}

pub fn tasks_in_worktree(conn: &Connection, wt: &str, only_open: bool) -> Result<Vec<Task>> {
    let q = format!("SELECT {TASK_COLS} FROM tasks WHERE worktree_id=? {} ORDER BY updated_ms DESC LIMIT 50", if only_open { "AND status='open'" } else { "" });
    let mut s = conn.prepare(&q)?;
    let v = s.query_map([wt], task_from_row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn create_task(tx: &Transaction, id: &Ident, title: &str, session: Option<&str>) -> Result<String> {
    let tid = new_id("T");
    let ms = now_ms();
    tx.execute(
        "INSERT INTO tasks(id,project_id,worktree_id,title,status,created_at,updated_ms,version,state,last_session) VALUES(?,?,?,?,'open',?,?,1,'{}',?)",
        params![tid, id.project_id, id.worktree_id, one_line(&redact(title, "task").0, 120), iso(ms), ms, session],
    )?;
    Ok(tid)
}

pub fn bind_session_task(tx: &Transaction, session: &str, task: &str) -> Result<()> {
    tx.execute("UPDATE sessions SET active_task=? WHERE id=?", params![task, session])?;
    tx.execute("UPDATE tasks SET updated_ms=?, last_session=? WHERE id=?", params![now_ms(), session, task])?;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct CasOut {
    pub ok: bool,
    pub version: i64,
    pub current: Option<Value>,
    pub error: Option<String>,
}

/// Compare-and-set of the task's semantic state. Stale writers get CONFLICT; their proposal is kept.
pub fn set_task_state(st: &mut Store, task: &str, expected: i64, state: Value, session: Option<&str>) -> Result<CasOut> {
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let cur: Option<(i64, String)> = tx.query_row("SELECT version, state FROM tasks WHERE id=?", [task], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((v, cs)) = cur else { bail!("NOT_FOUND: task {task}") };
    if v != expected {
        tx.execute(
            "INSERT OR IGNORE INTO task_versions(task_id,version,state,session_id,created_at,status) VALUES(?,?,?,?,?,'conflict')",
            params![task, expected + 1, state.to_string(), session.unwrap_or("-"), now_iso()],
        )?;
        tx.commit()?;
        return Ok(CasOut { ok: false, version: v, current: serde_json::from_str(&cs).ok(), error: Some(format!("CONFLICT: expected version {expected}, current {v}; your proposal was kept as a conflict")) });
    }
    tx.execute("UPDATE tasks SET version=?, state=?, updated_ms=? WHERE id=?", params![v + 1, state.to_string(), now_ms(), task])?;
    tx.execute(
        "INSERT INTO task_versions(task_id,version,state,session_id,created_at,status) VALUES(?,?,?,?,?,'accepted')",
        params![task, v + 1, state.to_string(), session.unwrap_or("-"), now_iso()],
    )?;
    tx.commit()?;
    Ok(CasOut { ok: true, version: v + 1, current: None, error: None })
}

/// "Continue where we left off" in Serbian or English (functional trigger: binds the session to the
/// previous thread of work and delivers its handoff).
pub fn is_continue_phrase(p: &str) -> bool {
    let l = p.to_lowercase();
    let l = l.trim();
    const PH: &[&str] = &[
        "nastavi", "nastavimo", "nastavljamo", "gde smo stali", "gdje smo stali", "idemo dalje", "continue", "resume", "keep going",
        "pick up where", "where were we", "where did we leave", "carry on",
    ];
    l.len() < 160 && PH.iter().any(|x| l.contains(x))
}

// ---------------- checkpoints ----------------

#[derive(Debug, Clone, Default)]
pub struct CheckpointArgs {
    pub task: Option<String>,
    pub done: Vec<String>,
    pub tried: Vec<String>,
    pub open: Vec<String>,
    pub next_step: Option<String>,
    pub evidence: Vec<String>,
    pub auto: bool,
    pub session: Option<String>,
    pub idem_key: Option<String>,
    /// Human title for the task (model- or user-supplied summary of the thread of work).
    pub title: Option<String>,
}

/// Beliefs the checkpoint records about the world: file hashes, test outcomes, decisions, HEAD.
/// What was known at a checkpoint repeats file names and hashes a lot: it is stored compressed.
pub fn pack(s: &str) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(s.as_bytes(), 6)
}

pub fn unpack(b: &[u8]) -> Option<String> {
    String::from_utf8(miniz_oxide::inflate::decompress_to_vec_with_limit(b, 256 * 1024 * 1024).ok()?).ok()
}

/// Plain JSON in checkpoints of earlier versions.
pub fn read_beliefs(r: &rusqlite::Row, i: usize) -> rusqlite::Result<Value> {
    let s = match r.get_ref(i)? {
        rusqlite::types::ValueRef::Blob(b) => unpack(b),
        rusqlite::types::ValueRef::Text(t) => String::from_utf8(t.to_vec()).ok(),
        _ => None,
    };
    Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({})))
}

pub fn compute_beliefs(conn: &Connection, id: &Ident, task: &str) -> Result<Value> {
    // files touched by this task (tool captures + tool_calls file lists + scan attributions with session)
    let mut files: Vec<Value> = vec![];
    {
        let mut s = conn.prepare(
            "SELECT DISTINCT json_extract(e.payload,'$.path') FROM events e WHERE e.task_id=? AND e.kind='file_observed' AND e.tombstoned=0 LIMIT 200",
        )?;
        let paths: Vec<Option<String>> = s.query_map([task], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
        for p in paths.into_iter().flatten() {
            let cur: Option<(Option<String>, String, i64)> = conn
                .query_row("SELECT object,status,snap_seq FROM current_files WHERE worktree_id=? AND path=?", params![id.worktree_id, p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            match cur {
                Some((o, stt, sq)) => files.push(json!({"path": p, "object": o, "status": stt, "snap_seq": sq})),
                None => files.push(json!({"path": p, "object": null, "status": "deleted"})),
            }
        }
    }
    // Latest outcome per test *signature* (`./build.sh test | tail -40` and `… | tail -5` are the same test).
    let mut tests: Vec<Value> = vec![];
    {
        let mut s = conn.prepare(
            "SELECT tool_use_id, command, outcome, ended_ms, end_seq, git_head, error, (SELECT id FROM events WHERE seq=t.end_seq) FROM tool_calls t
             WHERE task_id=? AND is_test=1 AND outcome NOT IN ('running','denied') AND command IS NOT NULL ORDER BY ended_ms DESC LIMIT 400",
        )?;
        let rows = s.query_map([task], |r| {
            Ok((r.get::<_, String>(1)?, json!({"tool_use_id": r.get::<_, String>(0)?, "command": r.get::<_, Option<String>>(1)?, "outcome": r.get::<_, String>(2)?,
                "at": iso(r.get::<_, Option<i64>>(3)?.unwrap_or(0)), "event_seq": r.get::<_, Option<i64>>(4)?, "event_id": r.get::<_, Option<String>>(7)?, "git_head": r.get::<_, Option<String>>(5)?,
                "error": r.get::<_, Option<String>>(6)?.map(|e| crate::util::salient_error(&e))})))
        })?;
        let mut seen = std::collections::HashSet::new();
        for r in rows {
            let (cmd, mut v) = r?;
            let sig = crate::cmdclass::analyze(&cmd, &[]).signature;
            if seen.insert(sig.clone()) {
                v["signature"] = json!(sig);
                tests.push(v);
            }
            if tests.len() >= 8 {
                break;
            }
        }
    }
    let mut decisions: Vec<Value> = vec![];
    {
        let mut s = conn.prepare(
            "SELECT key, version, id FROM memories WHERE status='active' AND tombstoned=0 AND kind IN ('decision','constraint','failure_cause','instruction') AND (task_id=? OR (project_id=? AND scope IN ('project','global'))) ORDER BY created_ms DESC LIMIT 30",
        )?;
        let rows = s.query_map(params![task, id.project_id], |r| Ok(json!({"key": r.get::<_, String>(0)?, "version": r.get::<_, i64>(1)?, "id": r.get::<_, String>(2)?})))?;
        for r in rows {
            decisions.push(r?);
        }
    }
    // Failed build/run commands near the END of the work that were not later run successfully.
    // Exploratory commands (grep/ls/find … exit 1) are never problems; failures followed by a lot of
    // further work were handled in-session.
    let mut failed_cmds: Vec<Value> = vec![];
    {
        let mut s = conn.prepare(
            "SELECT command, outcome, ended_ms, git_head, error, (SELECT id FROM events WHERE seq=t.end_seq) FROM tool_calls t
             WHERE task_id=? AND command IS NOT NULL AND outcome IN ('ok','fail') ORDER BY ended_ms DESC LIMIT 25",
        )?;
        let rows: Vec<(String, String, Option<i64>, Option<String>, Option<String>, Option<String>)> =
            s.query_map([task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<Vec<_>, _>>()?;
        let mut ok_sigs = std::collections::HashSet::new();
        for (cmd, outcome, ended, head, err, eid) in rows {
            let info = crate::cmdclass::analyze(&cmd, &[]);
            if outcome == "ok" {
                ok_sigs.insert(info.signature);
                continue;
            }
            if info.class != crate::cmdclass::Class::Work || ok_sigs.contains(&info.signature) || failed_cmds.len() >= 2 {
                continue;
            }
            failed_cmds.push(json!({"command": cmd, "at": iso(ended.unwrap_or(0)), "git_head": head,
                "error": err.map(|e| crate::util::salient_error(&e)), "event_id": eid, "signature": info.signature}));
        }
    }
    Ok(json!({"head": id.loc.head, "branch": id.loc.branch, "worktree": id.worktree_id, "files": files, "tests": tests, "failed_commands": failed_cmds, "decisions": decisions}))
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckpointOut {
    pub id: String,
    pub task_id: String,
    pub snap_seq: Option<i64>,
    pub git_head: Option<String>,
    pub durability: String,
    pub duplicate: bool,
}

pub fn checkpoint(st: &mut Store, id: &Ident, a: CheckpointArgs) -> Result<CheckpointOut> {
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(ik) = &a.idem_key {
        if let Some((cid, t, s, h)) = tx
            .query_row("SELECT id, task_id, snap_seq, git_head FROM checkpoints WHERE idem_key=?", [format!("cp:{ik}")], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?
        {
            return Ok(CheckpointOut { id: cid, task_id: t, snap_seq: s, git_head: h, durability: "committed".into(), duplicate: true });
        }
    }
    let task = match &a.task {
        Some(t) => {
            let ok: Option<String> = tx.query_row("SELECT id FROM tasks WHERE id=? AND project_id=?", params![t, id.project_id], |r| r.get(0)).optional()?;
            ok.ok_or_else(|| anyhow::anyhow!("NOT_FOUND: task {t} in this project"))?
        }
        None => {
            let from_session: Option<String> =
                a.session.as_ref().and_then(|s| tx.query_row("SELECT active_task FROM sessions WHERE id=?", [s], |r| r.get(0)).optional().ok().flatten().flatten());
            match from_session {
                Some(t) => t,
                None => match tasks_in_worktree(&tx, &id.worktree_id, true)?.first() {
                    Some(t) => t.id.clone(),
                    None => create_task(&tx, id, UNTITLED_TASK, a.session.as_deref())?,
                },
            }
        }
    };
    let beliefs = compute_beliefs(&tx, id, &task)?;
    let snap_seq: Option<i64> = tx.query_row("SELECT MAX(seq) FROM snapshots WHERE worktree_id=?", [&id.worktree_id], |r| r.get(0)).optional()?.flatten();
    let last_prompt: Option<String> = tx
        .query_row("SELECT summary FROM events WHERE task_id=? AND kind='user_prompt' AND tombstoned=0 ORDER BY seq DESC LIMIT 1", [&task], |r| r.get(0))
        .optional()?;
    let cid = new_id("C");
    let ms = now_ms();
    let red = |v: &Vec<String>| -> Vec<String> { v.iter().map(|x| redact(x, "cp").0).collect() };
    let mut ev = NewEvent::new("checkpoint", if a.auto { "hook:auto" } else { "mcp:men_checkpoint" }, if a.auto { "system" } else { "model" }, format!("checkpoint:{cid}"));
    ev.project_id = Some(id.project_id.clone());
    ev.worktree_id = Some(id.worktree_id.clone());
    ev.session_id = a.session.clone();
    ev.task_id = Some(task.clone());
    ev.git_head = id.loc.head.clone();
    ev.snap_seq = snap_seq;
    ev.summary = format!(
        "checkpoint {}: done: {} | open: {} | next: {}",
        cid,
        a.done.join("; "),
        a.open.join("; "),
        a.next_step.clone().unwrap_or_default()
    );
    let ap = append_tx(&tx, &mut ev)?;
    tx.execute(
        "INSERT INTO checkpoints(id,task_id,session_id,worktree_id,snap_seq,git_head,git_branch,created_at,created_ms,auto,done,tried,open,next_step,evidence,beliefs,last_prompt,idem_key,event_seq)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            cid,
            task,
            a.session,
            id.worktree_id,
            snap_seq,
            id.loc.head,
            id.loc.branch,
            iso(ms),
            ms,
            a.auto as i64,
            serde_json::to_string(&red(&a.done))?,
            serde_json::to_string(&red(&a.tried))?,
            serde_json::to_string(&red(&a.open))?,
            a.next_step.as_ref().map(|x| redact(x, "next").0),
            serde_json::to_string(&a.evidence)?,
            pack(&beliefs.to_string()),
            last_prompt,
            a.idem_key.as_ref().map(|k| format!("cp:{k}")),
            ap.seq
        ],
    )?;
    tx.execute("UPDATE tasks SET updated_ms=? WHERE id=?", params![ms, task])?;
    if let Some(t) = a.title.as_ref().map(|t| one_line(&redact(t, "title").0, 120)).filter(|t| !t.is_empty()) {
        tx.execute("UPDATE tasks SET title=? WHERE id=?", params![t, task])?;
    }
    tx.commit()?;
    Ok(CheckpointOut { id: cid, task_id: task, snap_seq, git_head: id.loc.head.clone(), durability: "committed".into(), duplicate: false })
}

pub fn last_checkpoint(conn: &Connection, task: &str) -> Result<Option<Value>> {
    let r = conn
        .query_row(
            "SELECT id, created_at, created_ms, auto, done, tried, open, next_step, evidence, beliefs, snap_seq, git_head, git_branch, session_id, last_prompt, worktree_id
             FROM checkpoints WHERE task_id=? ORDER BY created_ms DESC, rowid DESC LIMIT 1",
            [task],
            |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "created_at": r.get::<_, String>(1)?, "created_ms": r.get::<_, i64>(2)?, "auto": r.get::<_, i64>(3)? == 1,
                    "done": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(json!([])),
                    "tried": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(json!([])),
                    "open": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or(json!([])),
                    "next_step": r.get::<_, Option<String>>(7)?,
                    "evidence": serde_json::from_str::<Value>(&r.get::<_, String>(8)?).unwrap_or(json!([])),
                    "beliefs": read_beliefs(r, 9)?,
                    "snap_seq": r.get::<_, Option<i64>>(10)?, "git_head": r.get::<_, Option<String>>(11)?, "git_branch": r.get::<_, Option<String>>(12)?,
                    "session_id": r.get::<_, Option<String>>(13)?, "last_prompt": r.get::<_, Option<String>>(14)?, "worktree_id": r.get::<_, String>(15)?
                }))
            },
        )
        .optional()?;
    Ok(r)
}

pub const CMDCLASS_VERSION: &str = "9";

/// One-time (per classifier version) re-classification of recorded commands: test detection and
/// unreliable-exit outcomes for calls journaled by an older `men`. Idempotent.
pub fn reclassify(st: &mut Store) -> Result<usize> {
    if st.meta_get("cmdclass_ver")?.as_deref() == Some(CMDCLASS_VERSION) {
        return Ok(0);
    }
    // read inside the write transaction: a PostToolUse finishing a call between a read and the
    // update must not have its outcome written back to the stale value
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let rows: Vec<(String, String, String, Option<i64>)> = {
        let mut s = tx.prepare("SELECT tool_use_id, command, outcome, end_seq FROM tool_calls WHERE command IS NOT NULL AND outcome NOT IN ('running','denied')")?;
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?
    };
    let mut n = 0;
    for (id, cmd, outcome, end_seq) in rows {
        let info = crate::cmdclass::analyze(&cmd, &[]);
        let is_test = info.class == crate::cmdclass::Class::Test;
        let mut new_outcome = outcome.clone();
        if is_test && info.piped && (outcome == "ok" || outcome == "unverified") {
            let out: String = end_seq
                .and_then(|sq| tx.query_row("SELECT COALESCE(json_extract(payload,'$.stdout_tail'),'') FROM events WHERE seq=?", [sq], |r| r.get(0)).optional().ok().flatten())
                .unwrap_or_default();
            new_outcome = match crate::cmdclass::verdict_of(&cmd, &out) {
                crate::cmdclass::Verdict::Fail => "fail".into(),
                crate::cmdclass::Verdict::Pass => "ok".into(),
                crate::cmdclass::Verdict::Unknown => "unverified".into(),
            };
        }
        n += tx.execute("UPDATE tool_calls SET is_test=?, outcome=? WHERE tool_use_id=? AND (is_test<>?1 OR outcome<>?2)", params![is_test as i64, new_outcome, id])?;
    }
    // tasks named after a trivial first prompt get their first substantive request as title
    let weak: Vec<(String, String)> = {
        let mut s = tx.prepare("SELECT id, title FROM tasks")?;
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?
    };
    for (tid, title) in weak {
        if !crate::cmdclass::is_trivial_prompt(&title) {
            continue;
        }
        let prompts: Vec<String> = {
            let mut s = tx.prepare("SELECT summary FROM events WHERE task_id=? AND kind='user_prompt' AND tombstoned=0 ORDER BY seq LIMIT 200")?;
            s.query_map([&tid], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?
        };
        if let Some(p) = prompts.iter().find(|p| !crate::cmdclass::is_trivial_prompt(p) && !is_continue_phrase(p) && !crate::util::is_synthetic_prompt(p)) {
            tx.execute("UPDATE tasks SET title=? WHERE id=?", params![one_line(p, 120), tid])?;
        }
    }
    tx.execute("INSERT INTO meta(k,v) VALUES('cmdclass_ver',?) ON CONFLICT(k) DO UPDATE SET v=excluded.v", [CMDCLASS_VERSION])?;
    tx.commit()?;
    Ok(n)
}

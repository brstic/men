//! Consolidation ("sleep"): after a session (Stop / SessionEnd / PreCompact, or later from the
//! resident process) the new part of the conversation is distilled into durable knowledge — facts,
//! decisions with reasons, failure causes, procedures, the user's personal preferences, and the
//! people / servers / devices involved — even when the model never called `men_remember`.
//!
//! The journal stays the source of truth: every extracted memory cites the event IDs it came from
//! (provenance `model_inference`, origin `auto:llm`) and is reviewable in the UI. Text is redacted
//! before it leaves the store; a daily call limit applies (meta `llm_daily_limit`, default 40);
//! `men config set llm_consolidation off` (or the UI) disables it. The nested `claude -p` runs
//! without tools, MCP servers or settings hooks, so it can never record itself.
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::knowledge::{self, RememberArgs};
use crate::store::Store;
use crate::util::{now_ms, one_line};

pub const DEFAULT_DAILY_LIMIT: i64 = 40;
/// below this much new conversation (chars) a non-final run waits for more
const MIN_NEW_CHARS: usize = 1200;
/// at most this much conversation per call (newest kept)
const MAX_INPUT_CHARS: usize = 60_000;
/// a session is consolidated at most this often unless the run is final (session end, compaction)
const DEBOUNCE_MS: i64 = 15 * 60_000;

pub fn enabled(st: &Store) -> bool {
    std::env::var("MEN_LLM").map(|v| v != "0").unwrap_or(true) && st.meta_get("llm_consolidation").ok().flatten().as_deref() != Some("off")
}

pub fn daily_limit(st: &Store) -> i64 {
    st.meta_get("llm_daily_limit").ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_DAILY_LIMIT)
}

/// The user's local date: the daily limit follows their day, not UTC's.
fn today() -> String {
    crate::util::local_minute(now_ms())[..10].to_string()
}

pub fn calls_today(st: &Store) -> i64 {
    st.conn.query_row("SELECT calls FROM llm_usage WHERE day=?", [today()], |r| r.get(0)).unwrap_or(0)
}

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["memories","entities"],"properties":{
"memories":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["kind","scope","title"],"properties":{
 "kind":{"type":"string","enum":["fact","decision","constraint","failure_cause","procedure","preference","attempt","instruction"]},
 "scope":{"type":"string","enum":["project","personal"]},
 "title":{"type":"string"},"body":{"type":"string"},"rationale":{"type":"string"},
 "alternatives":{"type":"array","items":{"type":"string"}},
 "evidence":{"type":"array","items":{"type":"string"}},
 "updates":{"type":"string"},
 "valid_from":{"type":"string"},
 "entities":{"type":"array","items":{"type":"string"}}}}},
"entities":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["type","name"],"properties":{
 "type":{"type":"string","enum":["person","organization","server","device","account","site","product","place","service"]},
 "name":{"type":"string"},"aliases":{"type":"array","items":{"type":"string"}},"summary":{"type":"string"},
 "attrs":{"type":"object","additionalProperties":{"type":"string"}},
 "evidence":{"type":"array","items":{"type":"string"}}}}}}}"#;

const INSTRUCTIONS: &str = r#"You are MEN's long-term memory consolidator for one user (a developer) and Claude Code.
You receive the NEW part of a conversation from one session (with event IDs in [E-…]) and a list of what is already remembered.
Extract ONLY what is worth knowing a week or a month from now and is not obvious from the code:
- fact: lasting facts about the project and environment (servers, paths, versions, accounts, prices, deadlines, who is who);
- decision: decisions + rationale (why) + alternatives (rejected);
- constraint: constraints ("must not", "only if");
- failure_cause: an established cause of an error and its fix;
- procedure: how something is done (commands, order of steps) — concretely;
- preference: how the user likes work done (tone, language, format, tools, level of autonomy);
- attempt: what was tried and did not work;
- instruction: ONLY when the user explicitly sets a standing rule ("always…", "never…", "from now on…") — it will only be a proposal.
scope "personal" = about the user themselves and valid in every project (personal preferences, their devices, accounts, people they work with, life facts they stated themselves); otherwise "project".
Rules:
- Do not invent anything; every item must have evidence with exact E-IDs from the input.
- A short agreement ("yes", "da", "1. yes 2. no", "go ahead") is the user's decision about what CLAUDE proposed or asked just before it: record WHAT was agreed or refused, in full words, with both events as evidence. What Claude only proposed and the user did not answer is not a decision.
- Do not record Claude's claims of success as fact unless the user or a tool's output confirmed them.
- Do not repeat what is already remembered; if something CHANGED or a new decision goes against an old record, put the existing record's key in "updates" (e.g. D-01AB…) and give the new version.
- Write title and body in the language the conversation uses (e.g. Serbian Latin script if the conversation is in Serbian, English if it is in English).
- Title: one precise sentence (up to ~140 characters). Body: details, names, numbers, paths.
- valid_from: the date the fact started to hold, if stated (YYYY-MM-DD).
- entities: people, companies, servers/hosts, devices (laptops, boards, ECUs), accounts/services, sites, products — with a short summary and attrs (e.g. email, ip, role, company).
- No secrets (passwords, tokens, keys) — not even partially.
- If there is nothing worth keeping, return empty arrays. Better 3 excellent items than 15 weak ones. At most 20 memories."#;

struct Batch {
    text: String,
    ids: Vec<String>,
    last_seq: i64,
    user_chars: usize,
    new_chars: usize,
    project_id: Option<String>,
    worktree: Option<String>,
    /// there is more of the conversation after this part
    more: bool,
}

/// Fewer characters from the user than this are not worth a call, unless they answer a question.
const MIN_USER_CHARS: usize = 20;

/// Does this message end by asking the user something?
fn asks(t: &str) -> bool {
    let n = t.chars().count();
    t.chars().skip(n.saturating_sub(900)).any(|c| c == '?')
}

fn head_and_end(t: &str, cap: usize) -> String {
    let n = t.chars().count();
    if n <= cap {
        return t.to_string();
    }
    format!("{} […] {}", t.chars().take(900).collect::<String>(), t.chars().skip(n - (cap - 900)).collect::<String>())
}

fn gather(st: &Store, sid: &str, after: i64) -> Result<Batch> {
    let mut s = st.conn.prepare(
        "SELECT seq, id, kind, summary, project_id, worktree_id, observed_ms FROM events WHERE session_id=? AND seq>? AND tombstoned=0
         AND kind IN ('user_prompt','assistant_message','remember','checkpoint','tool_fail','rule_confirmed') AND source<>'import:answers' ORDER BY seq",
    )?;
    let rows: Vec<(i64, String, String, String, Option<String>, Option<String>, i64)> =
        s.query_map(params![sid, after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.flatten().collect();
    let mut parts: Vec<String> = vec![];
    let mut ids = vec![];
    let (mut last, mut user_chars) = (after, 0usize);
    // the end of what was read before: a "yes" at the start of this part answers the question that ended it
    let mut before: Vec<(String, String, String)> = {
        let mut q = st.conn.prepare(
            "SELECT id, kind, summary FROM events WHERE session_id=? AND seq<=? AND tombstoned=0 AND kind IN ('user_prompt','assistant_message') AND source<>'import:answers' ORDER BY seq DESC LIMIT 2",
        )?;
        let v = q.query_map(params![sid, after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
        v
    };
    before.reverse();
    let mut asked = before.last().is_some_and(|(_, k, t)| k == "assistant_message" && asks(t));
    if !asked {
        before.clear();
    }
    let (mut proj, mut wt) = (None, None);
    let mut size = 0usize;
    let mut more = false;
    for (seq, id, kind, summary, p, w, ms) in rows {
        if proj.is_none() {
            proj = p.clone();
            wt = w.clone();
        }
        let who = match kind.as_str() {
            "user_prompt" if crate::util::is_synthetic_prompt(&summary) => {
                last = seq;
                continue;
            }
            "user_prompt" => "USER",
            "assistant_message" => "CLAUDE",
            "remember" => "ALREADY REMEMBERED",
            "checkpoint" => "CHECKPOINT",
            "tool_fail" => "TOOL ERROR",
            _ => "RULE CONFIRMED",
        };
        let cap = match kind.as_str() {
            "assistant_message" => 3500,
            "tool_fail" => 400,
            _ => 3000,
        };
        // (what is proposed to the user usually stands at the end of a long answer)
        let len = summary.chars().count();
        let body: String = if who == "CLAUDE" && len > cap { head_and_end(&summary, cap) } else { summary.chars().take(cap).collect() };
        let part = format!("[{id}] {} {who}: {body}", crate::util::iso(ms).get(..16).unwrap_or("").replace('T', " "));
        // a long conversation is read in parts, oldest first: nothing said in it is left out
        if size + part.len() > MAX_INPUT_CHARS && !parts.is_empty() {
            more = true;
            break;
        }
        last = seq;
        size += part.len() + 2;
        if who == "USER" {
            // an answer to a question counts however short it is
            user_chars += if asked { summary.len().max(MIN_USER_CHARS) } else { summary.len() };
        }
        if matches!(who, "USER" | "CLAUDE") {
            asked = who == "CLAUDE" && asks(&summary);
        }
        parts.push(part);
        ids.push(id);
    }
    if !ids.is_empty() && !before.is_empty() {
        let said: Vec<String> = before.iter().map(|(id, k, t)| format!("[{id}] {}: {}", if k == "user_prompt" { "USER" } else { "CLAUDE" }, head_and_end(t, 3500))).collect();
        parts.insert(0, format!("(said just before, read already: only to understand what follows, nothing is to be extracted from it alone)\n{}\n(the new part:)", said.join("\n\n")));
        ids.extend(before.into_iter().map(|b| b.0));
    }
    let (text, _) = crate::policy::redact(&parts.join("\n\n"), "consolidate");
    Ok(Batch { text, ids, last_seq: last, user_chars, new_chars: size, project_id: proj, worktree: wt, more })
}

fn known_context(st: &Store, b: &Batch) -> Result<String> {
    let project = b.project_id.as_deref();
    let mut lines = vec![];
    let mut seen: std::collections::HashSet<String> = Default::default();
    let line = |k: &str, kind: &str, scope: &str, title: &str| format!("{k} [{kind}|{scope}] {}", one_line(title, 150));
    // The newest records are not enough once there are hundreds: a decision can change one from a year ago,
    // and what is not named here is stored beside the old one instead of replacing it.
    if let Some(id) = b.worktree.as_deref().and_then(|w| crate::ident::ident_for_worktree(st, w)) {
        let parts: Vec<&str> = b.text.split("\n\n[E-").collect();
        let step = parts.len().div_ceil(40).max(1);
        for p in parts.iter().step_by(step) {
            let said = p.split_once(": ").map(|x| x.1).unwrap_or(p);
            let args = crate::recall::RecallArgs { query: &crate::util::trunc(said, 500), kind: Some("memory"), scope: "project", as_of: None, budget: 4000, cursor: 0, limit: 5, lexical_only: false };
            let Ok(r) = crate::recall::recall(st, &id, &args) else { continue };
            for h in r["results"].as_array().into_iter().flatten() {
                let row = st.conn.query_row(
                    "SELECT key, kind, scope, title FROM memories WHERE id=? AND tombstoned=0 AND status IN ('active','proposed') AND kind<>'recipe'",
                    [h["id"].as_str().unwrap_or("")],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
                );
                if let Ok(x) = row {
                    if seen.len() < 80 && seen.insert(x.0.clone()) {
                        lines.push(line(&x.0, &x.1, &x.2, &x.3));
                    }
                }
            }
        }
    }
    let mut s = st.conn.prepare(
        "SELECT key, kind, scope, title FROM memories WHERE tombstoned=0 AND status IN ('active','proposed') AND (project_id IS ?1 OR scope IN ('personal','global'))
         ORDER BY created_ms DESC LIMIT 80",
    )?;
    for r in s.query_map([project], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?.flatten() {
        if seen.insert(r.0.clone()) {
            lines.push(line(&r.0, &r.1, &r.2, &r.3));
        }
    }
    let mut es = st.conn.prepare("SELECT type, name FROM entities WHERE tombstoned=0 AND origin<>'auto' ORDER BY mentions DESC LIMIT 60")?;
    let ents: Vec<String> = es.query_map([], |r| Ok(format!("{} ({})", r.get::<_, String>(1)?, r.get::<_, String>(0)?)))?.flatten().collect();
    Ok(format!("ALREADY REMEMBERED (key [kind|scope] title):\n{}\n\nKNOWN ENTITIES: {}", lines.join("\n"), ents.join(", ")))
}

/// Model for extraction (System → Memory; `men settings set llm_model`): haiku by default.
pub fn model(st: &Store) -> String {
    st.meta_get("llm_model").ok().flatten().filter(|m| !m.is_empty()).unwrap_or_else(|| "haiku".into())
}

/// Effort for extraction; "default" (or unset) passes no --effort.
pub fn effort(st: &Store) -> Option<String> {
    st.meta_get("llm_effort").ok().flatten().filter(|e| !e.is_empty() && e != "default" && e != "none")
}

pub const MODELS: &[&str] = &["haiku", "sonnet", "opus"];
pub const EFFORTS: &[&str] = &["default", "low", "medium", "high", "xhigh", "max"];

/// `claude -p` with no tools, no MCP, no settings, structured output only (used by consolidation and review).
pub fn call_llm_with(prompt: &str, model: &str, effort: Option<&str>, schema: &str) -> Result<Value> {
    let bin = std::env::var("MEN_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
    let mut c = Command::new(&bin);
    c.args([
        "-p", "--model", model, "--output-format", "json", "--tools", "", "--strict-mcp-config", "--mcp-config", r#"{"mcpServers":{}}"#,
        "--no-session-persistence", "--setting-sources", "", "--json-schema", schema,
    ]);
    if let Some(e) = effort {
        c.args(["--effort", e]);
    }
    c
    .env("MEN_IN_HOOK", "1")
    .env("MEN_CONSOLIDATING", "1")
    .env_remove("CLAUDECODE")
    .current_dir(std::env::temp_dir())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut ch = c.spawn().with_context(|| format!("starting `{bin}`"))?;
    ch.stdin.take().unwrap().write_all(prompt.as_bytes())?;
    let mut out = ch.stdout.take().unwrap();
    let t0 = Instant::now();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    loop {
        if ch.try_wait()?.is_some() {
            break;
        }
        if t0.elapsed() > Duration::from_secs(240) {
            let _ = ch.kill();
            bail!("claude -p: timed out");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let s = reader.join().unwrap_or_default();
    let v: Value = serde_json::from_str(&s).with_context(|| format!("claude -p output is not JSON: {}", one_line(&s, 200)))?;
    if v["is_error"] == true {
        bail!("claude -p: {}", one_line(&v["result"].to_string(), 300));
    }
    if v["structured_output"].is_object() {
        return Ok(v["structured_output"].clone());
    }
    let r = v["result"].as_str().unwrap_or("");
    let a = r.find('{').unwrap_or(0);
    let b = r.rfind('}').map(|x| x + 1).unwrap_or(r.len());
    serde_json::from_str(&r[a..b]).context("the result is not JSON")
}

pub fn record_usage(st: &Store, chars_in: usize, chars_out: usize, failed: bool) {
    let _ = st.conn.execute(
        "INSERT INTO llm_usage(day,calls,chars_in,chars_out,failures) VALUES(?1,1,?2,?3,?4)
         ON CONFLICT(day) DO UPDATE SET calls=calls+1, chars_in=chars_in+?2, chars_out=chars_out+?3, failures=failures+?4",
        params![today(), chars_in as i64, chars_out as i64, failed as i64],
    );
}

fn set_state(st: &Store, sid: &str, project: Option<&str>, last_seq: Option<i64>, state: &str, note: &str, extracted: usize, ran: bool) {
    let _ = st.conn.execute(
        "INSERT INTO consolidation(session_id, project_id, last_seq, runs, extracted, state, note, updated_ms) VALUES(?1,?2,COALESCE(?3,0),?4,?5,?6,?7,?8)
         ON CONFLICT(session_id) DO UPDATE SET last_seq=COALESCE(?3,last_seq), runs=runs+?4, extracted=extracted+?5, state=?6, note=?7, updated_ms=?8",
        params![sid, project, last_seq, ran as i64, extracted as i64, state, note, now_ms()],
    );
}

/// Parts of one conversation read in one go; the rest is taken by the next run (`pending_sessions`).
const MAX_PARTS: usize = 6;

/// Consolidate one session. `final_run`: the session ended or is being compacted (no debounce).
pub fn run_session(st: &mut Store, sid: &str, final_run: bool, force: bool) -> Result<Value> {
    let mut all = run_part(st, sid, final_run, force)?;
    let mut parts = 1;
    while all["more"] == true && parts < MAX_PARTS {
        let r = match run_part(st, sid, true, force) {
            Ok(r) if r.get("skipped").is_none() || r["more"] == true => r,
            _ => break, // the daily limit or an error: what is done stays done, the rest waits
        };
        for k in ["memories", "added", "updated", "duplicates", "entities"] {
            all[k] = json!(all[k].as_u64().unwrap_or(0) + r[k].as_u64().unwrap_or(0));
        }
        for k in ["ids", "rejected"] {
            let mut v = all[k].as_array().cloned().unwrap_or_default();
            v.extend(r[k].as_array().cloned().unwrap_or_default());
            all[k] = json!(v);
        }
        all["more"] = r["more"].clone();
        parts += 1;
    }
    Ok(all)
}

fn run_part(st: &mut Store, sid: &str, final_run: bool, force: bool) -> Result<Value> {
    if !enabled(st) && !force {
        return Ok(json!({"skipped": "disabled"}));
    }
    let lock = crate::store::FileLock::try_lock(&st.locks_dir().join(format!("consolidate-{}.lock", crate::util::sha256_hex(sid.as_bytes()).get(..16).unwrap_or("x"))), true)?;
    let Some(_lock) = lock else { return Ok(json!({"skipped": "already running"})) };
    let prev: Option<(i64, i64)> = st.conn.query_row("SELECT last_seq, updated_ms FROM consolidation WHERE session_id=?", [sid], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let (after, last_run) = prev.unwrap_or((0, 0));
    if !final_run && !force && now_ms() - last_run < DEBOUNCE_MS && last_run > 0 {
        return Ok(json!({"skipped": "consolidated recently"}));
    }
    let b = gather(st, sid, after)?;
    if b.ids.is_empty() {
        return Ok(json!({"skipped": "no new content"}));
    }
    if b.user_chars < MIN_USER_CHARS && b.more {
        // a stretch without the user (long autonomous work): go on with what follows
        set_state(st, sid, b.project_id.as_deref(), Some(b.last_seq), "idle", "", 0, false);
        return Ok(json!({"skipped": "nothing from the user in this part", "more": true}));
    }
    if b.user_chars < MIN_USER_CHARS || (!final_run && !force && b.new_chars < MIN_NEW_CHARS) {
        if final_run && b.user_chars < MIN_USER_CHARS {
            set_state(st, sid, b.project_id.as_deref(), Some(b.last_seq), "idle", "too little content", 0, false);
        }
        return Ok(json!({"skipped": "too little new content", "chars": b.text.len()}));
    }
    if calls_today(st) >= daily_limit(st) && !force {
        set_state(st, sid, b.project_id.as_deref(), None, "deferred", "daily limit", 0, false);
        return Ok(json!({"skipped": "daily LLM call limit reached"}));
    }
    let pname: String = b.project_id.as_deref().and_then(|p| st.conn.query_row("SELECT name FROM projects WHERE id=?", [p], |r| r.get(0)).ok()).unwrap_or_else(|| "?".into());
    let prompt = format!("{INSTRUCTIONS}\n\nPROJECT: {pname}\nTODAY: {}\n\n{}\n\nNEW PART OF THE CONVERSATION:\n{}\n", today(), known_context(st, &b)?, b.text);
    set_state(st, sid, b.project_id.as_deref(), None, "running", "", 0, false);
    // MEN_LLM_REPLAY=<file written by MEN_DEBUG_LLM>: apply a recorded answer again (debugging, tests)
    let replay = std::env::var("MEN_LLM_REPLAY").ok().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|v| v["output"].clone());
    let out = match replay.map(Ok).unwrap_or_else(|| call_llm_with(&prompt, &model(st), effort(st).as_deref(), SCHEMA)) {
        Ok(v) => {
            record_usage(st, prompt.len(), v.to_string().len(), false);
            v
        }
        Err(e) => {
            record_usage(st, prompt.len(), 0, true);
            set_state(st, sid, b.project_id.as_deref(), None, "error", &format!("{e:#}"), 0, true);
            crate::store::set_health(&st.conn, "consolidation", &format!("error: {}", one_line(&format!("{e:#}"), 200)));
            return Err(e);
        }
    };
    if std::env::var_os("MEN_DEBUG_LLM").is_some() {
        let _ = std::fs::write(st.home.join("tmp").join(format!("consolidate-{}.json", now_ms())), json!({"prompt": prompt, "output": out}).to_string());
    }
    let mut applied = apply(st, sid, &b, &out)?;
    applied["more"] = json!(b.more);
    set_state(st, sid, b.project_id.as_deref(), Some(b.last_seq), "done", "", applied["memories"].as_u64().unwrap_or(0) as usize, true);
    crate::store::set_health(&st.conn, "consolidation", "ok");
    Ok(applied)
}

/// Apply extracted knowledge: dedup against what is known, versions for updates, entity links.
pub fn apply(st: &mut Store, sid: &str, b: &Batch, out: &Value) -> Result<Value> {
    let Some(proj) = b.project_id.clone() else { bail!("session without a project") };
    let wt = b.worktree.clone().unwrap_or_default();
    let id = crate::ident::ident_for_worktree(st, &wt).context("the session's worktree")?;
    let valid_ids: std::collections::HashSet<&str> = b.ids.iter().map(|s| s.as_str()).collect();
    let (mut added, mut dup, mut updated, mut ents) = (0, 0, 0, 0);
    let mut rejected: Vec<String> = vec![];
    let mut new_ids: Vec<String> = vec![];
    for m in out["memories"].as_array().cloned().unwrap_or_default().into_iter().take(25) {
        let kind = m["kind"].as_str().unwrap_or("fact").to_string();
        let title = m["title"].as_str().unwrap_or("").trim().to_string();
        if title.len() < 8 || !knowledge::writable_kinds().contains(&kind.as_str()) {
            continue;
        }
        let scope = if m["scope"] == "personal" { "personal" } else { "project" };
        // models sometimes cite the whole line ("[E-01…] USER: …") instead of the bare ID: take the IDs out of it
        let mut evidence: Vec<String> = vec![];
        for x in m["evidence"].as_array().cloned().unwrap_or_default() {
            for tok in x.as_str().unwrap_or("").split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
                if valid_ids.contains(tok) && !evidence.iter().any(|e| e == tok) {
                    evidence.push(tok.to_string());
                }
            }
        }
        if evidence.is_empty() {
            rejected.push(format!("no valid citation: {}", one_line(&title, 80)));
            continue; // nothing without a citation
        }
        let body = m["body"].as_str().unwrap_or("").to_string();
        // update of a known key (same project or personal)
        let upd: Option<(String, i64)> = m["updates"].as_str().filter(|k| !k.is_empty()).and_then(|k| {
            st.conn
                .query_row(
                    "SELECT key, version FROM memories WHERE key=?1 AND tombstoned=0 AND status IN ('active','proposed') AND (project_id IS ?2 OR project_id IS NULL) ORDER BY version DESC LIMIT 1",
                    params![k, proj],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()
        });
        if upd.is_none() && is_duplicate(st, &proj, &title, &body)? {
            dup += 1;
            continue;
        }
        let valid_from_ms = m["valid_from"].as_str().and_then(crate::util::parse_iso);
        let r = knowledge::remember(
            st,
            &id,
            RememberArgs {
                kind: kind.clone(),
                title,
                body,
                rationale: m["rationale"].as_str().filter(|s| !s.is_empty()).map(String::from),
                alternatives: m["alternatives"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                scope: scope.into(),
                key: upd.as_ref().map(|u| u.0.clone()),
                expected_version: upd.as_ref().map(|u| u.1),
                sources: evidence.clone(),
                caller: "model".into(),
                session_id: Some(sid.to_string()),
                origin: Some("auto:llm".into()),
                valid_from_ms,
                idem_key: Some(format!("cons:{sid}:{}", crate::util::sha256_hex(m["title"].as_str().unwrap_or("").as_bytes()).get(..16).unwrap_or(""))),
                ..Default::default()
            },
        );
        match r {
            Ok(r) => {
                if upd.is_some() {
                    updated += 1;
                } else {
                    added += 1;
                }
                new_ids.push(r.id.clone());
                for n in m["entities"].as_array().cloned().unwrap_or_default() {
                    if let Some(n) = n.as_str() {
                        if let Ok(Some(eid)) = st.conn.query_row("SELECT id FROM entities WHERE norm=? LIMIT 1", [crate::entities::norm(n)], |r| r.get::<_, String>(0)).optional() {
                            let _ = crate::entities::mention(st, &eid, &r.id, "memory", Some(&proj), now_ms());
                        }
                    }
                }
            }
            Err(e) => rejected.push(one_line(&format!("{e:#}"), 160)),
        }
    }
    for e in out["entities"].as_array().cloned().unwrap_or_default().into_iter().take(30) {
        let (Some(typ), Some(name)) = (e["type"].as_str(), e["name"].as_str()) else { continue };
        if name.trim().chars().count() < 2 {
            continue;
        }
        let aliases: Vec<String> = e["aliases"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let (summary, _) = crate::policy::redact(e["summary"].as_str().unwrap_or(""), "entity");
        let mut attrs = e["attrs"].clone();
        if !attrs.is_object() {
            attrs = json!({});
        }
        let eid = crate::entities::upsert(st, typ, name, &attrs, Some(&summary), &aliases, "llm", now_ms())?;
        for ev in e["evidence"].as_array().cloned().unwrap_or_default() {
            if let Some(ev) = ev.as_str().filter(|x| valid_ids.contains(x)) {
                crate::entities::mention(st, &eid, ev, "event", Some(&proj), now_ms())?;
            }
        }
        ents += 1;
    }
    if crate::near::exists(&st.home) {
        let _ = crate::near::mirror(st, &id);
    }
    Ok(json!({"memories": added + updated, "added": added, "updated": updated, "duplicates": dup, "entities": ents, "ids": new_ids, "rejected": rejected}))
}

/// Same meaning already recorded in this project or personally (semantic if available, else words).
fn is_duplicate(st: &Store, proj: &str, title: &str, body: &str) -> Result<bool> {
    let text = crate::embed::memory_text(title, body, None);
    if let Some(v) = crate::embed::query_vec(&st.home, &text, crate::embed::mode()) {
        let near = crate::embed::nearest(st, &v, &[proj.to_string()], &["memory:"], 3)?;
        for (rf, _, c) in near {
            if c >= 0.90 {
                let active: bool = st.conn.query_row("SELECT status IN ('active','proposed') FROM memories WHERE id=?", [&rf], |r| r.get(0)).unwrap_or(false);
                if active {
                    let _ = st.conn.execute("UPDATE memories SET access_count=access_count+1 WHERE id=?", [&rf]);
                    return Ok(true);
                }
            }
        }
    }
    let n: i64 = st.conn.query_row(
        "SELECT COUNT(*) FROM memories WHERE tombstoned=0 AND status IN ('active','proposed') AND (project_id=?1 OR project_id IS NULL) AND lower(title)=lower(?2)",
        params![proj, title],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Sessions with unconsolidated conversation that have been quiet for a while (the resident process
/// catches sessions that ended without a Stop hook, and runs deferred by the daily limit).
pub fn pending_sessions(st: &Store, quiet_ms: i64, limit: usize) -> Result<Vec<String>> {
    let mut s = st.conn.prepare(
        "SELECT e.session_id FROM events e LEFT JOIN consolidation c ON c.session_id=e.session_id
         WHERE e.session_id IS NOT NULL AND e.kind='user_prompt' AND e.seq>COALESCE(c.last_seq,0) AND e.observed_ms>?1
         GROUP BY e.session_id HAVING MAX(e.observed_ms) < ?2 ORDER BY MAX(e.observed_ms) DESC LIMIT ?3",
    )?;
    // only the last 3 days: older history is not re-mined automatically (`men consolidate --session` can)
    let v = s.query_map(params![now_ms() - 3 * 86_400_000, now_ms() - quiet_ms, limit as i64], |r| r.get::<_, String>(0))?.flatten().collect();
    Ok(v)
}

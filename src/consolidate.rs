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
 "kind":{"type":"string","enum":["fact","decision","constraint","failure_cause","procedure","preference","attempt","instruction","reminder"]},
 "scope":{"type":"string","enum":["project","personal"]},
 "title":{"type":"string"},"body":{"type":"string"},"rationale":{"type":"string"},
 "alternatives":{"type":"array","items":{"type":"string"}},
 "evidence":{"type":"array","items":{"type":"string"}},
 "updates":{"type":"string"},
 "valid_from":{"type":"string"},"until":{"type":"string"},
 "entities":{"type":"array","items":{"type":"string"}}}}},
"done":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["key","why","evidence"],"properties":{
 "key":{"type":"string"},"why":{"type":"string","enum":["told","called_off"]},"evidence":{"type":"array","items":{"type":"string"}}}}},
"shown":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["key","use"],"properties":{
 "key":{"type":"string"},"use":{"type":"string","enum":["used","fitting","unrelated"]}}}},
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
- instruction: ONLY when the user explicitly sets a standing rule ("always…", "never…", "from now on…") — it will only be a proposal;
- reminder: ONLY when the USER asks to be told, asked or helped with something WHEN A SITUATION COMES ("next time we work on billing, check the VAT", "podseti me na ugovor kad budemo pisali Miri"). Title: "When <situation>: <what>" in the user's language ("Kad <situacija>: <šta>"), in full words, understandable alone. It is said once, when that comes. Not for a date or an hour, not for the work going on now, not for what is to be done every time (that is an instruction).
scope "personal" = about the user themselves and valid in every project (personal preferences, their devices, accounts, people they work with, life facts they stated themselves); otherwise "project".
Rules:
- Do not invent anything; every item must have evidence with the E-numbers from the input ("E-3").
- A short agreement ("yes", "da", "1. yes 2. no", "go ahead") is the user's decision about what CLAUDE proposed or asked just before it: record WHAT was agreed or refused, in full words, with both events as evidence. What Claude only proposed and the user did not answer is not a decision.
- Do not record Claude's claims of success as fact unless the user or a tool's output confirmed them.
- Do not repeat what is already remembered; if something CHANGED or a new decision goes against an old record, put the existing record's key in "updates" (e.g. D-01AB…) and give the new version.
- Write title and body in the language the conversation uses (e.g. Serbian Latin script if the conversation is in Serbian, English if it is in English).
- Title: one precise sentence (up to ~140 characters). Body: details, names, numbers, paths.
- valid_from: the date the fact started to hold, if stated (YYYY-MM-DD).
- until: the last day it holds (YYYY-MM-DD). Give it whenever what was said ends by itself: a temporary state ("this week I work from home": the Sunday of that week; "the server is down until Friday") or a thing on a day (a meeting, a deadline, a trip). After that day it is no longer shown, so never put it on anything lasting (what was done or decided on a day lasts), and never when the end is your guess. Count relative days from the day of the message (see DAYS), and write the date itself in the title or body instead of "tomorrow" or "this week".
- done: reminders from ALREADY REMEMBERED that are over: "told" = in this part CLAUDE reminded the user of it because its situation came; "called_off" = the user no longer wants it. A promise to remind is not "told".
- shown: when there is a list RECORDS SHOWN TO CLAUDE, one entry for each of its keys: "used" = the answer or the work follows it, relies on it or mentions it; "fitting" = it is about what was worked on, but nothing shows that it made a difference; "unrelated" = it speaks about something this part does not touch at all. When you hesitate: "fitting".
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
    shown: Vec<Shown>,
    /// what was run and changed meanwhile, one per line (only to judge what was shown)
    work: String,
    /// the days of this part with their weekday: "until Friday" can only be counted from them
    days: String,
}

/// A record put into Claude's context during this part.
struct Shown {
    key: String,
    epoch: i64,
    line: String,
}

/// What was shown between two moments and has no verdict yet. Rules are not judged: they always stay.
fn shown_between(st: &Store, sid: &str, from: i64, to: i64) -> Result<Vec<Shown>> {
    let mut q = st.conn.prepare(
        "SELECT substr(d.item,5), d.epoch, m.kind, m.title FROM delivered d JOIN memories m ON m.id=d.item_ver AND m.tombstoned=0
         WHERE d.session_id=?1 AND d.item LIKE 'mem:%' AND d.delivered_at>=?2 AND d.delivered_at<=?3 AND m.kind<>'instruction'
           AND NOT EXISTS(SELECT 1 FROM delivered u WHERE u.session_id=d.session_id AND u.epoch=d.epoch AND u.item='use:'||substr(d.item,5))
         ORDER BY d.delivered_at DESC LIMIT 60",
    )?;
    let v = q
        .query_map(params![sid, crate::util::iso(from), crate::util::iso(to)], |r| {
            let (key, epoch, kind, title): (String, i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            Ok(Shown { line: format!("{key} [{kind}] {}", one_line(&title, 180)), key, epoch })
        })?
        .flatten()
        .collect();
    Ok(v)
}

/// The commands and changed files between two moments, briefly.
fn work_between(st: &Store, sid: &str, worktree: &str, from: i64, to: i64) -> Result<String> {
    let mut q = st.conn.prepare("SELECT tool_name, COALESCE(command,''), files FROM tool_calls WHERE worktree_id=? AND started_ms BETWEEN ? AND ? AND session_id=? ORDER BY started_ms DESC LIMIT 200")?;
    let mut out: Vec<String> = vec![];
    for (tool, cmd, files) in q.query_map(params![worktree, from, to, sid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?.flatten() {
        let l = if cmd.is_empty() { format!("{tool} {}", serde_json::from_str::<Vec<String>>(&files).unwrap_or_default().join(" ")) } else { cmd };
        let l = one_line(&l, 160);
        if l.contains(' ') && !out.contains(&l) {
            out.push(l);
        }
        if out.len() >= 50 {
            break;
        }
    }
    out.reverse();
    Ok(out.join("\n"))
}

fn day_of(ms: i64) -> String {
    const D: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let l = ms + crate::util::local_offset_ms(ms);
    format!("{} {}", crate::util::date_of(l), D[crate::util::weekday(l) as usize])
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
    let mut days: Vec<String> = vec![];
    // from the first message to the last answer: what was shown after it has had no chance to be used yet
    let (mut from, mut to) = (None, None);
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
        let part = format!("[{id}] {} {who}: {body}", crate::util::local_minute(ms));
        // a long conversation is read in parts, oldest first: nothing said in it is left out
        if size + part.len() > MAX_INPUT_CHARS && !parts.is_empty() {
            more = true;
            break;
        }
        last = seq;
        from = from.or(Some(ms));
        if who == "CLAUDE" {
            to = Some(ms);
        }
        let d = day_of(ms);
        if days.last() != Some(&d) {
            days.push(d);
        }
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
    let shown = match (from, to) {
        (Some(a), Some(b)) => shown_between(st, sid, a, b)?,
        _ => vec![],
    };
    let work = if shown.is_empty() { String::new() } else { crate::policy::redact(&work_between(st, sid, wt.as_deref().unwrap_or(""), from.unwrap_or(0), to.unwrap_or(0))?, "consolidate").0 };
    Ok(Batch { text, ids, last_seq: last, user_chars, new_chars: size, project_id: proj, worktree: wt, more, shown, work, days: days.join(", ") })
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

/// Short numbers instead of long IDs: a model copies "E-12" without a slip.
fn numbered(b: &Batch) -> String {
    b.ids.iter().enumerate().fold(b.text.clone(), |t, (i, id)| t.replace(&format!("[{id}]"), &format!("[E-{}]", i + 1)))
}

fn run_part(st: &mut Store, sid: &str, final_run: bool, force: bool) -> Result<Value> {
    knowledge::retire_expired(st);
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
    // a reminder that was handed over must be closed even when the user only said "ajde naplatu"
    let reminded = b.shown.iter().any(|s| crate::judge::is_reminder(&s.key));
    if b.user_chars < MIN_USER_CHARS && !reminded && b.more {
        // a stretch without the user (long autonomous work): go on with what follows
        set_state(st, sid, b.project_id.as_deref(), Some(b.last_seq), "idle", "", 0, false);
        return Ok(json!({"skipped": "nothing from the user in this part", "more": true}));
    }
    if (b.user_chars < MIN_USER_CHARS && !reminded) || (!final_run && !force && b.new_chars < MIN_NEW_CHARS) {
        if final_run && b.user_chars < MIN_USER_CHARS && !reminded {
            set_state(st, sid, b.project_id.as_deref(), Some(b.last_seq), "idle", "too little content", 0, false);
        }
        return Ok(json!({"skipped": "too little new content", "chars": b.text.len()}));
    }
    if calls_today(st) >= daily_limit(st) && !force {
        set_state(st, sid, b.project_id.as_deref(), None, "deferred", "daily limit", 0, false);
        return Ok(json!({"skipped": "daily LLM call limit reached"}));
    }
    let pname: String = b.project_id.as_deref().and_then(|p| st.conn.query_row("SELECT name FROM projects WHERE id=?", [p], |r| r.get(0)).ok()).unwrap_or_else(|| "?".into());
    let shown = if b.shown.is_empty() {
        String::new()
    } else {
        let l = crate::policy::redact(&b.shown.iter().map(|s| s.line.as_str()).collect::<Vec<_>>().join("\n"), "consolidate").0;
        format!("\nRECORDS SHOWN TO CLAUDE (key [kind] title):\n{l}\n\nWHAT WAS RUN AND CHANGED MEANWHILE (only to judge the records shown):\n{}\n", b.work)
    };
    let prompt = format!("{INSTRUCTIONS}\n\nPROJECT: {pname}\nTODAY: {}\nDAYS: {}\n\n{}\n\nNEW PART OF THE CONVERSATION:\n{}\n{shown}", day_of(now_ms()), b.days, known_context(st, &b)?, numbered(&b));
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
        let evidence = cited(&m["evidence"], &b.ids);
        if evidence.is_empty() {
            rejected.push(format!("no valid citation: {}", one_line(&title, 80)));
            continue; // nothing without a citation
        }
        let body = m["body"].as_str().unwrap_or("").to_string();
        if kind == "reminder" && !from_user(st, &evidence) {
            rejected.push(format!("a reminder nobody asked for: {}", one_line(&title, 80)));
            continue;
        }
        // update of a known key (same project or personal)
        let upd: Option<(String, i64)> = m["updates"].as_str().filter(|k| !k.is_empty()).and_then(|k| existing_key(st, k, &proj)).and_then(|k| {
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
        let expires_ms = m["until"].as_str().filter(|_| may_end(&kind) && speaks_of_time(st, &evidence)).and_then(crate::util::day_end).filter(|e| *e < now_ms() + 400 * 86_400_000);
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
                expires_ms,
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
                if kind == "reminder" {
                    let _ = st.conn.execute("UPDATE memories SET reviewed=2 WHERE id=?", [&r.id]);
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
        for ev in cited(&e["evidence"], &b.ids) {
            crate::entities::mention(st, &eid, &ev, "event", Some(&proj), now_ms())?;
        }
        ents += 1;
    }
    let over = finish_reminders(st, sid, &proj, &b.ids, &out["done"])?;
    let learned = learn(st, sid, &b.shown, &out["shown"])?;
    knowledge::retire_expired(st);
    if crate::near::exists(&st.home) {
        let _ = crate::near::mirror(st, &id);
    }
    Ok(json!({"reminders_over": over, "shown": learned, "memories": added + updated, "added": added, "updated": updated, "duplicates": dup, "entities": ents, "ids": new_ids, "rejected": rejected}))
}

/// The events a model cites: by their number in the part it read ("E-12"), or by the whole ID. Sometimes it cites
/// the whole line ("[E-12] … USER: …"): the IDs are taken out of it.
fn cited(evidence: &Value, ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for x in evidence.as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        for tok in x.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).filter(|t| t.starts_with("E-")) {
            let n = tok[2..].parse::<usize>().ok().filter(|_| tok.len() < 8).and_then(|n| ids.get(n.checked_sub(1)?)).map(|s| s.as_str());
            if let Some(e) = n.or_else(|| crate::util::meant(tok, ids.iter().map(|s| s.as_str()))).filter(|e| !out.iter().any(|o| o == e)) {
                out.push(e.to_string());
            }
        }
    }
    out
}

/// The key of a record in force, also when the model copied it with a slip.
fn existing_key(st: &Store, key: &str, project: &str) -> Option<String> {
    let mut q = st.conn.prepare("SELECT DISTINCT key FROM memories WHERE tombstoned=0 AND status IN ('active','proposed') AND (project_id=?1 OR project_id IS NULL)").ok()?;
    let keys: Vec<String> = q.query_map([project], |r| r.get(0)).ok()?.flatten().collect();
    crate::util::meant(key, keys.iter().map(|k| k.as_str())).map(String::from)
}

fn from_user(st: &Store, evidence: &[String]) -> bool {
    evidence.iter().any(|e| st.conn.query_row("SELECT kind='user_prompt' FROM events WHERE id=?", [e], |r| r.get(0)).unwrap_or(false))
}

/// Kinds that can stop holding by themselves. A rule, a procedure or the cause of a failure does not.
fn may_end(kind: &str) -> bool {
    matches!(kind, "fact" | "decision" | "constraint" | "preference" | "reminder")
}

/// An end is believed only when the conversation itself speaks about time.
fn speaks_of_time(st: &Store, evidence: &[String]) -> bool {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| {
        regex::Regex::new(
            r"(?ix)\b(?: \d{1,2}\s?[./-]\s?(?:\d{1,2}|jan|feb|mar|apr|maj|may|jun|jul|avg|aug|sep|okt|oct|nov|dec) | \d{4}-\d\d-\d\d
              | danas|sutra\w*|prekosutra|ve[čc]eras|no[ćc]as|nedelj\w*|sedmic\w*|vikend\w*|mesec\w*|godin\w*|dan[ai]?|ponedelj\w*|utor\w*|sred[aeu]|[čc]etvrt\w*|pet(?:ak|ka|kom)|subot\w*
              | privremen\w*|trenutno|zasad|za\s+sada|januar\w*|februar\w*|mart\w*|april\w*|maj[au]?|jun[aie]?\w*|jul[aiu]?\w*|avgust\w*|septemb\w*|oktob\w*|novemb\w*|decemb\w*|praznik\w*|odmor\w*
              | today|tonight|tomorrow|weeks?|weekend|months?|years?|days?|until|till|temporar\w*|currently|for\s+now|(?:mon|tues|wednes|thurs|fri|satur|sun)day|january|february|march|june|july|august|september|october|november|december|holidays?|vacation)\b",
        )
        .unwrap()
    });
    evidence.iter().any(|e| st.conn.query_row("SELECT summary FROM events WHERE id=?", [e], |x| x.get::<_, String>(0)).is_ok_and(|t| r.is_match(&t)))
}

/// Reminders that were told or called off leave the list. "Told" is believed only when MEN really handed it
/// over in this conversation, "called off" only from the user's own words; otherwise it stays and comes again.
fn finish_reminders(st: &mut Store, sid: &str, project: &str, ids: &[String], done: &Value) -> Result<usize> {
    let mut n = 0;
    for d in done.as_array().into_iter().flatten().take(20) {
        let Some(key) = existing_key(st, d["key"].as_str().unwrap_or(""), project) else { continue };
        let evidence = cited(&d["evidence"], ids);
        let row: Option<String> = st
            .conn
            .query_row("SELECT id FROM memories WHERE key=?1 AND kind='reminder' AND status='active' AND tombstoned=0 AND (project_id=?2 OR project_id IS NULL)", params![key, project], |r| r.get(0))
            .optional()?;
        let (Some(id), false) = (row, evidence.is_empty()) else { continue };
        let believed = match d["why"].as_str() {
            Some("told") => st.conn.query_row("SELECT EXISTS(SELECT 1 FROM delivered WHERE session_id=? AND item=?)", params![sid, format!("mem:{key}")], |r| r.get(0))?,
            _ => from_user(st, &evidence),
        };
        if !believed {
            continue;
        }
        st.relaxed(|st| {
            st.conn.execute("UPDATE memories SET status='superseded', superseded_ms=? WHERE id=?", params![now_ms(), id])?;
            for e in &evidence {
                st.conn.execute("INSERT OR IGNORE INTO links(from_id,rel,to_kind,to_id,created_at) VALUES(?,'done_in','event',?,?)", params![id, e, crate::util::now_iso()])?;
            }
            Ok(())
        })?;
        n += 1;
    }
    Ok(n)
}

/// What each shown record was good for (trial.rs weighs it): only a real use makes a record more important.
fn learn(st: &mut Store, sid: &str, shown: &[Shown], verdicts: &Value) -> Result<Value> {
    let (mut used, mut fitting, mut unrelated) = (0, 0, 0);
    st.relaxed(|st| {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for v in verdicts.as_array().into_iter().flatten() {
            let key = crate::util::meant(v["key"].as_str().unwrap_or(""), shown.iter().map(|s| s.key.as_str()));
            let (Some(s), Some(u)) = (shown.iter().find(|s| key == Some(s.key.as_str())), v["use"].as_str()) else { continue };
            match u {
                "used" => used += 1,
                "unrelated" => unrelated += 1,
                "fitting" => fitting += 1,
                _ => continue,
            }
            tx.execute("INSERT OR IGNORE INTO delivered(session_id,epoch,item,item_ver,delivered_at) VALUES(?,?,?,?,?)", params![sid, s.epoch, format!("use:{}", s.key), u, crate::util::now_iso()])?;
            if u == "used" && tx.changes() > 0 {
                tx.execute("UPDATE memories SET access_count=access_count+1, last_access_ms=? WHERE key=? AND status='active'", params![now_ms(), s.key])?;
            }
        }
        tx.commit()?;
        Ok(())
    })?;
    Ok(json!({"used": used, "fitting": fitting, "unrelated": unrelated}))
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

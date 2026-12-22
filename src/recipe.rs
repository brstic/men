//! Proven recipes: when a check fails and later passes after a change, MEN writes down what was seen,
//! what was changed and what proved it. Built only from recorded facts (no LLM). A recipe is a short
//! description of what happened, never an instruction, and links to the exact evidence.
use anyhow::Result;
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::cmdclass::{self, Class};
use crate::ident::Ident;
use crate::knowledge::{self, RememberArgs};
use crate::store::Store;
use crate::util::{one_line, salient_error, sha256_hex, trunc};

pub const KIND: &str = "recipe";
/// More files than this changed between the failure and the pass: no single fix can be named.
const MAX_FILES: usize = 8;
/// Longest recipe shown in context.
const MAX_LINES: usize = 8;
const PAIR_WINDOW_MS: i64 = 6 * 3_600_000;

#[derive(Debug, Clone, Default)]
pub struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub plus: usize,
    pub minus: usize,
    /// a few characteristic removed / added lines
    pub edit: Vec<String>,
}

/// The part of an error that stays the same between runs: no numbers, addresses, paths or quoted values.
pub fn symptom_key(project: &str, err: &str) -> Option<String> {
    static R: OnceLock<[Regex; 4]> = OnceLock::new();
    let r = R.get_or_init(|| {
        [
            Regex::new(r"0x[0-9a-fA-F]+|\b[0-9a-f]{8,}\b").unwrap(),
            Regex::new(r"(?:[A-Za-z]:)?(?:[\w.@~-]*/)+([\w.@-]+)").unwrap(), // keep the file name only
            Regex::new(r":\d+(?::\d+)?\b|\d+(?:\.\d+)?").unwrap(),
            Regex::new(r"\s+").unwrap(),
        ]
    });
    // totals and stack frames look the same for every failure; an error in a scratch file is not the project's
    if crate::util::says_nothing(err) || err.trim().starts_with("/tmp/") || err.trim().starts_with("/private/tmp/") {
        return None;
    }
    let l = err.to_lowercase();
    let l = r[0].replace_all(&l, "#");
    let l = r[1].replace_all(&l, "$1");
    let l = r[2].replace_all(&l, "#");
    let l = r[3].replace_all(l.trim(), " ").to_string();
    // "exit code #" or a bare word says nothing about the cause
    let words = l.split(|c: char| !c.is_alphabetic()).filter(|w| w.len() > 2 && !matches!(*w, "exit" | "code" | "error" | "failed" | "fail" | "test" | "tests" | "failure" | "the")).count();
    if words < 2 {
        return None;
    }
    Some(sha256_hex(format!("{project}\n{l}").as_bytes())[..24].to_string())
}

/// The sentence in which the agent named the cause, if it named one.
pub fn cause_sentence(texts: &[String]) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"(?i)(\broot cause\b|\bthe (?:cause|problem|issue|bug|reason|culprit) (?:is|was)\b|\bbecause\b|\bcaused by\b|\bdue to\b|\bfails? since\b|\buzrok\b|\bproblem je\b|\bgreška je\b|\bzato što\b|\bzbog toga što\b|\bjer\b)").unwrap()
    });
    let strong = |s: &str| {
        let l = s.to_lowercase();
        ["root cause", "cause is", "cause was", "problem is", "issue is", "bug is", "culprit", "uzrok", "problem je"].iter().any(|k| l.contains(k))
    };
    let mut weak = None;
    for t in texts.iter().rev() {
        for s in t.split_inclusive(['.', '\n', '!', '?']) {
            let s = s.trim().trim_start_matches(['-', '*', '#', ' ']).trim();
            let n = s.chars().count();
            if !(20..=320).contains(&n) || !r.is_match(s) || s.ends_with('?') {
                continue;
            }
            if strong(s) {
                return Some(one_line(s, 220));
            }
            weak.get_or_insert_with(|| one_line(s, 220));
        }
    }
    weak
}

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.len() > 3).map(|w| w.to_lowercase()).collect()
}

fn is_test_file(p: &str) -> bool {
    let l = p.to_lowercase();
    l.split('/').any(|c| matches!(c, "test" | "tests" | "__tests__" | "spec" | "testdata" | "fixtures" | "snapshots")) || l.contains("_test.") || l.contains(".test.") || l.contains(".spec.") || l.rsplit('/').next().unwrap_or("").starts_with("test_")
}

/// Counts and the few changed lines that say most about the edit (shared words with the error first).
fn describe(before: &str, after: &str, err: &str) -> (usize, usize, Vec<String>) {
    let d = similar::TextDiff::configure().timeout(std::time::Duration::from_millis(200)).diff_lines(before, after);
    let et = tokens(err);
    let (mut plus, mut minus) = (0, 0);
    let mut hunks: Vec<(i64, Vec<String>)> = vec![];
    for g in d.grouped_ops(0) {
        let (mut dels, mut adds) = (vec![], vec![]);
        for op in &g {
            for c in d.iter_changes(op) {
                let v = c.value().trim().to_string();
                match c.tag() {
                    similar::ChangeTag::Delete => {
                        minus += 1;
                        dels.push(v)
                    }
                    similar::ChangeTag::Insert => {
                        plus += 1;
                        adds.push(v)
                    }
                    _ => {}
                }
            }
        }
        let code = |v: &Vec<String>| -> Vec<String> {
            v.iter().filter(|l| l.chars().filter(|c| c.is_alphanumeric()).count() > 3 && !["//", "#", "*", "/*", "import ", "use "].iter().any(|p| l.starts_with(p))).cloned().collect()
        };
        let (dels, adds) = (code(&dels), code(&adds));
        if dels.is_empty() && adds.is_empty() {
            continue;
        }
        let all = tokens(&format!("{} {}", dels.join(" "), adds.join(" ")));
        let shared = et.iter().filter(|t| all.contains(t)).count() as i64;
        let score = shared * 4 + (!dels.is_empty() && !adds.is_empty()) as i64 * 3 - (dels.len() + adds.len()) as i64 / 6;
        let mut lines = vec![];
        if let Some(l) = dels.first() {
            lines.push(format!("- {}", trunc(l, 130)));
        }
        for l in adds.iter().take(if dels.is_empty() { 2 } else { 1 }) {
            lines.push(format!("+ {}", trunc(l, 130)));
        }
        hunks.push((score, lines));
    }
    hunks.sort_by(|a, b| b.0.cmp(&a.0));
    (plus, minus, hunks.into_iter().next().map(|h| h.1).unwrap_or_default())
}

fn object_text(st: &Store, scope: &str, obj: &Option<String>) -> String {
    obj.as_ref()
        .and_then(|h| crate::objects::get(&st.home, scope, h).ok())
        .filter(|b| b.len() < 600_000 && !b.contains(&0))
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default()
}

/// Files the session changed on disk between two instants, with their content before and after.
fn changes_between(st: &Store, id: &Ident, sid: &str, from_ms: i64, to_ms: i64, err: &str) -> Result<Vec<Change>> {
    let mut q = st.conn.prepare_cached(
        "SELECT f.path, f.snap_seq, f.object, f.attribution FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq
         WHERE f.worktree_id=?1 AND s.worktree_id=?1 AND s.created_ms>=?2 AND s.created_ms<=?3 AND f.mtime_ns>=?4 AND f.mtime_ns<=?5 AND f.status IN ('captured','deleted')
         ORDER BY f.path, f.snap_seq",
    )?;
    let rows: Vec<(String, i64, Option<String>, String)> = q
        .query_map(params![id.worktree_id, from_ms, to_ms + 120_000, from_ms * 1_000_000, (to_ms + 1000) * 1_000_000], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .flatten()
        .collect();
    // without an attribution the change counts only if no other session worked here at the time
    let alone: bool = st.conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM tool_calls WHERE worktree_id=? AND started_ms BETWEEN ? AND ? AND session_id<>? AND tool_name IN ('Bash','Edit','Write','MultiEdit','NotebookEdit'))",
        params![id.worktree_id, from_ms - 600_000, to_ms, sid],
        |r| r.get(0),
    )?;
    let mut by: BTreeMap<String, (i64, Option<String>)> = BTreeMap::new();
    for (p, seq, obj, attr) in rows {
        let a: Value = serde_json::from_str(&attr).unwrap_or(json!({}));
        if !alone && a["session"].as_str() != Some(sid) {
            continue;
        }
        // a change known to be another session's work is not part of this one
        let other = a["session"].as_str().map(|s| s != sid).unwrap_or(false);
        let cands: Vec<&str> = a["candidates"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        if other || (!cands.is_empty() && !cands.contains(&sid)) || cands.len() > 1 {
            continue;
        }
        by.entry(p).and_modify(|e| e.1 = obj.clone()).or_insert((seq, obj));
    }
    let mut out = vec![];
    for (path, (first, after)) in by {
        let before: Option<String> = st
            .conn
            .query_row("SELECT object FROM file_states WHERE worktree_id=? AND path=? AND snap_seq<? ORDER BY snap_seq DESC LIMIT 1", params![id.worktree_id, path, first], |r| r.get(0))
            .optional()?
            .flatten();
        if before == after {
            continue;
        }
        let (plus, minus, edit) = describe(&object_text(st, &id.project_id, &before), &object_text(st, &id.project_id, &after), err);
        if plus + minus == 0 {
            continue;
        }
        out.push(Change { path, before, after, plus, minus, edit });
    }
    Ok(out)
}

/// The same per-file description from a unified diff (episodes imported from other agents).
pub fn changes_from_diff(diff: &str, err: &str) -> Vec<Change> {
    let mut out: Vec<(String, String, String)> = vec![];
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("+++ ") {
            let p = p.trim().trim_start_matches("b/").to_string();
            if let Some(last) = out.last_mut() {
                if p != "/dev/null" {
                    last.0 = p;
                }
            }
        } else if l.starts_with("diff --git ") {
            let p = l.rsplit(" b/").next().unwrap_or("").to_string();
            out.push((p, String::new(), String::new()));
        } else if l.starts_with("--- ") || l.starts_with("@@") || l.starts_with("index ") {
        } else if let Some(cur) = out.last_mut() {
            if let Some(x) = l.strip_prefix('-') {
                cur.1.push_str(x);
                cur.1.push('\n');
            } else if let Some(x) = l.strip_prefix('+') {
                cur.2.push_str(x);
                cur.2.push('\n');
            } else if let Some(x) = l.strip_prefix(' ') {
                cur.1.push_str(x);
                cur.1.push('\n');
                cur.2.push_str(x);
                cur.2.push('\n');
            }
        }
    }
    out.into_iter()
        .filter(|x| !x.0.is_empty())
        .map(|(path, a, b)| {
            let (plus, minus, edit) = describe(&a, &b, err);
            Change { path, plus, minus, edit, ..Default::default() }
        })
        .filter(|c| c.plus + c.minus > 0)
        .collect()
}

struct Call {
    tuid: String,
    cmd: String,
    ok: bool,
    err: String,
    start: i64,
    end: i64,
    end_seq: i64,
    sig: String,
}

/// A check whose failure and later success mean something: tests, and builds/type checks.
fn is_check(cmd: &str) -> Option<String> {
    let i = cmdclass::analyze(cmd, &[]);
    if i.class == Class::Test {
        return Some(i.signature);
    }
    if i.class != Class::Work || i.piped {
        return None;
    }
    let s = i.signature.clone();
    let b = ["cargo build", "cargo check", "cargo clippy", "go build", "go vet", "tsc", "npx tsc", "npm run build", "npm run lint", "pnpm build", "pnpm run build", "yarn build", "make", "cmake --build", "xcodebuild", "swift build", "gradlew", "mypy", "ruff check", "eslint"];
    b.iter().any(|x| s == *x || s.starts_with(&format!("{x} "))).then_some(s)
}

fn calls(st: &Store, wt: &str, sid: &str, since: i64) -> Result<Vec<Call>> {
    let mut q = st.conn.prepare_cached(
        "SELECT tool_use_id, command, outcome, COALESCE(error,''), started_ms, COALESCE(ended_ms, started_ms), COALESCE(end_seq,0) FROM tool_calls
         WHERE worktree_id=? AND started_ms>=? AND session_id=? AND tool_name='Bash' AND outcome IN ('ok','fail') AND command IS NOT NULL ORDER BY started_ms",
    )?;
    let rows = q.query_map(params![wt, since, sid], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, i64>(6)?))
    })?;
    Ok(rows
        .flatten()
        .filter_map(|(tuid, cmd, o, err, start, end, end_seq)| is_check(&cmd).filter(|sig| !is_scratch(sig)).map(|sig| Call { tuid, cmd, ok: o == "ok", err, start, end, end_seq, sig }))
        .collect())
}

/// Files written by tools and servers while the work went on: never the reason a check began to pass.
fn not_a_cause(p: &str) -> bool {
    let l = p.to_lowercase();
    [".crt", ".key", ".pem", ".log", ".db", ".db-wal", ".db-shm", ".sqlite", ".xcuserstate", ".ds_store", ".snap.new", ".tsbuildinfo", ".pyc"].iter().any(|x| l.ends_with(x))
        || l.split('/').any(|d| matches!(d, "node_modules" | "deriveddata" | "__pycache__" | ".cache"))
}

/// A check that lives in a scratch folder is gone tomorrow: it proves nothing one could repeat.
fn is_scratch(cmd: &str) -> bool {
    ["/tmp/", "/scratchpad/", "/var/folders/"].iter().any(|x| cmd.contains(x))
}

/// `cargo test x` failing is answered by `cargo test x` or the wider `cargo test` passing.
fn proves(pass: &str, fail: &str) -> bool {
    pass == fail || fail.starts_with(&format!("{pass} "))
}

fn event_id(st: &Store, seq: i64) -> Option<String> {
    st.conn.query_row("SELECT id FROM events WHERE seq=?", [seq], |r| r.get(0)).ok()
}

/// The user's request the work belonged to.
fn request_before(st: &Store, sid: &str, seq: i64) -> Option<(String, String)> {
    let mut q = st.conn.prepare_cached("SELECT id, summary FROM events WHERE session_id=? AND seq<? AND kind='user_prompt' AND tombstoned=0 ORDER BY seq DESC LIMIT 12").ok()?;
    let rows: Vec<(String, String)> = q.query_map(params![sid, seq], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.flatten().collect();
    rows.into_iter().find(|(_, s)| !cmdclass::is_trivial_prompt(s) && !crate::util::is_synthetic_prompt(s))
}

pub fn render(ask: &str, symptom: &str, cause: Option<&str>, ch: &[Change], cmd: &str) -> String {
    let mut l = vec![];
    if !ask.is_empty() {
        l.push(format!("request: {}", one_line(ask, 160)));
    }
    l.push(format!("symptom: {}", one_line(symptom, 200)));
    if let Some(c) = cause {
        l.push(format!("cause (as stated then): {}", one_line(c, 220)));
    }
    let files: Vec<String> = ch.iter().take(4).map(|c| format!("{} (+{} −{})", c.path, c.plus, c.minus)).collect();
    l.push(format!("changed: {}{}", files.join(", "), if ch.len() > 4 { format!(" and {} more", ch.len() - 4) } else { String::new() }));
    if let Some(k) = ch.iter().find(|c| !c.edit.is_empty()) {
        for e in k.edit.iter().take(2) {
            l.push(format!("  {e}"));
        }
    }
    l.push(format!("proof: `{}` failed before the change and passed after it", one_line(cmd, 90)));
    l.truncate(MAX_LINES);
    l.join("\n")
}

/// Order for reading: source before tests, the file whose edit shares most with the error first.
fn rank(ch: &mut [Change], err: &str) {
    let et = tokens(err);
    ch.sort_by_key(|c| {
        let t = tokens(&format!("{} {}", c.path, c.edit.join(" ")));
        (is_test_file(&c.path), c.path.ends_with(".md") || c.path.ends_with(".lock"), std::cmp::Reverse(et.iter().filter(|x| t.contains(x)).count()), c.path.clone())
    });
}

/// Look at one session's checks and store a recipe for every proven fix that has none yet.
pub fn mine_session(st: &mut Store, id: &Ident, sid: &str, since: i64) -> Result<usize> {
    let cs = calls(st, &id.worktree_id, sid, since)?;
    let mut made = 0;
    let mut i = 0;
    while i < cs.len() {
        if !cs[i].ok || i == 0 {
            i += 1;
            continue;
        }
        let pass = &cs[i];
        // the failures this pass answers: back to the previous pass of the same check
        let mut first: Option<&Call> = None;
        let mut last: Option<&Call> = None;
        for c in cs[..i].iter().rev() {
            if pass.start - c.end > PAIR_WINDOW_MS || (c.ok && proves(&pass.sig, &c.sig)) {
                break;
            }
            if !c.ok && proves(&pass.sig, &c.sig) {
                last.get_or_insert(c);
                first = Some(c);
            }
        }
        i += 1;
        let (Some(first), Some(last)) = (first, last) else { continue };
        let done: bool = st.conn.query_row("SELECT EXISTS(SELECT 1 FROM memories WHERE idem_key=?)", [format!("mem:{}:recipe:{}", id.project_id, pass.tuid)], |r| r.get(0))?;
        if done {
            continue;
        }
        // the first failure is the symptom the work started from, unless it says nothing
        let sym = [first, last].iter().map(|c| salient_error(&c.err)).find(|s| symptom_key(&id.project_id, s).is_some());
        let Some(symptom) = sym else { continue };
        let key = symptom_key(&id.project_id, &symptom).unwrap();
        let imported: Option<String> = st
            .conn
            .query_row("SELECT json_extract(payload,'$.diff') FROM events WHERE session_id=? AND kind='episode_diff' ORDER BY seq DESC LIMIT 1", [sid], |r| r.get(0))
            .optional()?
            .flatten();
        let mut ch = match &imported {
            Some(d) => changes_from_diff(d, &symptom),
            None => changes_between(st, id, sid, first.end, pass.end, &symptom)?,
        };
        // no change on disk: the check is flaky or the fix was outside the project — nothing is proven
        // many files at once: a stretch of work, not the fix of this failure
        ch.retain(|c| !not_a_cause(&c.path));
        if ch.is_empty() || ch.len() > MAX_FILES {
            continue;
        }
        rank(&mut ch, &symptom);
        let texts: Vec<String> = {
            let mut q = st.conn.prepare_cached("SELECT summary FROM events WHERE session_id=? AND kind='assistant_message' AND seq>? AND observed_ms<=? AND tombstoned=0 ORDER BY seq LIMIT 60")?;
            q.query_map(params![sid, first.end_seq, pass.end + 180_000], |r| r.get(0))?.flatten().collect()
        };
        let cause = cause_sentence(&texts);
        let req = request_before(st, sid, first.end_seq);
        let ask = req.as_ref().map(|r| r.1.clone()).unwrap_or_default();
        let sources: Vec<String> = [first.end_seq, pass.end_seq].iter().filter_map(|s| event_id(st, *s)).collect();
        // the same symptom again: a new version of the same recipe, not a second one
        let known: Option<String> = st
            .conn
            .query_row(
                "SELECT m.key FROM links l JOIN memories m ON m.id=l.from_id WHERE l.to_kind='symptom' AND l.to_id=? AND l.rel='symptom' AND m.status='active' AND m.tombstoned=0 LIMIT 1",
                [&key],
                |r| r.get(0),
            )
            .optional()?;
        let paths: Vec<String> = ch.iter().filter(|c| !is_test_file(&c.path)).chain(ch.iter().filter(|c| is_test_file(&c.path))).take(6).map(|c| c.path.clone()).collect();
        let r = knowledge::remember(
            st,
            id,
            RememberArgs {
                kind: KIND.into(),
                title: one_line(&symptom, 180),
                body: render(&ask, &symptom, cause.as_deref(), &ch, &pass.sig),
                caller: "engine".into(),
                origin: Some("engine:recipe".into()),
                idem_key: Some(format!("recipe:{}", pass.tuid)),
                sources,
                key: known,
                revalidate_paths: paths,
                session_id: Some(sid.to_string()),
                valid_from_ms: Some(pass.end),
                ..Default::default()
            },
        )?;
        st.relaxed(|st| {
            st.conn.execute("INSERT OR IGNORE INTO links(from_id,rel,to_kind,to_id,created_at) VALUES(?,'symptom','symptom',?,?)", params![r.id, key, crate::util::now_iso()])?;
            let detail = json!({"from": first.tuid, "to": pass.tuid, "check": trunc(&pass.cmd, 600), "request": req.as_ref().map(|r| &r.0),
                "files": ch.iter().take(25).map(|c| json!({"path": c.path, "before": c.before, "after": c.after, "plus": c.plus, "minus": c.minus})).collect::<Vec<_>>()});
            st.conn.execute("UPDATE memories SET revalidate=json_set(revalidate,'$.recipe',json(?)) WHERE id=?", params![detail.to_string(), r.id])?;
            Ok(())
        })?;
        made += 1;
    }
    Ok(made)
}

/// Incremental pass over sessions with new finished checks (called from the background drain).
pub fn mine(st: &mut Store, id: &Ident, budget_ms: i64) -> Result<usize> {
    let t0 = crate::util::unix_ms();
    let cons = format!("recipes:{}", id.worktree_id);
    let from = crate::indexer::cursor(st, &cons)?;
    let rows: Vec<(String, i64, i64)> = {
        let mut q = st.conn.prepare(
            "SELECT session_id, MIN(started_ms), MAX(end_seq) FROM tool_calls WHERE worktree_id=? AND end_seq>? AND outcome='ok' AND tool_name='Bash' AND session_id IS NOT NULL GROUP BY session_id ORDER BY 3",
        )?;
        q.query_map(params![id.worktree_id, from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect()
    };
    let mut n = 0;
    for (sid, start, last) in rows {
        n += mine_session(st, id, &sid, start - PAIR_WINDOW_MS)?;
        st.relaxed(|st| {
            st.conn.execute(
                "INSERT INTO cursors(consumer,seq,updated_at) VALUES(?,?,?) ON CONFLICT(consumer) DO UPDATE SET seq=MAX(seq,excluded.seq), updated_at=excluded.updated_at",
                params![cons, last, crate::util::now_iso()],
            )?;
            Ok(())
        })?;
        if crate::util::unix_ms() - t0 > budget_ms {
            break;
        }
    }
    Ok(n)
}

/// The recipe for exactly this failure, if this project has solved it before.
pub fn for_failure(st: &Store, project: &str, error: &str) -> Option<(String, String)> {
    let key = symptom_key(project, &salient_error(error))?;
    st.conn
        .query_row(
            "SELECT m.id, m.body FROM links l JOIN memories m ON m.id=l.from_id WHERE l.to_kind='symptom' AND l.to_id=? AND l.rel='symptom' AND m.status='active' AND m.tombstoned=0 AND m.project_id=? ORDER BY m.created_ms DESC LIMIT 1",
            params![key, project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symptom_is_stable_and_specific() {
        let a = symptom_key("p", "tests/x.py:12: AssertionError: header mismatch at 0x4F2 in /tmp/a/b.bin");
        let b = symptom_key("p", "tests/x.py:99: AssertionError: header mismatch at 0x11 in /home/u/b.bin");
        assert!(a.is_some());
        assert_eq!(a, b);
        assert_ne!(a, symptom_key("p", "AssertionError: checksum mismatch in b.bin"));
        assert_ne!(a, symptom_key("q", "tests/x.py:12: AssertionError: header mismatch at 0x4F2 in /tmp/a/b.bin"));
        assert_eq!(symptom_key("p", "Exit code 1"), None);
        assert_eq!(symptom_key("p", "3 tests failed"), None);
    }

    #[test]
    fn cause_prefers_a_stated_root_cause() {
        let t = vec![
            "I will look at the parser because the test failed there.".to_string(),
            "The root cause is that `trim` runs after the length check. Fixing it now.".to_string(),
            "Now I run the tests again.".to_string(),
        ];
        assert_eq!(cause_sentence(&t).unwrap(), "The root cause is that `trim` runs after the length check.");
        assert_eq!(cause_sentence(&["Uzrok je pogrešan offset u zaglavlju fajla.".into()]).unwrap(), "Uzrok je pogrešan offset u zaglavlju fajla.");
        assert_eq!(cause_sentence(&["Running the tests.".into()]), None);
    }

    #[test]
    fn diff_becomes_a_short_description() {
        let d = "diff --git a/src/p.rs b/src/p.rs\nindex 1..2 100644\n--- a/src/p.rs\n+++ b/src/p.rs\n@@ -1,3 +1,3 @@\n fn len(s: &str) -> usize {\n-    s.len()\n+    s.trim().len()\n }\n";
        let c = changes_from_diff(d, "assertion failed: len is wrong");
        assert_eq!((c.len(), c[0].plus, c[0].minus), (1, 1, 1));
        assert_eq!(c[0].edit, vec!["- s.len()", "+ s.trim().len()"]);
        let r = render("fix the length", "assertion failed", Some("trim is missing"), &c, "cargo test");
        assert!(r.lines().count() <= MAX_LINES && r.contains("proof: `cargo test`"), "{r}");
    }

    #[test]
    fn a_narrow_pass_does_not_prove_a_wide_failure() {
        assert!(proves("cargo test", "cargo test parser"));
        assert!(proves("cargo test parser", "cargo test parser"));
        assert!(!proves("cargo test parser", "cargo test"));
        assert!(!proves("cargo test a", "cargo test ab"));
    }
}

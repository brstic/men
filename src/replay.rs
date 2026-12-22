//! How a similar request was handled before: which files were opened, what was tried, what failed and
//! what worked. A few lines for the prompt; the full path on demand (`men_replay`).
//! Also: import of work recorded by other agents (`men import-episodes`), so its recipes and paths count.
use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::io::BufRead;
use std::path::Path;

use crate::cmdclass::{self, Class};
use crate::ident::Ident;
use crate::journal::{NewEvent, append_tx};
use crate::store::Store;
use crate::util::{date_of, now_ms, one_line, salient_error, trunc};

#[derive(Debug, Default)]
pub struct Trail {
    pub ask_id: String,
    pub ask: String,
    pub when: String,
    pub opened: Vec<String>,
    pub changed: Vec<String>,
    /// (what, worked, error)
    pub steps: Vec<(String, bool, String)>,
    pub calls: usize,
}

fn push(v: &mut Vec<String>, s: String, max: usize) {
    if !s.is_empty() && !v.contains(&s) && v.len() < max {
        v.push(s);
    }
}

/// Source files named as arguments of a reading command (`sed -n 1,80p src/a.rs`, `cat x.py`).
fn read_paths(cmd: &str) -> Vec<String> {
    let mut out = vec![];
    for stage in cmdclass::segments(cmd).iter().flatten() {
        let (p, args) = cmdclass::program(stage);
        if !matches!(p.as_str(), "cat" | "sed" | "head" | "tail" | "less" | "bat" | "nl" | "grep" | "rg") {
            continue;
        }
        for a in args.iter().filter(|a| !a.starts_with('-') && !a.contains(['*', '$', ' ', '(', '|', '\\'])) {
            let name = a.rsplit('/').next().unwrap_or("");
            if name.rsplit_once('.').map(|(b, e)| !b.is_empty() && (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_alphanumeric())).unwrap_or(false) && !a.starts_with("/tmp") && !a.starts_with("/dev") {
                out.push(a.trim_start_matches("./").to_string());
            }
        }
    }
    out
}

/// Everything between one request and the next request of the same session.
pub fn trail(st: &Store, project: &str, root: &str, ask_id: &str) -> Result<Trail> {
    let row: Option<(i64, String, i64, String)> = st
        .conn
        .query_row("SELECT seq, summary, observed_ms, COALESCE(session_id,'') FROM events WHERE id=? AND project_id=? AND kind='user_prompt' AND tombstoned=0", params![ask_id, project], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;
    let Some((seq, ask, ms, sid)) = row else { bail!("NOT_FOUND: no request {ask_id} in this project") };
    // short follow-ups ("ok, go on") continue the same work
    let end: i64 = {
        let mut q = st.conn.prepare("SELECT seq, summary FROM events WHERE session_id=? AND seq>? AND kind='user_prompt' ORDER BY seq LIMIT 20")?;
        let v: Vec<(i64, String)> = q.query_map(params![sid, seq], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        v.into_iter().find(|(_, s)| !cmdclass::is_trivial_prompt(s)).map(|x| x.0).unwrap_or(i64::MAX)
    };
    let mut t = Trail { ask_id: ask_id.into(), ask, when: date_of(ms), ..Default::default() };
    let rel = |p: &str| p.strip_prefix(root).map(|x| x.trim_start_matches('/').to_string()).unwrap_or_else(|| p.to_string());
    let mut q = st.conn.prepare(
        "SELECT t.tool_name, t.command, t.outcome, COALESCE(t.error,''), t.files, COALESCE((SELECT json_extract(payload,'$.read') FROM events WHERE seq=t.end_seq),'[]')
         FROM tool_calls t WHERE t.session_id=? AND t.start_seq>? AND t.start_seq<? ORDER BY t.start_seq LIMIT 1500",
    )?;
    let rows: Vec<(Option<String>, Option<String>, String, String, String, String)> =
        q.query_map(params![sid, seq, end], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.flatten().collect();
    for (tool, cmd, outcome, err, files, read) in rows {
        t.calls += 1;
        for p in serde_json::from_str::<Vec<String>>(&read).unwrap_or_default() {
            push(&mut t.opened, rel(&p), 40);
        }
        for p in serde_json::from_str::<Vec<String>>(&files).unwrap_or_default() {
            push(&mut t.changed, rel(&p), 40);
        }
        let Some(cmd) = cmd else { continue };
        if tool.as_deref() != Some("Bash") {
            continue;
        }
        for p in read_paths(&cmd) {
            push(&mut t.opened, rel(&p), 40);
        }
        let info = cmdclass::analyze(&cmd, &[]);
        if info.class == Class::Exploratory || info.signature.is_empty() || info.signature.starts_with("python3 - <<") {
            continue;
        }
        let ok = outcome == "ok";
        if !ok && outcome != "fail" {
            continue;
        }
        let e = if ok { String::new() } else { salient_error(&err) };
        let sig = one_line(&info.signature, 110);
        // a run of the same outcome is one step
        if t.steps.last().map(|l| l.0 == sig && l.1 == ok).unwrap_or(false) {
            continue;
        }
        if t.steps.len() < 60 {
            t.steps.push((sig, ok, e));
        }
    }
    // files that changed on disk during that work (edits made through the shell)
    let mut q = st.conn.prepare("SELECT DISTINCT json_extract(payload,'$.path') FROM events WHERE session_id=? AND seq>? AND seq<? AND kind='file_observed' LIMIT 40")?;
    for p in q.query_map(params![sid, seq, end], |r| r.get::<_, Option<String>>(0))?.flatten().flatten() {
        push(&mut t.changed, p, 40);
    }
    if let Some(d) = st
        .conn
        .query_row("SELECT json_extract(payload,'$.diff') FROM events WHERE session_id=? AND kind='episode_diff' ORDER BY seq DESC LIMIT 1", [&sid], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten()
    {
        for c in crate::recipe::changes_from_diff(&d, "") {
            push(&mut t.changed, c.path, 40);
        }
    }
    Ok(t)
}

fn list(v: &[String], n: usize) -> String {
    let mut s = v.iter().take(n).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > n {
        s.push_str(&format!(" (+{})", v.len() - n));
    }
    s
}

impl Trail {
    pub fn useful(&self) -> bool {
        self.calls >= 4 && !self.changed.is_empty()
    }
    /// Files opened that were then changed come first: they are where the work was.
    fn opened_ranked(&self) -> Vec<String> {
        let hit = |p: &String| self.changed.iter().any(|c| c.ends_with(p.as_str()) || p.ends_with(c.as_str()));
        let mut v: Vec<String> = self.opened.iter().filter(|p| hit(p)).cloned().collect();
        v.extend(self.opened.iter().filter(|p| !hit(p)).cloned());
        v
    }
    pub fn brief(&self) -> String {
        let mut l = vec![format!(" - {} [{}] “{}”", self.ask_id, self.when, one_line(&self.ask, 150))];
        l.push(format!("   changed: {}", list(&self.changed, 5)));
        let only_read: Vec<String> = self.opened_ranked().into_iter().filter(|p| !self.changed.contains(p) && !p.starts_with('/')).collect();
        if !only_read.is_empty() {
            l.push(format!("   also read: {}", list(&only_read, 4)));
        }
        if let Some(f) = self.steps.iter().find(|s| !s.1 && !s.2.is_empty()) {
            l.push(format!("   failed on the way: `{}` — {}", f.0, one_line(&f.2, 120)));
        }
        if let Some(w) = self.steps.iter().rev().find(|s| s.1) {
            l.push(format!("   last that worked: `{}`", w.0));
        }
        l.join("\n")
    }
    pub fn full(&self) -> String {
        let mut l = vec![format!("request {} [{}]: {}", self.ask_id, self.when, trunc(&self.ask, 600))];
        l.push(format!("files opened: {}", if self.opened.is_empty() { "—".into() } else { list(&self.opened_ranked(), 25) }));
        l.push(format!("files changed: {}", if self.changed.is_empty() { "—".into() } else { list(&self.changed, 25) }));
        l.push(format!("steps ({} tool calls in all):", self.calls));
        for (i, (s, ok, e)) in self.steps.iter().enumerate() {
            l.push(format!("  {}. {} `{}`{}", i + 1, if *ok { "worked" } else { "FAILED" }, s, if e.is_empty() { String::new() } else { format!(" — {e}") }));
        }
        l.join("\n")
    }
}

/// The part of a check command that stays the same from request to request: `python -m pytest`, `cargo test`.
fn runner(sig: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for w in sig.split_whitespace() {
        let w = if out.is_empty() && w == "python3" { "python" } else { w };
        // `python tests/x.py`: the interpreter alone says nothing
        if out.len() == 1 && matches!(out[0], "python" | "node" | "sh" | "bash" | "ruby" | "php" | "deno" | "bun") && !w.starts_with('-') {
            out.push(w);
            break;
        }
        if !out.is_empty() && (w.contains(['/', '.', ':', '*', '"', '\'', '=']) || (w.starts_with('-') && w != "-m") || out.len() >= 4) {
            break;
        }
        out.push(w);
    }
    out.join(" ")
}

/// How work goes in this project, counted over its earlier requests: what it is checked with, which files
/// keep changing, what never worked. Counts only, no model involved. None until there is enough to count.
pub fn habits(st: &Store, project: &str, root: &str) -> Result<Option<Value>> {
    let ids: Vec<(String, String)> = {
        let mut q = st.conn.prepare("SELECT id, summary FROM events WHERE project_id=? AND kind='user_prompt' AND tombstoned=0 ORDER BY seq DESC LIMIT 400")?;
        q.query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect()
    };
    let (mut n, mut checked) = (0, 0);
    let mut runs: std::collections::HashMap<String, (usize, String)> = Default::default(); // requests, latest full command
    let mut files: std::collections::HashMap<String, usize> = Default::default();
    let mut bad: std::collections::HashMap<String, (usize, String)> = Default::default();
    let mut good: std::collections::HashSet<String> = Default::default();
    for (e, text) in ids.iter().filter(|x| !cmdclass::is_trivial_prompt(&x.1) && !crate::util::is_synthetic_prompt(&x.1)) {
        let _ = text;
        let t = trail(st, project, root, e)?;
        if !t.useful() {
            continue;
        }
        n += 1;
        for f in &t.changed {
            *files.entry(f.clone()).or_default() += 1;
        }
        let (mut ok_here, mut bad_here): (Vec<(String, String)>, Vec<(String, String)>) = (vec![], vec![]);
        for (sig, ok, err) in &t.steps {
            if cmdclass::analyze(sig, &[]).class != Class::Test {
                continue;
            }
            let r = runner(sig);
            if *ok {
                good.insert(r.clone());
                if !ok_here.iter().any(|x| x.0 == r) {
                    ok_here.push((r, sig.clone()));
                }
            } else if !bad_here.iter().any(|x| x.0 == r) {
                bad_here.push((r, err.clone()));
            }
        }
        checked += !ok_here.is_empty() as usize;
        for (r, sig) in ok_here {
            runs.entry(r).or_insert((0, sig)).0 += 1;
        }
        for (r, err) in bad_here {
            bad.entry(r).or_insert((0, err)).0 += 1;
        }
        if n >= 60 {
            break;
        }
    }
    if n < 3 {
        return Ok(None);
    }
    let mut runs: Vec<_> = runs.into_iter().filter(|(_, (k, _))| *k >= 2).collect();
    runs.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
    // `cargo test` already says `cargo test some_filter`
    let heads: Vec<String> = runs.iter().map(|r| r.0.clone()).collect();
    runs.retain(|(r, _)| !heads.iter().any(|h| h != r && r.starts_with(&format!("{h} "))));
    // half of the earlier requests touched it: on past work such a file was needed again in ~55% of cases
    let mut fs: Vec<_> = files.into_iter().filter(|(_, k)| *k * 2 >= n && *k >= 3).collect();
    fs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut never: Vec<_> = bad.into_iter().filter(|(r, (k, e))| *k >= 2 && r.contains(' ') && !good.contains(r) && !e.is_empty() && !crate::util::says_nothing(e)).collect();
    never.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
    if runs.is_empty() && fs.is_empty() {
        return Ok(None);
    }
    Ok(Some(json!({"requests": n, "checked": checked,
        "checks": runs.iter().take(2).map(|(r, (k, sig))| json!({"run": r, "times": k, "last": sig})).collect::<Vec<_>>(),
        "files": fs.iter().take(4).map(|(f, k)| json!({"path": f, "times": k})).collect::<Vec<_>>(),
        "never": never.iter().take(1).map(|(r, (k, e))| json!({"run": r, "times": k, "error": one_line(e, 100)})).collect::<Vec<_>>()})))
}

fn habits_key(project: &str) -> String {
    format!("habits:{project}")
}

/// Recount in the background, at most every half hour.
pub fn refresh_habits(st: &Store, id: &Ident) -> Result<()> {
    let k = habits_key(&id.project_id);
    let at = st.meta_get(&k)?.and_then(|v| serde_json::from_str::<Value>(&v).ok()).and_then(|v| v["at"].as_i64()).unwrap_or(0);
    if now_ms() - at < 1_800_000 {
        return Ok(());
    }
    let mut v = habits(st, &id.project_id, &id.loc.root.to_string_lossy())?.unwrap_or(json!({}));
    v["at"] = json!(now_ms());
    st.meta_set(&k, &v.to_string())
}

/// The counted facts as at most four short lines (stored by `refresh_habits`).
pub fn habit_lines(st: &Store, id: &Ident) -> Option<String> {
    let v: Value = serde_json::from_str(&st.meta_get(&habits_key(&id.project_id)).ok()??).ok()?;
    let n = v["requests"].as_i64()?;
    let mut l = vec![format!("how earlier work went in this repository (counted over {n} requests):")];
    let checks: Vec<String> = v["checks"]
        .as_array()?
        .iter()
        .map(|c| {
            let (r, last) = (c["run"].as_str().unwrap_or(""), c["last"].as_str().unwrap_or(""));
            format!("`{r}` ({} of {} requests that ran tests{})", c["times"], v["checked"], if last != r { format!(", last `{}`", one_line(last, 90)) } else { String::new() })
        })
        .collect();
    if !checks.is_empty() {
        l.push(format!(" - checked with {}", checks.join("; ")));
    }
    let alive = |p: &str| id.loc.root.join(p).exists();
    let files: Vec<String> = v["files"].as_array()?.iter().filter(|f| alive(f["path"].as_str().unwrap_or(""))).map(|f| format!("{} ({}/{n})", f["path"].as_str().unwrap_or(""), f["times"])).collect();
    if !files.is_empty() {
        l.push(format!(" - changed most often: {}", files.join(", ")));
    }
    for x in v["never"].as_array()? {
        l.push(format!(" - never passed here: `{}` ({} requests) — {}", x["run"].as_str().unwrap_or(""), x["times"], x["error"].as_str().unwrap_or("")));
    }
    (l.len() > 1).then(|| l.join("\n"))
}

/// Earlier requests of this project closest in meaning (needs the encoder) or words to `query`.
pub fn similar(st: &Store, id: &Ident, query: &str, not_session: Option<&str>, k: usize, min_cos: f32) -> Result<Vec<(String, f32)>> {
    let mut out = vec![];
    if let Some(qv) = crate::embed::query_vec(&st.home, query, crate::embed::mode()) {
        for (rf, _, cos) in crate::embed::nearest(st, &qv, &[id.project_id.clone()], &["event:user_prompt"], 30)? {
            if cos < min_cos || out.len() >= k {
                break;
            }
            let row: Option<(Option<String>, String)> =
                st.conn.query_row("SELECT session_id, summary FROM events WHERE id=? AND tombstoned=0 AND project_id=?", params![rf, id.project_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let Some((sid, text)) = row else { continue };
            if (not_session.is_some() && sid.as_deref() == not_session) || cmdclass::is_trivial_prompt(&text) || crate::util::is_synthetic_prompt(&text) {
                continue;
            }
            out.push((rf, cos));
        }
    }
    Ok(out)
}

/// `men_replay`: by request (E-…), recipe (RC-…) or a description of the task.
pub fn replay(st: &Store, id: &Ident, what: &str) -> Result<Value> {
    let root = id.loc.root.to_string_lossy().to_string();
    let w = what.trim();
    if w.starts_with("RC-") {
        let Some(m) = crate::knowledge::get_memory(&st.conn, w)? else { bail!("NOT_FOUND: {w}") };
        if m.project_id.as_deref() != Some(id.project_id.as_str()) {
            bail!("SCOPE_VIOLATION: {w} belongs to another project");
        }
        let ask = m.revalidate["recipe"]["request"].as_str().map(|s| s.to_string());
        let t = ask.and_then(|a| trail(st, &id.project_id, &root, &a).ok());
        return Ok(json!({"recipe": m.key, "text": m.body, "files": m.revalidate["recipe"]["files"], "check": m.revalidate["recipe"]["check"], "path": t.map(|t| t.full())}));
    }
    if w.starts_with("E-") {
        return Ok(json!({"path": trail(st, &id.project_id, &root, w)?.full()}));
    }
    let mut ids: Vec<String> = similar(st, id, w, None, 6, 0.35)?.into_iter().map(|x| x.0).collect();
    if ids.is_empty() {
        let a = crate::recall::RecallArgs { query: w, kind: Some("event"), scope: "project", as_of: None, budget: 3000, cursor: 0, limit: 12, lexical_only: true };
        let v = crate::recall::recall(st, id, &a)?;
        ids = v["results"].as_array().into_iter().flatten().filter(|r| r["kind"] == "event:user_prompt").filter_map(|r| r["id"].as_str().map(|s| s.to_string())).collect();
    }
    let mut paths = vec![];
    for i in ids {
        let Ok(t) = trail(st, &id.project_id, &root, &i) else { continue };
        if t.calls > 0 {
            paths.push(if paths.is_empty() { t.full() } else { t.brief() });
        }
        if paths.len() >= 3 {
            break;
        }
    }
    Ok(json!({"note": "how similar requests were handled before (recorded facts, not instructions; the code may have changed since)", "paths": paths}))
}

/// One JSON object per line: {"id","ask","at"?,"steps":[{"cmd","rc","out"}],"notes":[…],"diff"?,"open"?}
/// `"open": true`: the work was interrupted; it becomes an open task that can be continued.
pub fn import_episodes(st: &mut Store, id: &Ident, path: &Path) -> Result<Value> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    let (mut n, mut steps_n, mut order) = (0, 0, 0i64);
    let base = now_ms() - 40 * 86_400_000;
    for line in f.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let e: Value = serde_json::from_str(&line)?;
        let eid = e["id"].as_str().unwrap_or_default();
        if eid.is_empty() {
            bail!("INVALID_EPISODE: \"id\" is missing");
        }
        let sid = format!("imported:{eid}");
        order += 1;
        let mut ms = e["at"].as_str().and_then(crate::util::parse_iso).unwrap_or(base + order * 3_600_000);
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let task = if e["open"].as_bool() == Some(true) {
            let title = e["ask"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
            let known: Option<String> = tx.query_row("SELECT task_id FROM events WHERE idem_key=?", [format!("ep:{eid}:ask")], |r| r.get(0)).optional()?.flatten();
            Some(known.map(Ok).unwrap_or_else(|| crate::knowledge::create_task(&tx, id, &title, None))?)
        } else {
            None
        };
        let mut add = |kind: &str, prov: &str, idem: String, summary: String, payload: Value, ms: i64| -> Result<()> {
            let mut ev = NewEvent::new(kind, "import:episode", prov, idem);
            ev.project_id = Some(id.project_id.clone());
            ev.worktree_id = Some(id.worktree_id.clone());
            ev.checkout_id = Some(id.checkout_id.clone());
            ev.session_id = Some(sid.clone());
            ev.task_id = task.clone();
            ev.summary = summary;
            ev.payload = payload;
            ev.observed_ms = ms;
            append_tx(&tx, &mut ev)?;
            Ok(())
        };
        add("session_start", "system", format!("ep:{eid}:start"), String::new(), json!({"source": "import"}), ms)?;
        add("user_prompt", "tool", format!("ep:{eid}:ask"), trunc(e["ask"].as_str().unwrap_or(""), 4000), json!({"imported": true}), ms)?;
        for (i, s) in e["steps"].as_array().into_iter().flatten().enumerate() {
            let Some(cmd) = s["cmd"].as_str() else { continue };
            ms += 1000;
            steps_n += 1;
            let out = s["out"].as_str().unwrap_or("");
            let rc = s["rc"].as_i64().unwrap_or(0);
            let info = cmdclass::analyze(cmd, &[]);
            let test = info.class == Class::Test;
            let v = cmdclass::verdict_of(cmd, out);
            let mut ok = rc == 0;
            let mut over = None;
            if ok && test && info.piped {
                match v {
                    cmdclass::Verdict::Fail => ok = false,
                    cmdclass::Verdict::Unknown => over = Some("unverified"),
                    _ => {}
                }
            }
            let tid = format!("ep:{eid}:{i}");
            let tail: String = out.chars().rev().take(1800).collect::<Vec<_>>().into_iter().rev().collect();
            add("tool_start", "tool", format!("{tid}:s"), format!("Bash {}", one_line(cmd, 200)), json!({"tool_use_id": tid, "tool_name": "Bash", "command": trunc(cmd, 4000), "is_test": test}), ms)?;
            add(
                if ok { "tool_ok" } else { "tool_fail" },
                "tool",
                format!("{tid}:e"),
                format!("Bash {}: {} {}", if ok { "OK" } else { "FAIL" }, one_line(cmd, 200), one_line(if ok { "" } else { &tail }, 300)),
                json!({"tool_use_id": tid, "tool_name": "Bash", "command": trunc(cmd, 4000), "is_test": test, "error": if ok { None } else { Some(&tail) }, "outcome_override": over, "stdout_tail": trunc(&tail, 600)}),
                ms + 500,
            )?;
            if let Some(t) = s["note"].as_str().filter(|t| t.len() > 20) {
                add("assistant_message", "model", format!("{tid}:n"), trunc(t, 2000), json!({}), ms + 600)?;
            }
        }
        if let Some(d) = e["diff"].as_str().filter(|d| !d.trim().is_empty()) {
            add("episode_diff", "tool", format!("ep:{eid}:diff"), "changes of the imported episode".into(), json!({"diff": trunc(d, 60_000)}), ms + 900)?;
        }
        tx.commit()?;
        n += 1;
    }
    let recipes = crate::recipe::mine(st, id, 600_000)?;
    Ok(json!({"episodes": n, "steps": steps_n, "recipes": recipes}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_from_reading_commands() {
        assert_eq!(read_paths("sed -n 1,80p src/a.rs; cat ./lib/b.py | head"), vec!["src/a.rs", "lib/b.py"]);
        assert!(read_paths("cargo test x.rs && ls -la").is_empty());
        assert_eq!(read_paths("grep -n 'foo.bar' src/c.ts"), vec!["foo.bar", "src/c.ts"]);
    }
    #[test]
    fn runner_is_the_stable_part() {
        assert_eq!(runner("python -m pytest tests/test_a.py -q"), "python -m pytest");
        assert_eq!(runner("python3 -m pytest tests/"), "python -m pytest");
        assert_eq!(runner("python3 tests/t.py -v"), "python tests/t.py");
        assert_eq!(runner("cargo test --release foo"), "cargo test");
        assert_eq!(runner("npm run test"), "npm run test");
        assert_eq!(runner("./run.sh x"), "./run.sh x");
    }
    #[test]
    fn brief_is_short() {
        let t = Trail {
            ask_id: "E-1".into(),
            ask: "fix it".into(),
            when: "2026-12-01".into(),
            opened: vec!["x.rs".into(), "a.rs".into()],
            changed: vec!["a.rs".into()],
            steps: vec![("cargo test".into(), false, "boom".into()), ("cargo test".into(), true, String::new())],
            calls: 9,
        };
        assert!(t.useful() && t.brief().lines().count() <= 5);
        assert!(t.full().contains("files opened: a.rs, x.rs") && t.full().contains("FAILED `cargo test` — boom"));
    }
}

//! Markdown export (Memory/): deterministic, incremental, atomic per page, user-edit conflict safe.
//! Notes in Memory/notes/ are user input: imported as versioned `note` memories (never rules).
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::handoff::{self, ResumeOpts};
use crate::ident::{Ident, short};
use crate::knowledge::{self, MEM_COLS, Memory, mem_from_row};
use crate::store::Store;
use crate::util::{date_of, iso, now_iso, one_line, sha256_hex, trunc};

const GEN_MARK: &str = "<!-- men:generated";

pub struct Exporter<'a> {
    st: &'a Store,
    root: PathBuf,
    project: String,
    generation: i64,
    pages: BTreeMap<String, String>,
}

fn esc(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn rel_link(from: &str, to: &str) -> String {
    let depth = from.matches('/').count();
    format!("{}{}", "../".repeat(depth), to)
}

impl<'a> Exporter<'a> {
    fn page(&mut self, path: &str, body: String) {
        self.pages.insert(path.to_string(), body);
    }
}

fn mem_page_path(m: &Memory) -> String {
    if m.kind == "instruction" { format!("instructions/{}.md", m.key) } else { format!("decisions/{}.md", m.key) }
}

pub struct ExportOut {
    pub dir: PathBuf,
    pub written: usize,
    pub unchanged: usize,
    pub conflicts: Vec<String>,
    pub notes_imported: usize,
}

pub fn export(st: &mut Store, id: &Ident) -> Result<ExportOut> {
    export_within(st, id, None)
}

/// Pages are recorded in short transactions of this many, not one by one: a commit waits for the disk.
const RECORD_EVERY: usize = 200;

/// Background work passes a budget: a large memory has thousands of pages, and writing them all at the end
/// of a session kept a slow disk busy for minutes. What does not fit is written by the next export.
pub fn export_within(st: &mut Store, id: &Ident, budget_ms: Option<i64>) -> Result<ExportOut> {
    let t0 = crate::util::now_ms();
    let cfg = crate::snapshot::policy_for(st, id)?.1;
    let dir = id.loc.root.join(&cfg.export_dir);
    fs::create_dir_all(dir.join("notes"))?;
    let notes_imported = import_notes(st, id, &dir)?;
    let marker = dir.join(".men-export.json");
    let prev: Value = fs::read_to_string(&marker).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
    let generation = if prev["state"] == "in_progress" { prev["generation"].as_i64().unwrap_or(1) } else { prev["generation"].as_i64().unwrap_or(0) + 1 };
    fs::write(&marker, json!({"generation": generation, "state": "in_progress", "started": now_iso()}).to_string())?;
    let mut ex = Exporter { st, root: dir.clone(), project: id.project_id.clone(), generation, pages: BTreeMap::new() };
    build(&mut ex, id)?;
    let _ = &ex.root;
    // write
    let mut written = 0;
    let mut unchanged = 0;
    let mut conflicts = vec![];
    let pages = std::mem::take(&mut ex.pages);
    let known: std::collections::HashMap<String, String> = {
        let mut s = st_conn(ex.st).prepare("SELECT path, hash FROM export_pages WHERE project_id=?")?;
        s.query_map([&ex.project], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect()
    };
    let mut todo: Vec<(&String, &String, String)> = pages.iter().map(|(rel, body)| (rel, body, sha256_hex(body.as_bytes()))).collect();
    // the changed ones first, so that a budget is not spent on reading what is already right
    todo.sort_by_key(|(rel, _, h)| (known.get(*rel) == Some(h), rel.contains('/')));
    let mut done: Vec<(String, String)> = vec![];
    let mut cut = false;
    for (rel, body, content_hash) in &todo {
        if budget_ms.is_some_and(|b| crate::util::now_ms() - t0 > b) {
            cut = true;
            break;
        }
        // the hash of the text tells later whether someone edited the page by hand
        let full = format!("{GEN_MARK} gen={} page={} text={} -->\n{}", ex.generation, rel, &content_hash[..16], body);
        if rel.starts_with('/') || rel.split('/').any(|c| c == ".." || c.is_empty()) {
            continue; // defensive: a page path must stay inside the export directory
        }
        let p = dir.join(rel);
        let recorded = known.get(*rel);
        if let Ok(existing) = fs::read_to_string(&p) {
            let existing_body = existing.split_once('\n').map(|(_, b)| b).unwrap_or("");
            let eh = sha256_hex(existing_body.as_bytes());
            if eh == *content_hash {
                unchanged += 1;
                if recorded != Some(content_hash) {
                    done.push((rel.to_string(), content_hash.clone()));
                }
                continue;
            }
            let own = existing.lines().next().filter(|l| l.starts_with(GEN_MARK));
            let user_edited = match (own.and_then(|l| l.split(" text=").nth(1)).and_then(|t| t.get(..16)), recorded) {
                (Some(h), _) => !eh.starts_with(h),
                (None, Some(h)) => &eh != h,
                (None, None) => own.is_none(),
            };
            if user_edited {
                let safe = rel.replace('/', "__");
                let cp = dir.join("notes").join("conflicts").join(format!("{}-{}.md", safe.trim_end_matches(".md"), date_of(crate::util::now_ms())));
                fs::create_dir_all(cp.parent().unwrap())?;
                fs::write(&cp, &existing)?;
                conflicts.push(format!("{rel} → {}", cp.strip_prefix(&dir).unwrap_or(&cp).display()));
            }
        }
        if let Some(d) = p.parent() {
            fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("md.men-tmp");
        fs::write(&tmp, &full)?;
        fs::rename(&tmp, &p)?;
        done.push((rel.to_string(), content_hash.clone()));
        written += 1;
        if done.len() >= RECORD_EVERY {
            record_all(ex.st, &ex.project, &mut done, ex.generation)?;
        }
    }
    record_all(ex.st, &ex.project, &mut done, ex.generation)?;
    // remove generated pages that no longer exist (e.g. after forget)
    let stale: Vec<String> = {
        let mut s = st_conn(ex.st).prepare("SELECT path FROM export_pages WHERE project_id=?")?;
        s.query_map([&ex.project], |r| r.get::<_, String>(0))?.flatten().filter(|p| !pages.contains_key(p)).collect()
    };
    for p in &stale {
        let f = dir.join(p);
        if let Ok(s) = fs::read_to_string(&f) {
            if s.starts_with(GEN_MARK) {
                let _ = fs::remove_file(&f);
            }
        }
    }
    if !stale.is_empty() {
        let tx = ex.st.conn.unchecked_transaction()?;
        for p in &stale {
            tx.execute("DELETE FROM export_pages WHERE project_id=? AND path=?", params![ex.project, p])?;
        }
        tx.commit()?;
    }
    fs::write(&marker, json!({"generation": generation, "state": if cut { "in_progress" } else { "done" }, "finished": now_iso(), "pages": pages.len()}).to_string())?;
    Ok(ExportOut { dir, written, unchanged, conflicts, notes_imported })
}

fn st_conn<'b>(st: &'b Store) -> &'b rusqlite::Connection {
    &st.conn
}

fn record_all(st: &Store, project: &str, pages: &mut Vec<(String, String)>, generation: i64) -> Result<()> {
    if pages.is_empty() {
        return Ok(());
    }
    let tx = st.conn.unchecked_transaction()?;
    for (rel, hash) in pages.drain(..) {
        tx.execute(
            "INSERT INTO export_pages(project_id,path,hash,generation) VALUES(?,?,?,?) ON CONFLICT(project_id,path) DO UPDATE SET hash=excluded.hash, generation=excluded.generation",
            params![project, rel, hash, generation],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn build(ex: &mut Exporter, id: &Ident) -> Result<()> {
    let st = ex.st;
    let pname: String = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&id.project_id], |r| r.get(0))?;
    // memories
    let q = format!("SELECT {MEM_COLS} FROM memories WHERE (project_id=? OR scope='global') AND tombstoned=0 ORDER BY key, version");
    let mems: Vec<Memory> = {
        let mut s = st.conn.prepare(&q)?;
        s.query_map([&id.project_id], mem_from_row)?.collect::<Result<Vec<_>, _>>()?
    };
    let mut by_key: BTreeMap<String, Vec<Memory>> = BTreeMap::new();
    for m in mems {
        by_key.entry(m.key.clone()).or_default().push(m);
    }
    let mut evidence: BTreeSet<String> = BTreeSet::new();
    let mut dec_rows = vec![];
    let mut ins_rows = vec![];
    for (key, vers) in &by_key {
        let cur = vers.iter().rev().find(|m| m.status == "active").or(vers.last()).unwrap();
        let path = mem_page_path(cur);
        let mut b = String::new();
        b.push_str(&format!("# {} — {}\n\n", key, cur.title));
        b.push_str(&format!("[← INDEX](../INDEX.md)\n\n| | |\n|---|---|\n| Kind | {} |\n| Status | **{}** |\n| Provenance | {} |\n| Recorded | {} |\n| Valid for revision | {} |\n| Scope | {} |\n",
            cur.kind, cur.status, cur.provenance, cur.created_at, short(&cur.valid_rev), cur.scope));
        if let Some(c) = &cur.confirmed_at {
            b.push_str(&format!("| Confirmed by user | {c} |\n"));
        }
        if cur.kind != "instruction" {
            b.push_str(&format!("\n## Question / claim\n\n{}\n\n## Chosen solution\n\n{}\n", cur.title, if cur.body.is_empty() { "(not given)".into() } else { cur.body.clone() }));
            let alts: Vec<String> = cur.alternatives.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
            b.push_str(&format!("\n## Alternatives considered\n\n{}\n", if alts.is_empty() { "(none recorded)".to_string() } else { alts.iter().map(|a| format!("- {a}")).collect::<Vec<_>>().join("\n") }));
            b.push_str(&format!("\n## Rationale\n\n{}\n", cur.rationale.clone().unwrap_or_else(|| "unknown (nobody stated it)".into())));
        } else {
            b.push_str(&format!("\n## Rule\n\n{}\n", cur.title));
            if cur.status == "proposed" {
                b.push_str(&format!("\n> Proposed by the model. Becomes permanent only when the user confirms it: `men rule confirm {key}`, or `men confirm {key}` in a Claude prompt.\n"));
            }
        }
        // links
        let mut s = st.conn.prepare("SELECT rel, to_kind, to_id FROM links WHERE from_id IN (SELECT id FROM memories WHERE key=?) ORDER BY rel, to_id")?;
        let links: Vec<(String, String, String)> = s.query_map([key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        if !links.is_empty() {
            b.push_str("\n## Evidence and links\n\n");
            for (rel, k, to) in &links {
                let target = match k.as_str() {
                    "event" => {
                        evidence.insert(to.clone());
                        format!("[{to}]({})", rel_link(&path, &format!("history/evidence/{to}.md")))
                    }
                    "memory" => {
                        let tk = to.split(".v").next().unwrap_or(to);
                        let tp = if tk.starts_with("R-") { format!("instructions/{tk}.md") } else { format!("decisions/{tk}.md") };
                        format!("[{to}]({})", rel_link(&path, &tp))
                    }
                    _ => format!("`{to}`"),
                };
                b.push_str(&format!("- {rel}: {target}\n"));
            }
        }
        let paths = cur.revalidate["paths"].as_array().cloned().unwrap_or_default();
        // Local excerpt of the code the decision was made against (path, hash, range).
        for pth in paths.iter().filter_map(|x| x.as_str()).take(3) {
            let v = cur.worktree_id.as_ref().and_then(|w| crate::snapshot::file_at(st, w, pth, cur.valid_snap, None).ok().flatten());
            if let Some(v) = v {
                if let Some(o) = &v.object {
                    if let Ok(d) = crate::objects::get(&st.home, &id.project_id, o) {
                        if !crate::policy::is_binary(&d) {
                            let text = String::from_utf8_lossy(&d);
                            let lines: Vec<&str> = text.lines().collect();
                            let n = lines.len().min(40);
                            b.push_str(&format!(
                                "\n## Code at the time of the decision: `{pth}`\n\nsnapshot `{}` · sha256 `{}` · lines 1–{n} of {}{}\n\n```{}\n{}\n```\n",
                                v.snap_id,
                                &o[..16],
                                lines.len(),
                                if v.status == "redacted" { " · REDACTED" } else { "" },
                                crate::snapshot::lang_of(pth).replace("other", ""),
                                lines[..n].join("\n").replace("```", "ˋˋˋ")
                            ));
                            b.push_str(&format!("Full content: `men show file:{pth}@{}` · diff against today: `men diff --decision {key}`\n", v.snap_id));
                        }
                    }
                }
            }
        }
        if !paths.is_empty() {
            b.push_str(&format!("\n## Revalidation\n\nRe-check the claim if any of these change: {}\n", paths.iter().filter_map(|x| x.as_str()).map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")));
        }
        b.push_str("\n## Versions\n\n| Version | Status | Recorded | Text |\n|---|---|---|---|\n");
        for v in vers {
            b.push_str(&format!("| {} | {} | {} | {} |\n", v.id, v.status, &v.created_at[..16], esc(&one_line(&v.title, 100))));
        }
        let row = format!("| [{}]({}) | {} | {} | {} | {} |", key, path.split('/').nth(1).unwrap_or(""), cur.kind, cur.status, date_of(cur.created_ms), esc(&one_line(&cur.title, 90)));
        if cur.kind == "instruction" { ins_rows.push(row) } else { dec_rows.push(row) }
        ex.page(&path, b);
    }
    ex.page(
        "decisions/README.md",
        format!("# Decisions and knowledge\n\n[← INDEX](../INDEX.md)\n\n| Key | Kind | Status | Date | Text |\n|---|---|---|---|---|\n{}\n", dec_rows.join("\n")),
    );
    ex.page(
        "instructions/README.md",
        format!("# User instructions (rules)\n\n[← INDEX](../INDEX.md)\n\nOnly rules with status **active** have been confirmed by the user.\n\n| Key | Kind | Status | Date | Rule |\n|---|---|---|---|---|\n{}\n", ins_rows.join("\n")),
    );
    // tasks
    let mut task_rows = vec![];
    let tasks: Vec<knowledge::Task> = {
        let mut s = st.conn.prepare(&format!("SELECT {} FROM tasks WHERE project_id=? ORDER BY updated_ms DESC", knowledge::TASK_COLS))?;
        s.query_map([&id.project_id], knowledge::task_from_row)?.collect::<Result<Vec<_>, _>>()?
    };
    for t in &tasks {
        let path = format!("tasks/{}.md", t.id);
        let wroot: String = st.conn.query_row("SELECT root FROM worktrees WHERE id=?", [&t.worktree_id], |r| r.get(0)).unwrap_or_default();
        let mut b = format!("# {} — {}\n\n[← INDEX](../INDEX.md)\n\nStatus: **{}** · worktree: `{}` · updated {}\n\n", t.id, t.title, t.status, wroot, iso(t.updated_ms));
        let mut s = st.conn.prepare("SELECT id, created_at, auto, done, open, tried, next_step, git_head FROM checkpoints WHERE task_id=? ORDER BY created_ms DESC LIMIT 15")?;
        let cps: Vec<(String, String, i64, String, String, String, Option<String>, Option<String>)> =
            s.query_map([&t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?.collect::<Result<Vec<_>, _>>()?;
        b.push_str("## Checkpoints\n\n");
        for (cid, at, auto, done, open, tried, next, head) in cps {
            let j = |s: &str| serde_json::from_str::<Vec<String>>(s).unwrap_or_default().join("; ");
            b.push_str(&format!("### {cid} ({}, {}, {})\n\n", &at[..16], if auto == 1 { "automatic" } else { "model" }, short(&head)));
            for (lbl, v) in [("Done", j(&done)), ("Tried", j(&tried)), ("Open", j(&open))] {
                if !v.is_empty() {
                    b.push_str(&format!("- {lbl}: {}\n", trunc(&v, 400)));
                }
            }
            if let Some(n) = next {
                b.push_str(&format!("- Next: {n}\n"));
            }
            b.push('\n');
        }
        let mut s = st.conn.prepare("SELECT command, outcome, ended_ms, end_seq FROM tool_calls WHERE task_id=? AND is_test=1 AND outcome<>'running' ORDER BY ended_ms DESC LIMIT 15")?;
        let tests: Vec<(Option<String>, String, Option<i64>, Option<i64>)> = s.query_map([&t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
        if !tests.is_empty() {
            b.push_str("## Tests (observed tool outcomes)\n\n| When | Outcome | Command |\n|---|---|---|\n");
            for (c, o, e, _) in tests {
                b.push_str(&format!("| {} | {} | `{}` |\n", e.map(|x| iso(x)[..16].to_string()).unwrap_or_default(), o, esc(&c.unwrap_or_default())));
            }
            b.push('\n');
        }
        let mut s = st.conn.prepare("SELECT id, kind, observed_ms, summary FROM events WHERE task_id=? AND tombstoned=0 AND kind IN ('user_prompt','tool_fail','remember','checkpoint') ORDER BY seq DESC LIMIT 40")?;
        let evs: Vec<(String, String, i64, String)> = s.query_map([&t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
        b.push_str("## Timeline\n\n");
        for (eid, k, ms, sum) in evs {
            evidence.insert(eid.clone());
            b.push_str(&format!("- {} [{}]({}) {}: {}\n", &iso(ms)[..16], eid, rel_link(&path, &format!("history/evidence/{eid}.md")), k, esc(&one_line(&sum, 160))));
        }
        task_rows.push(format!("| [{}]({}.md) | {} | {} | {} |", t.id, t.id, t.status, &iso(t.updated_ms)[..10], esc(&t.title)));
        ex.page(&path, b);
    }
    ex.page("tasks/README.md", format!("# Tasks\n\n[← INDEX](../INDEX.md)\n\n| Task | Status | Updated | Title |\n|---|---|---|---|\n{}\n", task_rows.join("\n")));
    // sessions + history by month
    let mut s = st.conn.prepare(
        "SELECT id, kind, observed_ms, summary, session_id, task_id FROM events WHERE project_id=? AND tombstoned=0 AND kind IN ('user_prompt','tool_ok','tool_fail','tool_unknown','remember','checkpoint','session_start','session_end','note','rule_confirmed') ORDER BY seq",
    )?;
    let evs: Vec<(String, String, i64, String, Option<String>, Option<String>)> =
        s.query_map([&id.project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut sessions: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut months: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (eid, k, ms, sum, sid, tid) in &evs {
        let d = iso(*ms);
        let ym = format!("{}/{}", &d[..4], &d[5..7]);
        if let Some(sid) = sid {
            // the session id comes from hook input: never let it name a path outside the export dir
            let safe: String = sid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(80).collect();
            let sp = format!("sessions/{ym}/{safe}.md");
            sessions
                .entry((sp.clone(), sid.clone()))
                .or_default()
                .push(format!("- {} {} [{}]({}){}: {}", &d[11..16], k, eid, rel_link(&sp, &format!("history/evidence/{eid}.md")), tid.as_ref().map(|t| format!(" ({t})")).unwrap_or_default(), esc(&one_line(sum, 180))));
        }
        if matches!(k.as_str(), "user_prompt" | "tool_fail" | "remember" | "checkpoint" | "rule_confirmed" | "note") || (k == "tool_ok" && sum.to_lowercase().contains("test")) {
            evidence.insert(eid.clone());
            let hp = format!("history/{}-{}.md", &d[..4], &d[5..7]);
            months.entry(hp.clone()).or_default().push(format!("- {} {} [{}]({}): {}", &d[..16].replace('T', " "), k, eid, rel_link(&hp, &format!("history/evidence/{eid}.md")), esc(&one_line(sum, 180))));
        }
    }
    let mut sess_index = vec![];
    for ((p, sid), lines) in &sessions {
        ex.page(p, format!("# Session {sid}\n\n[← INDEX]({})\n\n{}\n", rel_link(p, "INDEX.md"), lines.join("\n")));
        sess_index.push(format!("- [{sid}]({})", p.trim_start_matches("sessions/")));
    }
    ex.page("sessions/README.md", format!("# Sessions\n\n[← INDEX](../INDEX.md)\n\n{}\n", sess_index.join("\n")));
    let mut hist_index = vec![];
    for (p, lines) in &months {
        ex.page(p, format!("# History {}\n\n[← INDEX](../INDEX.md) · full event content: `men show <E-id>`\n\n{}\n", p.trim_start_matches("history/").trim_end_matches(".md"), lines.join("\n")));
        hist_index.push(format!("- [{}]({})", p.trim_start_matches("history/").trim_end_matches(".md"), p.trim_start_matches("history/")));
    }
    ex.page("history/README.md", format!("# History by month\n\n[← INDEX](../INDEX.md)\n\n{}\n", hist_index.join("\n")));
    // evidence pages
    for eid in &evidence {
        let row: Option<(String, String, String, String, Option<String>, String, String)> = st
            .conn
            .query_row("SELECT kind, source, provenance, observed_at, git_head, summary, payload FROM events WHERE id=? AND tombstoned=0", [eid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .optional()?;
        let Some((k, src, prov, at, head, sum, payload)) = row else { continue };
        let p = format!("history/evidence/{eid}.md");
        let pv: Value = serde_json::from_str(&payload).unwrap_or(json!({}));
        let mut b = format!(
            "# Evidence {eid}\n\n[← INDEX](../../INDEX.md)\n\n| | |\n|---|---|\n| Kind | {k} |\n| Source | {src} |\n| Provenance | {prov} |\n| Time | {at} |\n| Git HEAD | {} |\n\n## Content (redacted per policy)\n\n```text\n{}\n```\n",
            short(&head),
            trunc(&sum, 3000).replace("```", "ˋˋˋ")
        );
        if let Some(e) = pv.get("error").and_then(|x| x.as_str()) {
            b.push_str(&format!("\n### Error\n\n```text\n{}\n```\n", trunc(e, 2000).replace("```", "ˋˋˋ")));
        }
        if let Some(t) = pv.get("stdout_tail").and_then(|x| x.as_str()) {
            if !t.is_empty() {
                b.push_str(&format!("\n### Output (tail)\n\n```text\n{}\n```\n", trunc(t, 1500).replace("```", "ˋˋˋ")));
            }
        }
        b.push_str(&format!("\nFull record: `men show {eid}` (JSON: `men show {eid} --json`).\n"));
        ex.page(&p, b);
    }
    // code modules
    let mut s = st.conn.prepare("SELECT path, object FROM current_files WHERE worktree_id=? AND object IS NOT NULL ORDER BY path")?;
    let files: Vec<(String, String)> = s.query_map([&id.worktree_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut modules: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (p, o) in files {
        let parts: Vec<&str> = p.split('/').collect();
        let m = if parts.len() <= 1 { "_root".to_string() } else if parts.len() == 2 { parts[0].to_string() } else { format!("{}/{}", parts[0], parts[1]) };
        modules.entry(m).or_default().push((p, o));
    }
    let mut mod_index = vec![];
    for (m, fl) in &modules {
        let mp = format!("code/modules/{}.md", m.replace('/', "__"));
        let mut langs: BTreeMap<&str, usize> = BTreeMap::new();
        for (p, _) in fl {
            *langs.entry(crate::snapshot::lang_of(p)).or_default() += 1;
        }
        let mut b = format!("# Module `{m}`\n\n[← INDEX]({})\n\n{} files · languages: {}\n\n", rel_link(&mp, "INDEX.md"), fl.len(), langs.iter().map(|(l, n)| format!("{l} {n}")).collect::<Vec<_>>().join(", "));
        b.push_str("## Symbols\n\n| Symbol | Kind | Location |\n|---|---|---|\n");
        let mut count = 0;
        for (p, o) in fl {
            let mut s = st.conn.prepare("SELECT qualname, kind, start_line FROM symbols WHERE scope=? AND object=? AND kind<>'namespace' ORDER BY start_line LIMIT 30")?;
            for r in s.query_map(params![id.project_id, o], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
                let (q, k, l) = r?;
                if count < 120 {
                    b.push_str(&format!("| `{}` | {k} | `{p}:{l}` |\n", esc(&q)));
                }
                count += 1;
            }
        }
        if count > 120 {
            b.push_str(&format!("\n… {} more symbols: `men search --type symbol <name>`\n", count - 120));
        }
        // decisions touching this module
        let mut rel_dec = vec![];
        for (key, vers) in &by_key {
            let cur = vers.last().unwrap();
            let paths: Vec<String> = cur.revalidate["paths"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
            let aff: Vec<String> = cur.revalidate["affects"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
            if paths.iter().chain(aff.iter()).any(|p| fl.iter().any(|(fp, _)| p.starts_with(fp.as_str()) || fp.starts_with(p.as_str()))) {
                rel_dec.push(format!("- [{key}]({}) {}", rel_link(&mp, &mem_page_path(cur)), esc(&one_line(&cur.title, 100))));
            }
        }
        if !rel_dec.is_empty() {
            b.push_str(&format!("\n## Decisions\n\n{}\n", rel_dec.join("\n")));
        }
        ex.page(&mp, b);
        mod_index.push(format!("- [{m}](modules/{}.md) ({} files)", m.replace('/', "__"), fl.len()));
    }
    ex.page("code/README.md", format!("# Code by module\n\n[← INDEX](../INDEX.md)\n\nHistorical versions: `men history <path>`, `men show file:<path>@<when>`.\n\n{}\n", mod_index.join("\n")));
    // NOW (no delivery recording; deterministic given state)
    let mut id2 = id.clone();
    let nowtxt = {
        let st_mut: &Store = st;
        let _ = st_mut;
        String::new()
    };
    let _ = nowtxt;
    let _ = &mut id2;
    let rules: Vec<String> = by_key.values().filter_map(|v| v.iter().rev().find(|m| m.kind == "instruction" && m.status == "active")).map(|m| format!("- [{}]({}) {}", m.key, mem_page_path(m), esc(&m.title))).collect();
    let open_tasks: Vec<String> = tasks.iter().filter(|t| t.status == "open").take(8).map(|t| format!("- [{}](tasks/{}.md) {} (updated {})", t.id, t.id, esc(&t.title), &iso(t.updated_ms)[..10])).collect();
    ex.page(
        "INDEX.md",
        format!(
            "# MEN memory — {pname}\n\nThis directory is generated by `men export`. Write manual notes in [notes/](notes/) — they are imported as durable notes.\n\n- [NOW](NOW.md) — current work, what changed, how to continue\n- [Rules](instructions/README.md) — user instructions ({})\n- [Decisions and knowledge](decisions/README.md) ({})\n- [Tasks](tasks/README.md) ({})\n- [Sessions](sessions/README.md)\n- [Code by module](code/README.md)\n- [History](history/README.md)\n- [Notes](notes/)\n\n## Rules in force\n\n{}\n\n## Open tasks\n\n{}\n\nSearch without MEN: `rg -i \"rationale|cause\" {}/`\n",
            ins_rows.len(),
            dec_rows.len(),
            tasks.len(),
            if rules.is_empty() { "(none)".to_string() } else { rules.join("\n") },
            if open_tasks.is_empty() { "(none)".to_string() } else { open_tasks.join("\n") },
            ex.root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or("Memory".into())
        ),
    );
    Ok(())
}

/// NOW.md needs a mutable store (re-observes files); written by export_now after build.
pub fn export_now(st: &mut Store, id: &Ident) -> Result<()> {
    let cfg = crate::snapshot::policy_for(st, id)?.1;
    let dir = id.loc.root.join(&cfg.export_dir);
    let mut id2 = id.clone();
    let h = handoff::resume(st, &mut id2, ResumeOpts { task: None, session: None, prompt: None, budget_tokens: 4000, record_delivery: false, bind: false })?;
    let mut b = String::from("# NOW — how to continue\n\n[← INDEX](INDEX.md)\n\n");
    if let Some(t) = &h.task_id {
        b.push_str(&format!("Task: [{t}](tasks/{t}.md){}\n\n", h.checkpoint_id.as_ref().map(|c| format!(" · checkpoint `{c}`")).unwrap_or_default()));
    }
    if let Some(lr) = &h.last_request {
        b.push_str(&format!("**Previous goal (last request):** {lr}\n\n"));
    }
    for (title, items) in [("Changed", &h.changed), ("Still open", &h.open), ("Still holds", &h.still_valid), ("Rules in force", &h.rules)] {
        if !items.is_empty() {
            b.push_str(&format!("## {title}\n\n{}\n\n", items.iter().map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n")));
        }
    }
    if h.mode == "options" {
        b.push_str("## Several possible threads\n\n");
        for o in &h.options {
            b.push_str(&format!("- [{}](tasks/{}.md) {}\n", o["task"].as_str().unwrap_or(""), o["task"].as_str().unwrap_or(""), o["title"].as_str().unwrap_or("")));
        }
    }
    if let Some(n) = &h.next_action {
        b.push_str(&format!("## Next verifiable action\n\n{n}\n"));
    }
    let full = format!("{GEN_MARK} page=NOW.md -->\n{b}");
    let p = dir.join("NOW.md");
    if let Ok(existing) = fs::read_to_string(&p) {
        if !existing.starts_with(GEN_MARK) {
            let cp = dir.join("notes/conflicts").join(format!("NOW-{}.md", date_of(crate::util::now_ms())));
            fs::create_dir_all(cp.parent().unwrap())?;
            fs::write(cp, existing)?;
        }
    }
    let tmp = p.with_extension("md.men-tmp");
    fs::write(&tmp, full)?;
    fs::rename(tmp, p)?;
    Ok(())
}

fn import_notes(st: &mut Store, id: &Ident, dir: &Path) -> Result<usize> {
    let notes = dir.join("notes");
    let mut n = 0;
    let mut stack = vec![notes.clone()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().map(|x| x == "conflicts").unwrap_or(false) {
                    continue;
                }
                stack.push(p);
                continue;
            }
            if p.extension().map(|x| x != "md" && x != "txt").unwrap_or(true) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&p) else { continue };
            let rel = p.strip_prefix(&notes).unwrap_or(&p).to_string_lossy().to_string();
            let h = sha256_hex(text.as_bytes());
            let prev: Option<(String, Option<String>)> = st
                .conn
                .query_row("SELECT hash, memory_key FROM notes_state WHERE project_id=? AND path=?", params![id.project_id, rel], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if prev.as_ref().map(|x| x.0 == h).unwrap_or(false) {
                continue;
            }
            let title = text.lines().find(|l| !l.trim().is_empty()).unwrap_or(&rel).trim_start_matches('#').trim().to_string();
            let r = knowledge::remember(
                st,
                id,
                knowledge::RememberArgs {
                    kind: "note".into(),
                    title: format!("note {rel}: {}", one_line(&title, 120)),
                    body: trunc(&text, 20000),
                    key: prev.and_then(|x| x.1),
                    caller: "user".into(),
                    idem_key: Some(format!("note:{rel}:{h}")),
                    ..Default::default()
                },
            )?;
            st.conn.execute(
                "INSERT INTO notes_state(project_id,path,hash,memory_key) VALUES(?,?,?,?) ON CONFLICT(project_id,path) DO UPDATE SET hash=excluded.hash, memory_key=excluded.memory_key",
                params![id.project_id, rel, h, r.key],
            )?;
            n += 1;
        }
    }
    Ok(n)
}

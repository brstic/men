//! Does a memory still hold? Before anything is put into the agent's context its conditions are checked
//! against the code as it is now: the files it is about, and the symbols it names. Three outcomes:
//! it holds, it changed (shown with what changed), or its subject is gone (not shown at all).
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::ident::Ident;
use crate::store::Store;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Holds,
    Changed(String),
    Gone(String),
}

/// `parse_frame()`, `Packet::len`, `src/a.rs#parse` — names written as code, not ordinary words.
pub fn named_symbols(text: &str) -> Vec<String> {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| regex::Regex::new(r"`([A-Za-z_][\w]*(?:(?:::|\.)[A-Za-z_]\w*)*)(?:\(\))?`|\b([A-Za-z_]\w{2,})\(\)").unwrap());
    let mut v: Vec<String> = vec![];
    for c in r.captures_iter(text) {
        let n = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
        let last = n.rsplit(['.', ':']).next().unwrap_or(n).to_string();
        // a single lowercase word in backticks is usually a command or a value, not a symbol
        let codey = n.contains("::") || last.contains('_') || last.chars().skip(1).any(|c| c.is_uppercase()) || c.get(2).is_some();
        if codey && last.len() > 2 && !v.contains(&last) {
            v.push(last);
        }
        if v.len() >= 4 {
            break;
        }
    }
    v
}

fn now_object(st: &Store, wt: &str, path: &str) -> Option<Option<String>> {
    st.conn
        .prepare_cached("SELECT object FROM current_files WHERE worktree_id=? AND path=? AND status<>'deleted'")
        .and_then(|mut q| q.query_row(params![wt, path], |r| r.get::<_, Option<String>>(0)).optional())
        .ok()
        .flatten()
}

fn object_then(st: &Store, wt: &str, path: &str, ms: i64) -> Option<String> {
    st.conn
        .prepare_cached("SELECT f.object FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq WHERE f.worktree_id=? AND f.path=? AND s.created_ms<=? AND f.object IS NOT NULL ORDER BY f.snap_seq DESC LIMIT 1")
        .and_then(|mut q| q.query_row(params![wt, path, ms], |r| r.get(0)).optional())
        .ok()
        .flatten()
}

fn symbol_hash(st: &Store, scope: &str, obj: &str, name: &str) -> Option<String> {
    st.conn
        .prepare_cached("SELECT body_hash FROM symbols WHERE scope=? AND object=? AND name=? LIMIT 1")
        .and_then(|mut q| q.query_row(params![scope, obj, name], |r| r.get::<_, Option<String>>(0)).optional())
        .ok()
        .flatten()
        .flatten()
}

fn diffstat(st: &Store, scope: &str, a: &str, b: &str) -> Option<(usize, usize)> {
    let get = |h: &str| crate::objects::get(&st.home, scope, h).ok().filter(|d| d.len() < 200_000);
    let (a, b) = (get(a)?, get(b)?);
    let (a, b) = (String::from_utf8_lossy(&a).to_string(), String::from_utf8_lossy(&b).to_string());
    let d = similar::TextDiff::configure().timeout(std::time::Duration::from_millis(5)).diff_lines(&a, &b);
    let mut n = (0, 0);
    for c in d.iter_all_changes() {
        match c.tag() {
            similar::ChangeTag::Insert => n.0 += 1,
            similar::ChangeTag::Delete => n.1 += 1,
            _ => {}
        }
    }
    Some(n)
}

/// Check one memory (row id `mid`) against the worktree as last observed.
pub fn check(st: &Store, id: &Ident, mid: &str) -> State {
    let row: Option<(String, String, String, String, i64, Option<String>)> = st
        .conn
        .prepare_cached("SELECT kind, title, body, revalidate, created_ms, project_id FROM memories WHERE id=?")
        .and_then(|mut q| q.query_row([mid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).optional())
        .ok()
        .flatten();
    let Some((kind, title, body, rv, ms, project)) = row else { return State::Holds };
    // rules and knowledge about the user do not depend on this project's code
    if project.as_deref() != Some(id.project_id.as_str()) || kind == "instruction" || kind == "preference" {
        return State::Holds;
    }
    let rv: Value = serde_json::from_str(&rv).unwrap_or(Value::Null);
    let paths: Vec<String> = rv["paths"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).take(6).collect()).unwrap_or_default();
    let recipe = rv.get("recipe").is_some();
    let mut known = 0;
    let mut gone: Vec<String> = vec![];
    let mut changed: Vec<(String, String, String)> = vec![];
    let mut same_syms = 0;
    let mut lost_syms: Vec<String> = vec![];
    let syms = named_symbols(&format!("{title}\n{body}"));
    for p in &paths {
        let then = object_then(st, &id.worktree_id, p, ms + 120_000);
        let now = now_object(st, &id.worktree_id, p);
        match (&then, &now) {
            (None, None) => continue, // never seen here: a wrong path in the note proves nothing
            (_, None) => {
                known += 1;
                gone.push(p.clone());
            }
            (Some(a), Some(Some(b))) if a != b => {
                known += 1;
                let mut named = false;
                for s in &syms {
                    let Some(h) = symbol_hash(st, &id.project_id, a, s) else { continue };
                    named = true;
                    match symbol_hash(st, &id.project_id, b, s) {
                        Some(h2) if h2 == h => same_syms += 1,
                        Some(_) => changed.push((format!("{s} in {p}"), a.clone(), b.clone())),
                        None => lost_syms.push(s.clone()),
                    }
                }
                if !named {
                    changed.push((p.clone(), a.clone(), b.clone()));
                }
            }
            _ => known += 1,
        }
    }
    if known > 0 && gone.len() == known {
        return State::Gone(format!("{} no longer exist{}", gone.join(", "), if gone.len() == 1 { "s" } else { "" }));
    }
    // everything it names was removed from those files, and it is nowhere else in the project
    if !lost_syms.is_empty() && same_syms == 0 && changed.is_empty() {
        let elsewhere = lost_syms.iter().any(|s| {
            st.conn
                .prepare_cached("SELECT 1 FROM symbols s JOIN current_files c ON c.object=s.object AND c.worktree_id=? WHERE s.scope=? AND s.name=? COLLATE NOCASE LIMIT 1")
                .and_then(|mut q| q.exists(params![id.worktree_id, id.project_id, s]))
                .unwrap_or(true)
        });
        if !elsewhere {
            return State::Gone(format!("{} no longer exists in the code", lost_syms.join(", ")));
        }
        return State::Changed(format!("{} moved to another file", lost_syms.join(", ")));
    }
    // a recipe describes one past change: later edits of the same file are expected
    if recipe {
        return if gone.is_empty() { State::Holds } else { State::Changed(format!("{} no longer exists", gone.join(", "))) };
    }
    if let Some((what, a, b)) = changed.first() {
        let n = diffstat(st, &id.project_id, a, b).map(|(p, m)| format!(" (+{p} −{m})")).unwrap_or_default();
        let more = if changed.len() > 1 { format!(" and {} more", changed.len() - 1) } else { String::new() };
        return State::Changed(format!("{what} changed since{n}{more}"));
    }
    if !gone.is_empty() {
        return State::Changed(format!("{} no longer exists", gone.join(", ")));
    }
    State::Holds
}

#[cfg(test)]
mod tests {
    use super::named_symbols;
    #[test]
    fn symbols_are_code_names_only() {
        assert_eq!(named_symbols("use `parse_frame()` and `Packet::len`, not `main` or `cargo`"), vec!["parse_frame", "len"]);
        assert_eq!(named_symbols("retry() is called twice; the server restarts"), vec!["retry"]);
        assert!(named_symbols("we deploy on Friday").is_empty());
    }
}

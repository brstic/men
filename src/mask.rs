//! `men audit --mask`: secrets the vault knows, still readable in records written before a rule caught them,
//! are replaced by their reference (`[REDACTED:vault V-…]`). Only exact values that are in the vault: nothing
//! is lost, and ordinary text that merely looks like a secret is not touched. File versions stay as they are
//! (their names are hashes of their contents).
use anyhow::Result;
use rusqlite::{TransactionBehavior, types::ValueRef};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

use crate::store::Store;

const BATCH: usize = 300;

pub struct Known {
    re: regex::Regex,
    ids: HashMap<String, String>,
}

/// Every value as it is, and as it is written inside a JSON string.
pub fn known(values: &[(String, String)]) -> Option<Known> {
    let mut ids: HashMap<String, String> = HashMap::new();
    for (id, v) in values {
        let q = serde_json::to_string(v).unwrap_or_default();
        for form in [v.as_str(), q.trim_start_matches('"').strip_suffix('"').unwrap_or("")] {
            if form.len() >= 8 {
                ids.entry(form.to_string()).or_insert_with(|| id.clone());
            }
        }
    }
    let mut forms: Vec<&String> = ids.keys().collect();
    if forms.is_empty() {
        return None;
    }
    // the longest first: a password inside a connection string goes with the whole string
    forms.sort_by_key(|f| (std::cmp::Reverse(f.len()), f.to_string()));
    let re = regex::RegexBuilder::new(&forms.iter().map(|f| regex::escape(f)).collect::<Vec<_>>().join("|")).size_limit(256 << 20).build().ok()?;
    Some(Known { re, ids })
}

impl Known {
    /// The text without the values, and which ones were in it.
    pub fn clean(&self, text: &str) -> Option<(String, Vec<String>)> {
        // a value that is only a part of a longer word is a coincidence
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let mut out = String::new();
        let (mut last, mut hit) = (0, vec![]);
        for m in self.re.find_iter(text) {
            let s = m.as_str();
            let escape = text[..m.start()].ends_with("\\n") || text[..m.start()].ends_with("\\t") || text[..m.start()].ends_with("\\r");
            if (word(text[..m.start()].chars().next_back()) && word(s.chars().next()) && !escape) || (word(text[m.end()..].chars().next()) && word(s.chars().next_back())) {
                continue;
            }
            let id = &self.ids[s];
            out.push_str(&text[last..m.start()]);
            out.push_str(&format!("[REDACTED:vault {id}]"));
            hit.push(id.clone());
            last = m.end();
        }
        if hit.is_empty() {
            return None;
        }
        out.push_str(&text[last..]);
        // a record that was JSON stays JSON
        if text.starts_with(['{', '[']) && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() && serde_json::from_str::<serde::de::IgnoredAny>(&out).is_err() {
            return None;
        }
        Some((out, hit))
    }
}

/// Tables of records with text in them (name, columns). File versions, code symbols and indexes over them are
/// not records; the index over records (`fts_mem`) keeps its own copy of the text.
const PLACES: &[(&str, &[&str])] = &[
    ("events", &["summary", "payload", "refs"]),
    ("tool_calls", &["command", "error"]),
    ("memories", &["title", "body", "rationale", "alternatives"]),
    ("tasks", &["title", "state"]),
    ("task_versions", &["state"]),
    ("checkpoints", &["done", "tried", "open", "next_step", "evidence", "beliefs", "last_prompt"]),
    ("entities", &["summary", "attrs", "aliases"]),
    ("consolidation", &["note"]),
    ("trial", &["items"]),
    ("fts_mem", &["text"]),
];

pub fn run(st: &mut Store, skip: &[String], apply: bool) -> Result<Value> {
    let entries: Vec<(String, String, String)> = crate::vault::secret_values()?.into_iter().filter(|(id, _, _)| !skip.contains(id)).collect();
    let titles: HashMap<&str, &str> = entries.iter().map(|(i, t, _)| (i.as_str(), t.as_str())).collect();
    let mut per: BTreeMap<String, i64> = BTreeMap::new();
    let mut places = serde_json::Map::new();
    let mut rows_changed = 0;
    if let Some(k) = known(&entries.iter().map(|(i, _, v)| (i.clone(), v.clone())).collect::<Vec<_>>()) {
        if apply {
            // what is overwritten does not stay readable in free pages
            st.conn.execute_batch("PRAGMA secure_delete=ON;")?;
        }
        for (table, cols) in PLACES {
            let mut n = 0;
            let mut after = i64::MIN;
            loop {
                // read without a lock, then write what was found in one short transaction
                let mut found: Vec<(i64, usize, String, String, bool)> = vec![];
                let mut seen = 0;
                {
                    let mut q = st.conn.prepare_cached(&format!("SELECT rowid, {} FROM {table} WHERE rowid>? ORDER BY rowid LIMIT 5000", cols.join(", ")))?;
                    let mut rows = q.query([after])?;
                    while let Some(r) = rows.next()? {
                        seen += 1;
                        after = r.get(0)?;
                        for i in 0..cols.len() {
                            let (t, packed) = match r.get_ref(i + 1)? {
                                ValueRef::Text(t) => (String::from_utf8_lossy(t).into_owned(), false),
                                ValueRef::Blob(b) => (crate::knowledge::unpack(b).unwrap_or_default(), true),
                                _ => continue,
                            };
                            if let Some((clean, hit)) = k.clean(&t) {
                                for h in hit {
                                    *per.entry(h).or_default() += 1;
                                }
                                found.push((after, i, t, clean, packed));
                            }
                        }
                    }
                }
                n += found.len();
                if apply {
                    for part in found.chunks(BATCH) {
                        let tx = st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                        for (rowid, i, old, new, packed) in part {
                            let c = cols[*i];
                            if *packed {
                                tx.execute(&format!("UPDATE {table} SET {c}=? WHERE rowid=?"), rusqlite::params![crate::knowledge::pack(new), rowid])?;
                            } else {
                                // changed by someone else meanwhile: left to the next run
                                tx.execute(&format!("UPDATE {table} SET {c}=?1 WHERE rowid=?2 AND {c}=?3"), rusqlite::params![new, rowid, old])?;
                            }
                        }
                        tx.commit()?;
                    }
                }
                if seen < 5000 {
                    break;
                }
            }
            if n > 0 {
                places.insert(table.to_string(), json!(n));
                rows_changed += n;
            }
        }
        // questions written from a record that named one: written again from the clean text
        let bad: Vec<i64> = {
            let mut q = st.conn.prepare("SELECT id, qs FROM asked")?;
            let v = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.flatten().filter(|(_, t)| k.clean(t).is_some()).map(|x| x.0).collect();
            v
        };
        if !bad.is_empty() {
            places.insert("asked".into(), json!(bad.len()));
            if apply {
                for id in &bad {
                    st.conn.execute("DELETE FROM asked WHERE id=?", [id])?;
                }
            }
        }
        if apply && (rows_changed > 0 || !bad.is_empty()) {
            crate::near::drop_all(&st.home);
            let _ = st.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
    }
    let secrets: Vec<Value> = per.iter().map(|(id, n)| json!({"id": id, "title": titles.get(id.as_str()).unwrap_or(&""), "times": n})).collect();
    Ok(json!({"applied": apply, "known_secrets": entries.len(), "found": secrets, "places": places}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_values_go_and_json_stays_json() {
        let k = known(&[("V-1".into(), "Zx9\"quote\\pass".into()), ("V-2".into(), "hunter22secret".into())]).unwrap();
        let j = serde_json::to_string(&json!({"p": "a\nZx9\"quote\\pass b", "q": "line\nhunter22secret"})).unwrap();
        let (c, hit) = k.clean(&j).unwrap();
        let v: Value = serde_json::from_str(&c).unwrap();
        assert_eq!(v["p"], "a\n[REDACTED:vault V-1] b");
        assert_eq!(v["q"], "line\n[REDACTED:vault V-2]");
        assert_eq!(hit.len(), 2);
        assert!(k.clean("myhunter22secretary").is_none(), "part of a longer word");
        assert!(known(&[("V-3".into(), "short".into())]).is_none());
    }
}

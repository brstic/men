//! `men import-store <path>`: take another MEN store's knowledge into this one.
//!
//! For a store that served as the default by mistake for a while (e.g. `men init --home` pointed
//! `~/.config/men/home` at a trial store) — everything recorded there belongs here. Taken over: the
//! event timeline, memories, tasks, checkpoints, links, entities and their mentions, tombstones,
//! sessions, the objects events refer to, and the vault. Projects, checkouts and worktrees are
//! matched to ours by git root commit / folder, so nothing is duplicated; unknown ones are added.
//! File versions and symbols are not copied: the next scan of each project records its current state.
//! Idempotent (stable ids): running it twice adds nothing.
use anyhow::{Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, types::ValueRef};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;

use crate::store::Store;

fn rows(conn: &Connection, sql: &str, skip: &[&str]) -> Result<Vec<Map<String, Value>>> {
    let mut q = conn.prepare(sql)?;
    let names: Vec<String> = q.column_names().map(|c| c.to_string()).collect();
    let v = q
        .query_map([], |r| {
            let mut m = Map::new();
            for (i, n) in names.iter().enumerate() {
                if skip.contains(&n.as_str()) {
                    continue;
                }
                let v = match r.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(x) => json!(x),
                    ValueRef::Real(x) => json!(x),
                    ValueRef::Text(x) => json!(String::from_utf8_lossy(x)),
                    ValueRef::Blob(_) => continue,
                };
                m.insert(n.clone(), v);
            }
            Ok(m)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

fn sval(v: &Value) -> rusqlite::types::Value {
    match v {
        Value::Null => rusqlite::types::Value::Null,
        Value::Bool(b) => rusqlite::types::Value::Integer(*b as i64),
        Value::Number(n) => n.as_i64().map(rusqlite::types::Value::Integer).unwrap_or_else(|| rusqlite::types::Value::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => rusqlite::types::Value::Text(s.clone()),
        x => rusqlite::types::Value::Text(x.to_string()),
    }
}

fn insert_ignore(conn: &Connection, table: &str, row: &Map<String, Value>) -> Result<bool> {
    let cols: Vec<&String> = row.keys().collect();
    let sql = format!("INSERT OR IGNORE INTO {table}({}) VALUES({})", cols.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(","), cols.iter().map(|_| "?").collect::<Vec<_>>().join(","));
    Ok(conn.execute(&sql, rusqlite::params_from_iter(cols.iter().map(|c| sval(&row[c.as_str()]))))? > 0)
}

fn remap(row: &mut Map<String, Value>, col: &str, map: &HashMap<String, String>) {
    if let Some(v) = row.get(col).and_then(|v| v.as_str()) {
        if let Some(m) = map.get(v) {
            row.insert(col.into(), json!(m));
        }
    }
}

/// `[REDACTED:rule V-old]` → `V-ours` in every text column.
fn rewrite_vault_refs(row: &mut Map<String, Value>, vmap: &HashMap<String, String>) {
    if vmap.is_empty() {
        return;
    }
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"V-[0-9a-f]{10}\b").unwrap());
    for v in row.values_mut() {
        if let Value::String(s) = v {
            if s.contains("V-") {
                let out = re.replace_all(s, |c: &regex::Captures| vmap.get(&c[0]).cloned().unwrap_or_else(|| c[0].to_string()));
                if let std::borrow::Cow::Owned(o) = out {
                    *s = o;
                }
            }
        }
    }
}

pub fn import_store(st: &mut Store, other: &Path, agent: bool) -> Result<Value> {
    let other = std::fs::canonicalize(other)?;
    let ours = std::fs::canonicalize(&st.home)?;
    if other == ours {
        bail!("{} is this store", other.display());
    }
    if !Store::exists(&other) {
        bail!("no MEN store at {}", other.display());
    }
    let oc = Connection::open_with_flags(Store::db_path(&other), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    oc.busy_timeout(std::time::Duration::from_millis(5000))?;

    // ---- identities: their project / checkout / worktree ids → ours
    let (mut pmap, mut cmap, mut wmap) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut new_projects = vec![];
    {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for p in rows(&oc, "SELECT * FROM projects", &[])? {
            let id = p["id"].as_str().unwrap_or_default().to_string();
            let rcs: Vec<String> = oc.prepare("SELECT DISTINCT root_commit FROM checkouts WHERE project_id=? AND root_commit IS NOT NULL")?.query_map([&id], |r| r.get(0))?.flatten().collect();
            let roots: Vec<String> = oc.prepare("SELECT root FROM worktrees WHERE project_id=?")?.query_map([&id], |r| r.get(0))?.flatten().collect();
            let mut local: Option<String> = None;
            for rc in &rcs {
                local = tx.query_row("SELECT project_id FROM checkouts WHERE root_commit=? ORDER BY created_at LIMIT 1", [rc], |r| r.get(0)).optional()?;
                if local.is_some() {
                    break;
                }
            }
            if local.is_none() {
                for root in &roots {
                    local = tx.query_row("SELECT project_id FROM worktrees WHERE root=? LIMIT 1", [root], |r| r.get(0)).optional()?;
                    if local.is_some() {
                        break;
                    }
                }
            }
            let local = match local {
                Some(l) => l,
                None => {
                    insert_ignore(&tx, "projects", &p)?;
                    new_projects.push(p["name"].as_str().unwrap_or("").to_string());
                    id.clone()
                }
            };
            pmap.insert(id, local);
        }
        for mut c in rows(&oc, "SELECT * FROM checkouts", &[])? {
            let id = c["id"].as_str().unwrap_or_default().to_string();
            let root = c["root"].as_str().unwrap_or_default().to_string();
            let local: Option<String> = tx.query_row("SELECT id FROM checkouts WHERE root=? ORDER BY created_at LIMIT 1", [&root], |r| r.get(0)).optional()?;
            let local = match local {
                Some(l) => l,
                None => {
                    remap(&mut c, "project_id", &pmap);
                    insert_ignore(&tx, "checkouts", &c)?;
                    id.clone()
                }
            };
            cmap.insert(id, local);
        }
        for mut w in rows(&oc, "SELECT * FROM worktrees", &[])? {
            let id = w["id"].as_str().unwrap_or_default().to_string();
            let root = w["root"].as_str().unwrap_or_default().to_string();
            let local: Option<String> = tx.query_row("SELECT id FROM worktrees WHERE root=? ORDER BY created_at LIMIT 1", [&root], |r| r.get(0)).optional()?;
            let local = match local {
                Some(l) => l,
                None => {
                    remap(&mut w, "project_id", &pmap);
                    remap(&mut w, "checkout_id", &cmap);
                    insert_ignore(&tx, "worktrees", &w)?;
                    id.clone()
                }
            };
            wmap.insert(id, local);
        }
        tx.commit()?;
    }

    // ---- vault (first: text taken over below refers to its entries)
    let (vmap, vault_added) = match crate::vault::import_from(&other, &pmap) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("men: vault not taken over: {e:#}");
            (HashMap::new(), 0)
        }
    };

    // ---- sessions
    let mut sessions = 0;
    {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for mut s in rows(&oc, "SELECT * FROM sessions", &[])? {
            remap(&mut s, "worktree_id", &wmap);
            remap(&mut s, "project_id", &pmap);
            if insert_ignore(&tx, "sessions", &s)? {
                sessions += 1;
            }
        }
        tx.commit()?;
    }

    // ---- objects the events refer to (published before the events that reference them)
    let _guard = crate::objects::writer_guard(&st.home)?;
    let mut objects = 0;
    {
        let refs: Vec<(Option<String>, String)> = oc.prepare("SELECT project_id, refs FROM events WHERE refs<>'[]' AND tombstoned=0")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        for (pid, refs) in refs {
            let Some(pid) = pid else { continue };
            let scope = pmap.get(&pid).cloned().unwrap_or(pid.clone());
            for h in serde_json::from_str::<Vec<String>>(&refs).unwrap_or_default() {
                if h.len() < 3 || crate::objects::obj_path(&st.home, &scope, &h).exists() {
                    continue;
                }
                let Ok(data) = std::fs::read(crate::objects::obj_path(&other, &pid, &h)) else { continue };
                let meta: Option<(i64, i64)> = oc.query_row("SELECT redacted, binary FROM objects WHERE scope=? AND hash=?", params![pid, h], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                let got = crate::objects::put(&st.home, &scope, &data)?;
                if got == h {
                    let (red, bin) = meta.unwrap_or((0, 0));
                    crate::objects::register(&st.conn, &scope, &h, data.len(), red != 0, bin != 0)?;
                    objects += 1;
                }
            }
        }
    }

    // ---- the knowledge layer
    let mut counts = Map::new();
    let mut downgraded = 0;
    for (table, skip) in crate::remote::knowledge_tables() {
        let all = rows(&oc, &format!("SELECT * FROM {table}"), skip)?;
        let mut n = 0;
        for chunk in all.chunks(1000) {
            let mut batch: Vec<(String, Map<String, Value>)> = vec![];
            for r in chunk {
                let mut r = r.clone();
                for c in ["project_id"] {
                    remap(&mut r, c, &pmap);
                }
                remap(&mut r, "worktree_id", &wmap);
                remap(&mut r, "checkout_id", &cmap);
                rewrite_vault_refs(&mut r, &vmap);
                // a rule confirmed there becomes a proposal when Claude runs the import: only the
                // user confirms rules
                if agent && table == "memories" && r.get("status").and_then(|v| v.as_str()) == Some("confirmed") {
                    r.insert("status".into(), json!("proposed"));
                    r.insert("confirmed_at".into(), Value::Null);
                    downgraded += 1;
                }
                batch.push((table.to_string(), r));
            }
            n += crate::remote::import_apply(st, &mut batch)?;
        }
        counts.insert(table.into(), json!(n));
    }
    drop(_guard);
    st.meta_set(&format!("imported_store:{}", other.display()), &crate::util::now_iso())?;
    Ok(json!({
        "from": other, "projects_matched": pmap.len() - new_projects.len(), "projects_added": new_projects,
        "sessions": sessions, "objects": objects, "vault_added": vault_added, "vault_refs_rewritten": vmap.len(),
        "rows": counts, "rules_made_proposals": downgraded,
    }))
}

//! `men ui`: local web interface (std-only HTTP/1.1 server bound to 127.0.0.1).
//! Reads are plain GETs. The few actions (confirm rule, close task, backup, export, handoff) are
//! POSTs that require the per-process token embedded in the page, so another site or a stray
//! `curl` cannot trigger them.
use anyhow::{Result, bail};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::store::{self, Store};
use crate::util::{iso, now_ms};

const PAGE: &str = include_str!("ui.html");
pub const ICON: &str = include_str!("../docs/assets/icon.svg");
static TOKEN: OnceLock<String> = OnceLock::new();

fn q(conn: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Vec<Value> {
    let Ok(mut s) = conn.prepare(sql) else { return vec![] };
    let cols: Vec<String> = s.column_names().map(|c| c.to_string()).collect();
    let rows = s.query_map(p, |r| {
        let mut o = serde_json::Map::new();
        for (i, c) in cols.iter().enumerate() {
            let v: rusqlite::types::Value = r.get(i)?;
            o.insert(
                c.clone(),
                match v {
                    rusqlite::types::Value::Null => Value::Null,
                    rusqlite::types::Value::Integer(n) => json!(n),
                    rusqlite::types::Value::Real(f) => json!(f),
                    rusqlite::types::Value::Text(t) => json!(t),
                    rusqlite::types::Value::Blob(b) => json!(format!("<{} B>", b.len())),
                },
            );
        }
        Ok(Value::Object(o))
    });
    rows.map(|it| it.flatten().collect()).unwrap_or_default()
}

fn one(conn: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> i64 {
    conn.query_row(sql, p, |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(0)
}

fn fsize(p: PathBuf) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn dir_size(p: &std::path::Path) -> u64 {
    let mut n = 0;
    let mut st = vec![p.to_path_buf()];
    while let Some(d) = st.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => st.push(e.path()),
                    Ok(m) => n += m.len(),
                    _ => {}
                }
            }
        }
    }
    n
}

const EVENT_COLS: &str = "e.seq, e.id, e.kind, e.source, e.provenance, e.observed_ms, e.session_id, e.task_id, substr(e.summary,1,400) AS summary, e.project_id,
    json_extract(e.payload,'$.tool_name') AS tool, json_extract(e.payload,'$.command') AS command, json_extract(e.payload,'$.path') AS path,
    json_extract(e.payload,'$.is_test') AS is_test, json_extract(e.payload,'$.test_verdict') AS verdict, json_extract(e.payload,'$.outcome_override') AS unverified,
    json_extract(e.payload,'$.memory') AS memory";

/// Latest outcome per test signature in a project (fail / unverified / ok).
fn tests_by_signature(c: &Connection, pid: &str, runs_per_sig: usize) -> Vec<Value> {
    let rows = q(
        c,
        "SELECT t.command, t.outcome, t.ended_ms, t.git_head, substr(t.error,1,600) AS error, (SELECT id FROM events WHERE seq=t.end_seq) AS event_id
         FROM tool_calls t JOIN worktrees w ON w.id=t.worktree_id WHERE w.project_id=? AND t.is_test=1 AND t.outcome NOT IN ('running','denied') AND t.command IS NOT NULL
         ORDER BY t.ended_ms DESC LIMIT 600",
        &[&pid],
    );
    let mut order: Vec<String> = vec![];
    let mut map: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for mut r in rows {
        let sig = crate::cmdclass::analyze(r["command"].as_str().unwrap_or(""), &[]).signature;
        if let Some(e) = r["error"].as_str() {
            r["error"] = json!(crate::util::salient_error(e));
        }
        if !map.contains_key(&sig) {
            order.push(sig.clone());
        }
        let v = map.entry(sig).or_default();
        if v.len() < runs_per_sig {
            v.push(r);
        }
    }
    order.into_iter().map(|s| json!({"signature": s, "runs": map.get(&s)})).collect()
}

fn home(st: &Store) -> Value {
    let c = &st.conn;
    let day: i64 = 86_400_000;
    let now = now_ms();
    let last = q(c, "SELECT seq, observed_ms FROM events ORDER BY seq DESC LIMIT 1", &[]).into_iter().next().unwrap_or(Value::Null);
    let searchable = one(c, "SELECT seq FROM cursors WHERE consumer='fts_events'", &[]);
    let backup = q(c, "SELECT dest, created_ms, last_seq FROM backups WHERE ok=1 ORDER BY created_ms DESC LIMIT 1", &[]).into_iter().next();
    let start = (now / day - 13) * day;
    let spark_rows = q(c, "SELECT project_id, (observed_ms/86400000) AS d, COUNT(*) AS n FROM events WHERE observed_ms>=? AND kind NOT IN ('mcp_call','tool_start') GROUP BY 1,2", &[&start]);
    let mut projects = q(
        c,
        "SELECT p.id, p.name,
           (SELECT MAX(observed_ms) FROM events e WHERE e.project_id=p.id) AS last_ms,
           (SELECT COUNT(*) FROM events e WHERE e.project_id=p.id) AS events,
           (SELECT title FROM tasks t WHERE t.project_id=p.id AND t.status='open' ORDER BY t.updated_ms DESC LIMIT 1) AS open_task,
           (SELECT substr(e.summary,1,200) FROM events e WHERE e.project_id=p.id AND e.kind='user_prompt' AND e.tombstoned=0 AND length(e.summary)>=18 AND e.summary NOT LIKE '<%' AND e.summary NOT LIKE 'This session is being continued%' AND e.summary NOT LIKE '[Image:%' AND e.summary NOT LIKE '[Request interrupted%' AND e.summary NOT LIKE '[SYSTEM NOTIFICATION%' AND e.summary NOT LIKE 'Another Claude session%' AND e.summary NOT LIKE 'A session-scoped Stop hook%' ORDER BY e.seq DESC LIMIT 1) AS last_request,
           (SELECT COUNT(*) FROM tasks t WHERE t.project_id=p.id AND t.status='open') AS open_tasks,
           (SELECT COUNT(*) FROM memories m WHERE (m.project_id=p.id OR m.scope='global') AND m.status='active' AND m.tombstoned=0 AND m.kind<>'instruction') AS knowledge,
           (SELECT COUNT(*) FROM memories m WHERE (m.project_id=p.id OR m.scope='global') AND m.status IN ('active','proposed') AND m.tombstoned=0 AND m.kind='instruction') AS rules,
           (SELECT COUNT(DISTINCT cf.path) FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id WHERE w.project_id=p.id) AS files,
           (SELECT root FROM worktrees w WHERE w.project_id=p.id ORDER BY last_seen DESC LIMIT 1) AS root
         FROM projects p ORDER BY last_ms DESC NULLS LAST, p.name",
        &[],
    );
    let mut attention: Vec<Value> = vec![];
    for p in projects.iter_mut() {
        let pid = p["id"].as_str().unwrap_or("").to_string();
        let mut spark = vec![0i64; 14];
        for r in &spark_rows {
            if r["project_id"].as_str() == Some(&pid) {
                let i = r["d"].as_i64().unwrap_or(0) - start / day;
                if (0..14).contains(&i) {
                    spark[i as usize] = r["n"].as_i64().unwrap_or(0);
                }
            }
        }
        p["spark"] = json!(spark);
        let tests = tests_by_signature(c, &pid, 1);
        let (mut f, mut u, mut ok) = (0, 0, 0);
        // only what is recent asks for attention: a test that failed last week and was never run again
        // is history (it stays in the project's Tests tab); several in one project become one card
        let mut items: Vec<Value> = vec![];
        for t in &tests {
            let r = &t["runs"][0];
            let recent = now - r["ended_ms"].as_i64().unwrap_or(0) < 3 * day;
            match r["outcome"].as_str() {
                Some("fail") | Some("interrupted") => {
                    f += 1;
                    if recent {
                        items.push(json!({"type": "test_fail", "project_id": pid, "project": p["name"], "title": t["signature"], "detail": r["error"], "at": r["ended_ms"], "event_id": r["event_id"]}));
                    }
                }
                Some("unverified") | Some("unknown") => {
                    u += 1;
                    if recent && now - r["ended_ms"].as_i64().unwrap_or(0) < day {
                        items.push(json!({"type": "test_unverified", "project_id": pid, "project": p["name"], "title": t["signature"], "at": r["ended_ms"], "event_id": r["event_id"]}));
                    }
                }
                _ => ok += 1,
            }
        }
        if items.len() > 2 {
            let nf = items.iter().filter(|x| x["type"] == "test_fail").count();
            let at = items.iter().filter_map(|x| x["at"].as_i64()).max();
            attention.push(json!({"type": "tests", "project_id": pid, "project": p["name"], "n": items.len(),
                "title": if nf > 0 { format!("{} tests failing or unconfirmed", items.len()) } else { format!("{} tests without a confirmed outcome", items.len()) },
                "detail": items.iter().take(3).filter_map(|x| x["title"].as_str()).map(|t| crate::util::one_line(t, 50)).collect::<Vec<_>>().join(" · "), "at": at}));
        } else {
            attention.extend(items);
        }
        p["tests"] = json!({"ok": ok, "fail": f, "unverified": u});
    }
    for r in q(c, "SELECT m.key, m.title, m.created_ms, m.project_id, p.name AS project FROM memories m LEFT JOIN projects p ON p.id=m.project_id WHERE m.kind='instruction' AND m.status='proposed' AND m.tombstoned=0 ORDER BY m.created_ms DESC LIMIT 20", &[]) {
        attention.insert(0, json!({"type": "rule_proposed", "project_id": r["project_id"], "project": r["project"], "title": r["title"], "key": r["key"], "at": r["created_ms"]}));
    }
    for r in q(c, "SELECT m.key, m.id, m.title, m.created_ms, m.project_id, p.name AS project FROM memories m LEFT JOIN projects p ON p.id=m.project_id WHERE m.status='conflict' AND m.tombstoned=0 ORDER BY m.created_ms DESC LIMIT 10", &[]) {
        attention.insert(0, json!({"type": "conflict", "project_id": r["project_id"], "project": r["project"], "title": r["title"], "key": r["key"], "at": r["created_ms"]}));
    }
    let last_seq = last["seq"].as_i64().unwrap_or(0);
    let spool = crate::journal::spool_backlog(&st.home);
    let degraded = std::fs::read_to_string(st.home.join("DEGRADED")).ok();
    let not_covered = backup.as_ref().map(|b| last_seq - b["last_seq"].as_i64().unwrap_or(0)).unwrap_or(last_seq);
    if degraded.is_some() {
        attention.insert(0, json!({"type": "degraded", "title": "MEN couldn't save an event", "detail": degraded}));
    }
    // Knowledge marked `global` is searched and handed off in every project. When a lot of it was
    // written from one project, that is almost always a mistake of scope: offer to move it back.
    {
        let g = q(c, "SELECT w.project_id AS project_id, p.name AS project, COUNT(*) AS n FROM memories m JOIN worktrees w ON w.id=m.worktree_id JOIN projects p ON p.id=w.project_id
             WHERE m.scope='global' AND m.kind<>'instruction' AND m.status='active' AND m.tombstoned=0 GROUP BY w.project_id ORDER BY n DESC", &[]);
        let total: i64 = g.iter().map(|x| x["n"].as_i64().unwrap_or(0)).sum();
        let nproj = one(c, "SELECT COUNT(*) FROM projects", &[]);
        if let (Some(top), true) = (g.first(), total >= 10 && nproj > 1) {
            attention.push(json!({"type": "global_scope", "project_id": top["project_id"], "project": top["project"], "n": total,
                "title": format!("{total} entries apply to all projects"),
                "detail": format!("They were created in {} ({}), but show up in search and resume for every project. Rules are not affected.", top["project"].as_str().unwrap_or(""), top["n"])}));
        }
    }
    if backup.is_none() && last_seq > 0 {
        attention.push(json!({"type": "backup", "title": "No backups yet", "detail": "If this disk is lost, the memory goes with it."}));
    } else if let Some(b) = &backup {
        // the automatic backup runs daily: red only when it is more than 48 h late, or when it failed
        let age_h = (now - b["created_ms"].as_i64().unwrap_or(0)) / 3_600_000;
        if age_h > 48 && not_covered > 0 {
            attention.push(json!({"type": "backup", "title": format!("Last backup is {} days old", age_h / 24), "detail": if not_covered == 1 { "1 event not backed up".to_string() } else { format!("{not_covered} events not backed up") }}));
        }
        let bh: Option<String> = c.query_row("SELECT v FROM health WHERE k='auto_backup'", [], |r| r.get(0)).ok();
        if let Some(h) = bh.filter(|h| h.starts_with("error") || h.starts_with("destination unavailable")) {
            attention.push(json!({"type": "backup", "title": "The automatic backup failed", "detail": h}));
        }
        // the optional second destination (a disk that is often detached): an error, or nothing there for 7 days
        if let Some(d2) = c.query_row("SELECT v FROM meta WHERE k='auto_backup_dest2'", [], |r| r.get::<_, String>(0)).ok().filter(|d| !d.is_empty()) {
            let h2: Option<String> = c.query_row("SELECT v FROM health WHERE k='auto_backup2'", [], |r| r.get(0)).ok();
            let last2 = one(c, "SELECT COALESCE(MAX(created_ms),0) FROM backups WHERE ok=1 AND dest=?", &[&d2]);
            if h2.as_deref().map(|h| h.starts_with("error")).unwrap_or(false) {
                attention.push(json!({"type": "backup", "title": "The second backup failed", "detail": h2}));
            } else if now - last2 > 7 * day && not_covered > 0 {
                attention.push(json!({"type": "backup", "title": "Nothing saved to the second destination for 7 days", "detail": format!("{d2} — {}", h2.unwrap_or_default())}));
            }
        }
    }
    // with the automatic review on, only what the reviewer could not decide needs the user
    let auto_review = crate::review::enabled(st);
    let unreviewed = if auto_review {
        one(c, "SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=-1 AND status='active' AND tombstoned=0", &[])
    } else {
        one(c, "SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=0 AND status='active' AND tombstoned=0 AND created_ms>=?", &[&(now - 7 * day)])
    };
    // deletions Claude asked for (men_forget_request): only the user carries them out
    for r in q(
        c,
        "SELECT e.id, e.project_id, e.observed_ms AS at, e.payload, p.name AS project FROM events e LEFT JOIN projects p ON p.id=e.project_id
         WHERE e.kind='forget_request' AND e.tombstoned=0 AND e.observed_ms>=? AND NOT EXISTS (SELECT 1 FROM meta WHERE k='fr:'||e.id) ORDER BY e.seq DESC LIMIT 5",
        &[&(now - 30 * day)],
    ) {
        let pl: Value = serde_json::from_str(r["payload"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
        attention.push(json!({"type": "forget_request", "request_id": r["id"], "project_id": r["project_id"], "project": r["project"], "at": r["at"],
            "title": format!("Forget {} “{}”?", pl["what"].as_str().unwrap_or(""), pl["label"].as_str().or(pl["target"].as_str()).unwrap_or("")),
            "detail": pl["reason"].as_str().unwrap_or("")}));
    }
    if unreviewed > 0 {
        attention.push(if auto_review {
            json!({"type": "review", "n": unreviewed, "title": if unreviewed == 1 { "1 entry MEN could not decide on".to_string() } else { format!("{unreviewed} entries MEN could not decide on") },
                "detail": "The automatic review kept, fixed, merged or dropped the rest by itself. These need your call."})
        } else {
            json!({"type": "review", "n": unreviewed, "title": if unreviewed == 1 { "1 new entry from conversations".to_string() } else { format!("{unreviewed} new entries from conversations") },
                "detail": "MEN extracted these on its own after sessions. Review them: confirm, edit or dismiss."})
        });
    }
    let learned = q(
        c,
        "SELECT m.id, m.key, m.kind, m.title, m.scope, m.origin, m.reviewed, m.created_ms, m.project_id, p.name AS project FROM memories m LEFT JOIN projects p ON p.id=m.project_id
         WHERE m.tombstoned=0 AND m.status='active' AND m.kind<>'instruction' ORDER BY m.created_ms DESC LIMIT 8",
        &[],
    );
    let feed = q(
        c,
        &format!("SELECT {EVENT_COLS}, p.name AS project FROM events e LEFT JOIN projects p ON p.id=e.project_id WHERE e.tombstoned=0 AND e.kind NOT IN ('tool_start','mcp_call','session_end','compact','delivered') ORDER BY e.seq DESC LIMIT 60"),
        &[],
    );
    // Sessions with activity in the last 5 minutes: what Claude is doing right now.
    let since = now - 300_000;
    let mut active = q(
        c,
        "SELECT e.session_id AS id, e.project_id, p.name AS project, MIN(e.observed_ms) AS first_ms, MAX(e.observed_ms) AS last_ms, MAX(e.seq) AS last_seq
         FROM events e LEFT JOIN projects p ON p.id=e.project_id WHERE e.observed_ms>=? AND e.session_id IS NOT NULL AND e.kind NOT IN ('mcp_call','session_end')
         GROUP BY e.session_id HAVING SUM(e.kind NOT IN ('session_start','checkpoint','system_prompt'))>0 ORDER BY last_ms DESC LIMIT 6",
        &[&since],
    );
    for a in active.iter_mut() {
        let sid = a["id"].as_str().unwrap_or("").to_string();
        a["last_request"] = q(c, "SELECT substr(summary,1,220) AS s, observed_ms FROM events WHERE session_id=? AND kind='user_prompt' AND tombstoned=0 ORDER BY seq DESC LIMIT 1", &[&sid]).into_iter().next().unwrap_or(Value::Null);
        a["last_event"] = q(c, &format!("SELECT {EVENT_COLS} FROM events e WHERE e.session_id=? AND e.kind NOT IN ('mcp_call') ORDER BY e.seq DESC LIMIT 1"), &[&sid]).into_iter().next().unwrap_or(Value::Null);
        let req_ms = a["last_request"]["observed_ms"].as_i64().unwrap_or(0);
        a["since_request"] = json!({
            "commands": one(c, "SELECT COUNT(*) FROM events WHERE session_id=? AND observed_ms>=? AND kind IN ('tool_ok','tool_fail') AND json_extract(payload,'$.tool_name')='Bash'", &[&sid, &req_ms]),
            "edits": one(c, "SELECT COUNT(DISTINCT json_extract(payload,'$.path')) FROM events WHERE session_id=? AND observed_ms>=? AND kind='file_observed'", &[&sid, &req_ms]),
            "failures": one(c, "SELECT COUNT(*) FROM events WHERE session_id=? AND observed_ms>=? AND kind='tool_fail'", &[&sid, &req_ms]),
            "recalls": one(c, "SELECT COUNT(*) FROM events WHERE session_id=? AND observed_ms>=? AND kind='mcp_call'", &[&sid, &req_ms]),
        });
        a["session_started_ms"] = json!(one(c, "SELECT MIN(observed_ms) FROM events WHERE session_id=?", &[&sid]));
    }
    // one row per day (last 7): what happened, in numbers + the latest requests of the day
    // calendar days in the user's time zone (work after midnight belongs to the new day)
    let off = crate::util::local_offset_ms(now);
    let start7 = ((now + off) / day - 6) * day - off;
    let mut days = q(c, &format!("SELECT ((observed_ms+{off})/86400000) AS d,
         SUM(kind='user_prompt' AND length(summary)>=18 AND summary NOT LIKE '<%' AND summary NOT LIKE '[Image:%' AND summary NOT LIKE '[Request interrupted%' AND summary NOT LIKE '[SYSTEM NOTIFICATION%' AND summary NOT LIKE 'This session is being continued%' AND summary NOT LIKE 'Another Claude session%' AND summary NOT LIKE 'A session-scoped Stop hook%') AS requests,
         COUNT(DISTINCT CASE WHEN kind='file_observed' THEN json_extract(payload,'$.path') END) AS files,
         SUM(kind='remember') AS remembered,
         SUM(kind IN ('tool_ok','tool_fail') AND json_extract(payload,'$.tool_name')='Bash') AS commands,
         COUNT(DISTINCT session_id) AS sessions, COUNT(DISTINCT project_id) AS projects
         FROM events WHERE observed_ms>=? AND tombstoned=0 GROUP BY d ORDER BY d DESC"), &[&start7]);
    for d in days.iter_mut() {
        let d0 = d["d"].as_i64().unwrap_or(0) * day - off;
        d["ms"] = json!(d0);
        // test outcomes come from the tool_calls projection (re-derived by reclassify), not from raw event kinds
        let t = q(c, "SELECT COALESCE(SUM(outcome='ok'),0) AS ok, COALESCE(SUM(outcome='fail'),0) AS fail, COALESCE(SUM(outcome='unverified'),0) AS unv
             FROM tool_calls WHERE is_test=1 AND ended_ms>=?1 AND ended_ms<?2", &[&d0, &(d0 + day)]);
        d["tests_passed"] = t.first().map(|x| x["ok"].clone()).unwrap_or(json!(0));
        d["tests_failed"] = t.first().map(|x| x["fail"].clone()).unwrap_or(json!(0));
        d["tests_unverified"] = t.first().map(|x| x["unv"].clone()).unwrap_or(json!(0));
        d["first_requests"] = json!(q(c, "SELECT substr(e.summary,1,140) AS s, p.name AS project, e.project_id FROM events e LEFT JOIN projects p ON p.id=e.project_id
             WHERE e.observed_ms>=?1 AND e.observed_ms<?2 AND e.kind='user_prompt' AND e.tombstoned=0 AND length(e.summary)>=18 AND e.summary NOT LIKE '<%'
             AND e.summary NOT LIKE '[Image:%' AND e.summary NOT LIKE '[Request interrupted%' AND e.summary NOT LIKE '[SYSTEM NOTIFICATION%' AND e.summary NOT LIKE 'This session is being continued%' AND e.summary NOT LIKE 'Another Claude session%' AND e.summary NOT LIKE 'A session-scoped Stop hook%' ORDER BY e.seq DESC LIMIT 3", &[&d0, &(d0 + day)]));
    }
    json!({
        "now": now, "version": env!("CARGO_PKG_VERSION"), "home": st.home,
        "status": {"last_seq": last_seq, "last_ms": last["observed_ms"], "searchable_seq": searchable, "index_backlog": crate::indexer::backlog(st).unwrap_or(0),
            "spool": spool, "degraded": degraded.is_some(), "backup": backup, "events_not_covered": not_covered},
        "totals": {"events": one(c, "SELECT COUNT(*) FROM events", &[]), "events_24h": one(c, "SELECT COUNT(*) FROM events WHERE observed_ms>=?", &[&(now - day)]),
            "sessions": one(c, "SELECT COUNT(*) FROM sessions", &[]), "knowledge": one(c, "SELECT COUNT(*) FROM memories WHERE status='active' AND tombstoned=0", &[]),
            "files": one(c, "SELECT COUNT(*) FROM current_files", &[]), "versions": one(c, "SELECT COUNT(*) FROM file_states", &[]),
            "symbols": one(c, "SELECT COUNT(*) FROM symbols", &[])},
        "insights": {
            "versions": one(c, "SELECT COUNT(*) FROM file_states WHERE object IS NOT NULL", &[]),
            "hidden_test_failures": one(c, "SELECT COUNT(*) FROM tool_calls t JOIN events e ON e.seq=t.end_seq WHERE t.is_test=1 AND t.outcome='fail' AND (e.kind='tool_ok' OR json_extract(e.payload,'$.exit_reliable')=0)", &[]),
            "redactions": one(c, "SELECT (SELECT COUNT(*) FROM events WHERE redactions<>'[]') + (SELECT COUNT(*) FROM file_states WHERE status='redacted')", &[]),
            "handoffs": one(c, "SELECT COUNT(*) FROM delivered WHERE item LIKE 'handoff:%'", &[]),
            "recalls": one(c, "SELECT COUNT(*) FROM events WHERE kind='mcp_call'", &[]),
            "decisions": one(c, "SELECT COUNT(*) FROM memories WHERE status='active' AND tombstoned=0 AND kind IN ('decision','constraint','failure_cause','attempt')", &[]),
        },
        "days": days,
        "attention": attention, "projects": projects, "feed": feed, "active": active, "learned": learned,
        "people": one(c, "SELECT COUNT(*) FROM entities WHERE tombstoned=0 AND (mentions>=2 OR origin<>'auto' OR pinned=1)", &[]),
        "personal": one(c, "SELECT COUNT(*) FROM memories WHERE scope='personal' AND status='active' AND tombstoned=0", &[]),
    })
}

fn project(st: &Store, pid: &str) -> Value {
    let c = &st.conn;
    let wts: Vec<Value> = q(c, "SELECT w.id, w.root, w.created_at, w.last_seen, (SELECT COALESCE(MAX(e.observed_ms),0) FROM events e WHERE e.worktree_id=w.id) AS active_ms,
         (SELECT COUNT(*) FROM tasks t WHERE t.worktree_id=w.id AND t.status='open') AS open_tasks FROM worktrees w WHERE w.project_id=? ORDER BY active_ms DESC, w.last_seen DESC", &[&pid])
        .into_iter()
        .map(|mut w| {
            let root = w["root"].as_str().unwrap_or("").to_string();
            if let Some(l) = crate::ident::locate(std::path::Path::new(&root)) {
                w["branch"] = json!(l.branch);
                w["head"] = json!(l.head.map(|h| h[..8.min(h.len())].to_string()));
                w["exists"] = json!(true);
            }
            let wid = w["id"].as_str().unwrap_or("").to_string();
            w["files_by_status"] = json!(q(c, "SELECT status, COUNT(*) AS n FROM current_files WHERE worktree_id=? GROUP BY status", &[&wid]));
            w["hooks"] = crate::integrate::status(std::path::Path::new(&root));
            w
        })
        .collect();
    json!({
        "project": q(c, "SELECT id, name, created_at FROM projects WHERE id=?", &[&pid]).into_iter().next(),
        "worktrees": wts,
        "untracked_dirs": untracked_dirs(st, pid),
        "counts": {
            "events": one(c, "SELECT COUNT(*) FROM events WHERE project_id=?", &[&pid]),
            "sessions": one(c, "SELECT COUNT(*) FROM sessions WHERE project_id=?", &[&pid]),
            "knowledge": one(c, "SELECT COUNT(*) FROM memories WHERE (project_id=? OR scope='global') AND status='active' AND tombstoned=0 AND kind<>'instruction'", &[&pid]),
            "rules": one(c, "SELECT COUNT(*) FROM memories WHERE (project_id=? OR scope='global') AND status IN ('active','proposed') AND tombstoned=0 AND kind='instruction'", &[&pid]),
            "files": one(c, "SELECT COUNT(DISTINCT cf.path) FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id WHERE w.project_id=?", &[&pid]),
            "symbols": one(c, "SELECT COALESCE(SUM(oi.symbols),0) FROM object_index oi WHERE oi.scope=? AND oi.object IN (SELECT object FROM current_files)", &[&pid]),
        },
        "langs": q(c, "SELECT oi.lang, COUNT(*) AS n FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id
             JOIN object_index oi ON oi.object=cf.object AND oi.scope=w.project_id WHERE w.project_id=? GROUP BY oi.lang ORDER BY n DESC LIMIT 8", &[&pid]),
        "tasks": q(c, "SELECT t.id, t.title, t.status, t.updated_ms, t.version, w.root,
             (SELECT COUNT(*) FROM checkpoints cp WHERE cp.task_id=t.id) AS checkpoints,
             (SELECT next_step FROM checkpoints cp WHERE cp.task_id=t.id AND next_step IS NOT NULL ORDER BY created_ms DESC LIMIT 1) AS next_step,
             (SELECT COUNT(*) FROM events e WHERE e.task_id=t.id AND e.kind='user_prompt') AS prompts
             FROM tasks t JOIN worktrees w ON w.id=t.worktree_id WHERE t.project_id=? ORDER BY (t.status='open') DESC, t.updated_ms DESC LIMIT 60", &[&pid]),
        "sessions": q(c, "SELECT s.id, s.source, s.started_at, s.last_seen, s.active_task,
             (SELECT COUNT(*) FROM events e WHERE e.session_id=s.id AND e.kind='user_prompt') AS prompts FROM sessions s WHERE s.project_id=? ORDER BY s.last_seen DESC LIMIT 20", &[&pid]),
        "excluded": q(c, "SELECT f.path, f.status, f.reason FROM current_files cf JOIN file_states f ON f.worktree_id=cf.worktree_id AND f.path=cf.path AND f.snap_seq=cf.snap_seq
             JOIN worktrees w ON w.id=cf.worktree_id WHERE w.project_id=? AND cf.status NOT IN ('captured') LIMIT 100", &[&pid]),
    })
}

/// Directories Claude worked in (via `cd …` in Bash) that MEN does not track: changes made there
/// are invisible to snapshots and handoffs, so the user should know.
fn untracked_dirs(st: &Store, pid: &str) -> Vec<Value> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?:^|&&|;|\|\|)\s*cd\s+["']?([~/][^\s;&|"']*)"#).unwrap());
    let rows = q(
        &st.conn,
        "SELECT t.command, t.started_ms FROM tool_calls t JOIN worktrees w ON w.id=t.worktree_id WHERE w.project_id=? AND t.command LIKE '%cd %' ORDER BY t.started_ms DESC LIMIT 2000",
        &[&pid],
    );
    let known: Vec<String> = q(&st.conn, "SELECT root FROM worktrees", &[]).into_iter().filter_map(|r| r["root"].as_str().map(|s| s.to_string())).collect();
    let home = std::env::var("HOME").unwrap_or_default();
    let mut counts: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut resolved: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    for r in rows {
        let cmd = r["command"].as_str().unwrap_or("");
        for c in re.captures_iter(cmd) {
            let raw = c[1].trim_end_matches('/').to_string();
            let path = if let Some(rest) = raw.strip_prefix('~') { format!("{home}{rest}") } else { raw };
            if path.starts_with("/tmp") || path.starts_with("/private/") || path.starts_with("/var/") || path.contains('$') {
                continue;
            }
            let root = resolved
                .entry(path.clone())
                .or_insert_with(|| crate::ident::locate(std::path::Path::new(&path)).filter(|l| l.git_dir.is_some()).map(|l| l.root.to_string_lossy().to_string()))
                .clone();
            let Some(root) = root else { continue };
            if known.iter().any(|k| k == &root) {
                continue;
            }
            let e = counts.entry(root).or_insert((0, 0));
            e.0 += 1;
            e.1 = e.1.max(r["started_ms"].as_i64().unwrap_or(0));
        }
    }
    let mut v: Vec<Value> = counts.into_iter().filter(|(_, (n, _))| *n >= 5).map(|(dir, (n, last))| json!({"dir": dir, "commands": n, "last_ms": last})).collect();
    v.sort_by_key(|x| -x["commands"].as_i64().unwrap_or(0));
    v.truncate(4);
    v
}

fn timeline(st: &Store, p: &std::collections::HashMap<String, String>) -> Value {
    let pid = p.get("project").cloned().unwrap_or_default();
    let before: i64 = p.get("before").and_then(|x| x.parse().ok()).unwrap_or(i64::MAX);
    let kinds: Vec<String> = p.get("kinds").map(|k| k.split(',').filter(|x| !x.is_empty() && x.chars().all(|c| c.is_alphanumeric() || c == '_')).map(|x| format!("'{x}'")).collect()).unwrap_or_default();
    let kind_sql = if kinds.is_empty() { "e.kind NOT IN ('tool_start','mcp_call','delivered')".to_string() } else { format!("e.kind IN ({})", kinds.join(",")) };
    let text = p.get("q").cloned().unwrap_or_default();
    let like = format!("%{}%", text.replace('%', ""));
    let task = p.get("task").cloned().unwrap_or_default();
    let rows = q(
        &st.conn,
        &format!(
            "SELECT {EVENT_COLS} FROM events e WHERE e.project_id=?1 AND e.tombstoned=0 AND e.seq<?2 AND {kind_sql}
             AND (?3='%%' OR e.summary LIKE ?3) AND (?4='' OR e.task_id=?4) ORDER BY e.seq DESC LIMIT 80"
        ),
        &[&pid, &before, &like, &task],
    );
    let next = if rows.len() == 80 { rows.last().and_then(|r| r["seq"].as_i64()) } else { None };
    json!({"events": rows, "next_before": next})
}

fn knowledge(st: &Store, pid: &str) -> Value {
    json!({"items": q(
        &st.conn,
        "SELECT m.id, m.key, m.version, m.kind, m.title, substr(m.body,1,240) AS body, substr(m.rationale,1,400) AS rationale, m.alternatives, m.status, m.provenance, m.created_ms, m.scope, m.revalidate,
           (SELECT COUNT(*) FROM memories v WHERE v.key=m.key AND v.tombstoned=0) AS versions
         FROM memories m WHERE (m.project_id=?1 OR m.scope='global') AND m.tombstoned=0
           AND m.rid = (SELECT v.rid FROM memories v WHERE v.key=m.key AND v.tombstoned=0 ORDER BY (v.status='active') DESC, (v.status='proposed') DESC, v.version DESC LIMIT 1)
         ORDER BY m.created_ms DESC LIMIT 1000",
        &[&pid],
    )})
}

fn files(st: &Store, id: &crate::ident::Ident, text: &str) -> Value {
    let like = format!("%{}%", text.replace('%', ""));
    let total = one(&st.conn, "SELECT COUNT(DISTINCT path) FROM file_states WHERE worktree_id=?1 AND path LIKE ?2 AND status<>'excluded'", &[&id.worktree_id, &like]);
    json!({"worktree": id.loc.root, "total": total, "files": q(
        &st.conn,
        "SELECT path, SUM(chg) AS versions, MAX(created_ms) AS last_ms,
           (SELECT status FROM current_files cf WHERE cf.worktree_id=?1 AND cf.path=x.path) AS status
         FROM (SELECT f.path, s.created_ms,
                 (COALESCE(f.object,'')||'|'||f.status) IS NOT LAG(COALESCE(f.object,'')||'|'||f.status) OVER (PARTITION BY f.path ORDER BY f.snap_seq) AS chg
               FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq WHERE f.worktree_id=?1 AND f.path LIKE ?2 AND f.status<>'excluded') x
         GROUP BY path ORDER BY (SUM(chg)>1) DESC, last_ms DESC, path LIMIT 400",
        &[&id.worktree_id, &like],
    )})
}

fn file_content(st: &Store, id: &crate::ident::Ident, path: &str, seq: Option<i64>) -> Option<(crate::snapshot::FileVersion, String)> {
    let v = crate::snapshot::file_at(st, &id.worktree_id, path, seq, None).ok().flatten()?;
    let text = match &v.object {
        Some(o) => {
            let d = crate::objects::get(&st.home, &id.project_id, o).ok()?;
            if crate::policy::is_binary(&d) { format!("(binary file, {} B, sha256 {})", d.len(), &o[..16]) } else { String::from_utf8_lossy(&d[..d.len().min(400_000)]).to_string() }
        }
        None => String::new(),
    };
    Some((v, text))
}

/// The slow part of the System page (doctor: quick_check over the whole store, `claude --version`; table sizes via
/// dbstat): computed in the background and served from memory; refreshed when older than SLOW_TTL_MS.
static SLOW: std::sync::Mutex<Option<(i64, Value)>> = std::sync::Mutex::new(None);
static SLOW_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const SLOW_TTL_MS: i64 = 5 * 60_000;

fn slow_compute() -> Value {
    let tables = Store::open(5000).map(|st| q(&st.conn, "SELECT name, SUM(pgsize) AS bytes FROM dbstat GROUP BY name ORDER BY bytes DESC LIMIT 8", &[])).unwrap_or_default();
    json!({"doctor": crate::cli::doctor(&None).unwrap_or_else(|e| json!({"error": format!("{e:#}")})), "tables": tables})
}

/// Start a background refresh unless one is running.
pub(crate) fn slow_refresh() {
    if SLOW_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let v = slow_compute();
        *SLOW.lock().unwrap_or_else(|e| e.into_inner()) = Some((now_ms(), v));
        SLOW_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

fn slow_get() -> Value {
    let cur = SLOW.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match cur {
        Some((at, v)) => {
            if now_ms() - at > SLOW_TTL_MS {
                slow_refresh();
            }
            v
        }
        None => {
            // not computed yet (the server warms it at start): answer now, the page asks again shortly
            slow_refresh();
            json!({"doctor": {"pending": true, "checks": []}, "tables": []})
        }
    }
}

fn system(st: &Store) -> Value {
    let c = &st.conn;
    let last_seq = one(c, "SELECT COALESCE(MAX(seq),0) FROM events", &[]);
    let slow = slow_get();
    let tables = slow["tables"].clone();
    json!({
        "home": st.home, "schema": store::SCHEMA_VERSION, "version": env!("CARGO_PKG_VERSION"), "durability": store::durability(),
        "doctor": slow["doctor"].clone(),
        "sizes": {"db": fsize(st.home.join("men.db")) + fsize(st.home.join("men.db-wal")), "objects": dir_size(&st.home.join("objects")), "tables": tables},
        "pipeline": {"last_seq": last_seq, "searchable_seq": one(c, "SELECT seq FROM cursors WHERE consumer='fts_events'", &[]),
            "index_backlog": crate::indexer::backlog(st).unwrap_or(0), "spool": crate::journal::spool_backlog(&st.home),
            "degraded": std::fs::read_to_string(st.home.join("DEGRADED")).ok(),
            "scans_running": q(c, "SELECT w.root, s.updated_at FROM scan_state s JOIN worktrees w ON w.id=s.worktree_id WHERE s.status='running'", &[])},
        "backups": q(c, "SELECT id, dest, created_ms, last_seq, objects, bytes, ok FROM backups ORDER BY created_ms DESC LIMIT 8", &[]),
        "auto_backup": {"dest": st.meta_get("auto_backup_dest").ok().flatten().filter(|d| !d.is_empty()),
            "dest2": st.meta_get("auto_backup_dest2").ok().flatten().filter(|d| !d.is_empty()),
            "state2": q(c, "SELECT v, at FROM health WHERE k='auto_backup2'", &[]).into_iter().next(), "hours": st.meta_get("auto_backup_hours").ok().flatten().and_then(|h| h.parse::<i64>().ok()).unwrap_or(24),
            "state": q(c, "SELECT v, at FROM health WHERE k='auto_backup'", &[]).into_iter().next()},
        "counts": {"events": last_seq, "objects": one(c, "SELECT COUNT(*) FROM objects", &[]), "versions": one(c, "SELECT COUNT(*) FROM file_states", &[]),
            "snapshots": one(c, "SELECT COUNT(*) FROM snapshots", &[]), "symbols": one(c, "SELECT COUNT(*) FROM symbols", &[]), "tombstones": one(c, "SELECT COUNT(*) FROM tombstones", &[])},
        "kinds": q(c, "SELECT kind, COUNT(*) AS n FROM events GROUP BY kind ORDER BY n DESC", &[]),
        "bench": bench(),
    })
}

fn bench() -> Value {
    let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let mut cands: Vec<PathBuf> = vec![PathBuf::from("/Volumes/WORK/MEN/engine/docs/results")];
    if let Some(d) = dir {
        cands.push(d.join("../../docs/results"));
    }
    for c in cands {
        if c.exists() {
            let mut out = serde_json::Map::new();
            for n in ["result-10k.json", "result-100k.json", "eval-v1.json", "eval-v2.json"] {
                if let Ok(s) = std::fs::read_to_string(c.join(n)) {
                    if let Ok(mut v) = serde_json::from_str::<Value>(&s) {
                        if let Some(o) = v.as_object_mut() {
                            o.remove("rows");
                        }
                        out.insert(n.trim_end_matches(".json").to_string(), v);
                    }
                }
            }
            return Value::Object(out);
        }
    }
    json!({})
}


/// The user: personal knowledge, and the people, places, machines and accounts MEN has met.
fn me(st: &Store) -> Value {
    let c = &st.conn;
    json!({
        "profile": crate::context::profile(st, 300).unwrap_or_default(),
        "entities": crate::entities::list(st, None, None, 600).unwrap_or_default(),
        "hidden": one(c, "SELECT COUNT(*) FROM entities WHERE pinned<0 AND tombstoned=0", &[]),
    })
}

/// All knowledge across projects, newest first, latest version of each key.
fn kb(st: &Store, p: &std::collections::HashMap<String, String>) -> Value {
    let g = |k: &str| p.get(k).cloned().filter(|v| !v.is_empty());
    let like = g("q").map(|t| format!("%{}%", t.replace('%', "").to_lowercase()));
    json!({"items": q(
        &st.conn,
        "SELECT m.id, m.key, m.version, m.kind, m.title, substr(m.body,1,320) AS body, substr(m.rationale,1,300) AS rationale, m.status, m.provenance, m.origin, m.reviewed,
           m.importance, m.access_count, m.created_ms, m.valid_from_ms, m.scope, m.project_id, p.name AS project,
           (SELECT COUNT(*) FROM memories v WHERE v.key=m.key AND v.tombstoned=0) AS versions
         FROM memories m LEFT JOIN projects p ON p.id=m.project_id
         WHERE m.tombstoned=0 AND m.status IN ('active','proposed','conflict')
           AND m.rid = (SELECT v.rid FROM memories v WHERE v.key=m.key AND v.tombstoned=0 ORDER BY (v.status='active') DESC, (v.status='proposed') DESC, v.version DESC LIMIT 1)
           AND (?1 IS NULL OR m.kind=?1)
           AND (?2 IS NULL OR (?2='personal' AND m.scope='personal') OR (?2='global' AND m.scope='global') OR m.project_id=?2)
           AND (?3 IS NULL OR (?3='auto' AND m.origin LIKE 'auto:%') OR (?3='claude' AND m.origin NOT LIKE 'auto:%' AND m.provenance='model_inference') OR (?3='user' AND m.provenance='user_claim'))
           AND (?4 IS NULL OR (m.origin LIKE 'auto:%' AND (m.reviewed=-1 OR (m.reviewed=0 AND ?6=0))))
           AND (?5 IS NULL OR lower(m.title||' '||m.body||' '||COALESCE(m.rationale,'')) LIKE ?5)
         ORDER BY m.created_ms DESC LIMIT 600",
        &[&g("kind"), &g("project"), &g("origin"), &g("review"), &like, &(crate::review::enabled(st) as i64)],
    ),
    "counts": q(&st.conn, "SELECT kind, COUNT(*) AS n FROM memories WHERE tombstoned=0 AND status='active' GROUP BY kind ORDER BY n DESC", &[]),
    "unreviewed": if crate::review::enabled(st) {
        one(&st.conn, "SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=-1 AND status='active' AND tombstoned=0", &[])
    } else {
        one(&st.conn, "SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=0 AND status='active' AND tombstoned=0", &[])
    },
    "auto_review": crate::review::recent(st)})
}

/// How MEN learns: semantic index, automatic consolidation, its budget and recent runs.
fn brain(st: &Store) -> Value {
    let c = &st.conn;
    json!({
        "semantic": crate::embed::status(st),
        "consolidation": {
            "enabled": crate::consolidate::enabled(st), "limit": crate::consolidate::daily_limit(st), "today": crate::consolidate::calls_today(st),
            "model": crate::consolidate::model(st), "effort": crate::consolidate::effort(st).unwrap_or_else(|| "default".into()),
            "review": crate::review::recent(st), "models": crate::consolidate::MODELS, "efforts": crate::consolidate::EFFORTS,
            "usage": q(c, "SELECT day, calls, chars_in, chars_out, failures FROM llm_usage ORDER BY day DESC LIMIT 14", &[]),
            "recent": q(c, "SELECT c.session_id, c.state, c.note, c.extracted, c.runs, c.updated_ms, p.name AS project FROM consolidation c LEFT JOIN projects p ON p.id=c.project_id ORDER BY c.updated_ms DESC LIMIT 12", &[]),
            "extracted": one(c, "SELECT COUNT(*) FROM memories WHERE origin='auto:llm' AND tombstoned=0", &[]),
        },
        "entities": q(c, "SELECT type, COUNT(*) AS n FROM entities WHERE tombstoned=0 AND pinned>=0 AND (mentions>=2 OR origin<>'auto' OR pinned=1) GROUP BY type ORDER BY n DESC", &[]),
        "origins": q(c, "SELECT COALESCE(origin,'—') AS origin, COUNT(*) AS n FROM memories WHERE tombstoned=0 AND status='active' GROUP BY 1 ORDER BY n DESC", &[]),
        "personal": one(c, "SELECT COUNT(*) FROM memories WHERE scope='personal' AND status='active' AND tombstoned=0", &[]),
    })
}

/// Some identity to write through: the memory's own project, else any project with a worktree.
fn any_ident(st: &Store, pid: Option<&str>) -> Option<crate::ident::Ident> {
    if let Some(i) = pid.filter(|p| !p.is_empty()).and_then(|p| ident_for_project(st, p)) {
        return Some(i);
    }
    let ids: Vec<String> = st.conn.prepare("SELECT p.id FROM projects p ORDER BY (SELECT MAX(observed_ms) FROM events e WHERE e.project_id=p.id) DESC").ok()?.query_map([], |r| r.get(0)).ok()?.flatten().collect();
    ids.iter().find_map(|p| ident_for_project(st, p))
}

fn memory_edit(st: &mut Store, p: &std::collections::HashMap<String, String>) -> anyhow::Result<Value> {
    memory_edit_as(st, p, "user", "ui")
}

/// A new version of an entry; `caller` "user" (the UI) or "model" (the automatic review).
pub(crate) fn memory_edit_as(st: &mut Store, p: &std::collections::HashMap<String, String>, caller: &str, origin: &str) -> anyhow::Result<Value> {
    let g = |k: &str| p.get(k).cloned().unwrap_or_default();
    let cur = crate::knowledge::get_memory(&st.conn, &g("key"))?.ok_or_else(|| anyhow::anyhow!("no entry {}", g("key")))?;
    let id = any_ident(st, cur.project_id.as_deref()).ok_or_else(|| anyhow::anyhow!("no project to write through"))?;
    let pick = |k: &str, d: &str| p.get(k).cloned().unwrap_or_else(|| d.to_string());
    let out = crate::knowledge::remember(
        st,
        &id,
        crate::knowledge::RememberArgs {
            kind: pick("kind", &cur.kind),
            title: pick("title", &cur.title),
            body: pick("body", &cur.body),
            rationale: p.get("rationale").cloned().or(cur.rationale.clone()),
            alternatives: serde_json::from_value(cur.alternatives.clone()).unwrap_or_default(),
            scope: pick("scope", &cur.scope),
            key: Some(cur.key.clone()),
            expected_version: Some(cur.version),
            idem_key: None,
            sources: vec![],
            affects: vec![],
            revalidate_paths: vec![],
            expires_ms: None,
            caller: caller.into(),
            session_id: None,
            task_id: None,
            origin: Some(origin.into()),
            valid_from_ms: None,
        },
    )?;
    Ok(json!({"ok": true, "id": out.id, "key": out.key, "version": out.version}))
}

fn memory_add(st: &mut Store, p: &std::collections::HashMap<String, String>) -> anyhow::Result<Value> {
    let g = |k: &str| p.get(k).cloned().unwrap_or_default();
    let scope = if g("scope").is_empty() { "personal".to_string() } else { g("scope") };
    let id = any_ident(st, p.get("project").map(|s| s.as_str())).ok_or_else(|| anyhow::anyhow!("no project to write through"))?;
    let out = crate::knowledge::remember(
        st,
        &id,
        crate::knowledge::RememberArgs {
            kind: if g("kind").is_empty() { "fact".into() } else { g("kind") },
            title: g("title"),
            body: g("body"),
            rationale: None,
            alternatives: vec![],
            scope,
            key: None,
            expected_version: None,
            idem_key: None,
            sources: vec![],
            affects: vec![],
            revalidate_paths: vec![],
            expires_ms: None,
            caller: "user".into(),
            session_id: None,
            task_id: None,
            origin: Some("ui".into()),
            valid_from_ms: None,
        },
    )?;
    Ok(json!({"ok": true, "id": out.id, "key": out.key}))
}

fn entity_update(st: &Store, p: &std::collections::HashMap<String, String>) -> anyhow::Result<Value> {
    let id = p.get("id").cloned().unwrap_or_default();
    let exists = one(&st.conn, "SELECT COUNT(*) FROM entities WHERE id=? AND tombstoned=0", &[&id]) > 0;
    if !exists {
        anyhow::bail!("unknown entity");
    }
    let now = now_ms();
    if let Some(n) = p.get("name").filter(|n| !n.trim().is_empty()) {
        let old: String = st.conn.query_row("SELECT name FROM entities WHERE id=?", [&id], |r| r.get(0))?;
        if old != *n {
            // the old name stays findable as an alias
            st.conn.execute(
                "UPDATE entities SET name=?2, norm=?3, aliases=(SELECT json_group_array(value) FROM (SELECT value FROM json_each(aliases) UNION SELECT ?4)), updated_ms=?5 WHERE id=?1",
                rusqlite::params![id, n.trim(), crate::entities::norm(n), old, now],
            )?;
        }
    }
    if let Some(t) = p.get("type").filter(|t| crate::entities::TYPES.contains(&t.as_str())) {
        st.conn.execute("UPDATE entities SET type=?2, updated_ms=?3 WHERE id=?1", rusqlite::params![id, t, now])?;
    }
    if let Some(sm) = p.get("summary") {
        st.conn.execute("UPDATE entities SET summary=?2, updated_ms=?3 WHERE id=?1", rusqlite::params![id, crate::policy::redact(sm, "entity").0, now])?;
    }
    if let Some(pin) = p.get("pinned").and_then(|v| v.parse::<i64>().ok()) {
        st.conn.execute("UPDATE entities SET pinned=?2, updated_ms=?3 WHERE id=?1", rusqlite::params![id, pin.clamp(-1, 1), now])?;
    }
    // edited by the user: it is no longer a guess
    st.conn.execute("UPDATE entities SET origin=CASE WHEN origin='auto' THEN 'user' ELSE origin END WHERE id=?1 AND (?2 OR ?3 OR ?4)",
        rusqlite::params![id, p.contains_key("name"), p.contains_key("summary"), p.contains_key("type")])?;
    st.conn.execute("DELETE FROM vectors WHERE ref=?", [&id])?;
    Ok(json!({"ok": true}))
}


/// The brain view: projects, the user, people/machines/sites and recent knowledge as neurons;
/// mentions and ownership as synapses. Small enough to lay out in the browser every load.
fn project_graph(st: &Store, pid: &str) -> Value {
    let c = &st.conn;
    let p = q(c, "SELECT id, name, (SELECT MAX(observed_ms) FROM events e WHERE e.project_id=p.id) AS last_ms FROM projects p WHERE id=?", &[&pid]).into_iter().next().unwrap_or(Value::Null);
    let center = format!("p:{pid}");
    let mut nodes = vec![json!({"id": center, "ref": pid, "t": "project", "center": true, "label": p["name"], "w": 3.0, "last_ms": p["last_ms"]})];
    let mut links: Vec<Value> = vec![];
    for e in q(c, "SELECT x.id, x.type, x.name, COUNT(*) AS n, MAX(m.at_ms) AS last_ms FROM entity_mentions m JOIN entities x ON x.id=m.entity_id
        WHERE m.project_id=? AND x.tombstoned=0 AND x.pinned>=0 AND (x.mentions>=2 OR x.origin<>'auto' OR x.pinned=1) GROUP BY x.id ORDER BY n DESC LIMIT 45", &[&pid]) {
        let eid = e["id"].as_str().unwrap_or("");
        nodes.push(json!({"id": format!("e:{eid}"), "ref": eid, "t": e["type"], "label": e["name"], "w": (1.0 + e["n"].as_f64().unwrap_or(0.0)).ln(), "last_ms": e["last_ms"]}));
        links.push(json!({"s": center, "t": format!("e:{eid}"), "w": 0.6}));
    }
    for m in q(c, "SELECT id, key, kind, title, importance, created_ms FROM memories WHERE project_id=? AND tombstoned=0 AND status='active' AND kind<>'instruction'
        ORDER BY importance DESC, created_ms DESC LIMIT 110", &[&pid]) {
        let key = m["key"].as_str().unwrap_or("");
        nodes.push(json!({"id": format!("m:{key}"), "ref": key, "pid": pid, "t": "memory", "kind": m["kind"], "label": m["title"], "w": m["importance"].as_f64().unwrap_or(1.0) / 3.0, "last_ms": m["created_ms"]}));
        let ents = q(c, "SELECT entity_id FROM entity_mentions WHERE ref=? LIMIT 3", &[&m["id"].as_str().unwrap_or("")]);
        if ents.is_empty() {
            links.push(json!({"s": center, "t": format!("m:{key}"), "w": 0.4}));
        }
        for e in ents {
            links.push(json!({"s": format!("e:{}", e["entity_id"].as_str().unwrap_or("")), "t": format!("m:{key}"), "w": 0.8}));
        }
    }
    let ids: std::collections::HashSet<String> = nodes.iter().filter_map(|n| n["id"].as_str().map(String::from)).collect();
    // a memory whose only entities are not shown hangs off the project
    let mut extra = vec![];
    for l in &links {
        if !ids.contains(l["s"].as_str().unwrap_or("")) {
            extra.push(json!({"s": center, "t": l["t"], "w": 0.4}));
        }
    }
    links.extend(extra);
    links.retain(|l| ids.contains(l["s"].as_str().unwrap_or("")) && ids.contains(l["t"].as_str().unwrap_or("")));
    json!({"nodes": nodes, "links": links, "brief": crate::context::brief(st, pid, 7).unwrap_or_default()})
}

fn graph(st: &Store) -> Value {
    let c = &st.conn;
    let now = now_ms();
    let mut nodes: Vec<Value> = vec![json!({"id": "me", "t": "me", "center": true, "label": "Me", "w": 1.0})];
    let mut links: Vec<Value> = vec![];
    let projects = q(c, "SELECT p.id, p.name, (SELECT COUNT(*) FROM events e WHERE e.project_id=p.id) AS n,
        (SELECT COUNT(*) FROM events e WHERE e.project_id=p.id AND e.observed_ms>=?1) AS hot,
        (SELECT MAX(observed_ms) FROM events e WHERE e.project_id=p.id) AS last_ms,
        (SELECT COUNT(*) FROM memories m WHERE m.project_id=p.id AND m.status='active' AND m.tombstoned=0) AS mem
        FROM projects p", &[&(now - 86_400_000)]);
    for p in &projects {
        let pid = p["id"].as_str().unwrap_or("");
        nodes.push(json!({"id": format!("p:{pid}"), "ref": pid, "t": "project", "label": p["name"], "w": (1.0 + p["n"].as_f64().unwrap_or(0.0)).ln(),
            "hot": p["hot"], "last_ms": p["last_ms"], "mem": p["mem"]}));
        links.push(json!({"s": "me", "t": format!("p:{pid}"), "w": 0.4}));
    }
    let ents = q(c, "SELECT id, type, name, mentions, last_seen_ms, summary FROM entities WHERE tombstoned=0 AND pinned>=0 AND (mentions>=3 OR origin<>'auto' OR pinned=1)
        ORDER BY pinned DESC, (origin<>'auto') DESC, mentions DESC LIMIT 70", &[]);
    for e in &ents {
        let eid = e["id"].as_str().unwrap_or("");
        nodes.push(json!({"id": format!("e:{eid}"), "ref": eid, "t": e["type"], "label": e["name"], "w": (1.0 + e["mentions"].as_f64().unwrap_or(0.0)).ln(), "last_ms": e["last_seen_ms"]}));
        let ps = q(c, "SELECT project_id, COUNT(*) AS n FROM entity_mentions WHERE entity_id=? AND project_id IS NOT NULL GROUP BY project_id ORDER BY n DESC LIMIT 3", &[&eid]);
        if ps.is_empty() {
            links.push(json!({"s": "me", "t": format!("e:{eid}"), "w": 0.6}));
        }
        for p in ps {
            links.push(json!({"s": format!("p:{}", p["project_id"].as_str().unwrap_or("")), "t": format!("e:{eid}"), "w": (1.0 + p["n"].as_f64().unwrap_or(0.0)).ln() / 3.0}));
        }
    }
    let mems = q(c, "SELECT m.id, m.key, m.kind, m.title, m.project_id, m.scope, m.importance, m.created_ms FROM memories m
        WHERE m.tombstoned=0 AND m.status='active' AND m.kind<>'instruction' AND (m.scope='personal' OR m.created_ms>=?1 OR m.importance>=3.5)
        ORDER BY m.created_ms DESC LIMIT 90", &[&(now - 14 * 86_400_000)]);
    for m in &mems {
        let key = m["key"].as_str().unwrap_or("");
        nodes.push(json!({"id": format!("m:{key}"), "ref": key, "pid": m["project_id"], "t": "memory", "kind": m["kind"], "label": m["title"], "w": m["importance"].as_f64().unwrap_or(1.0) / 3.0, "last_ms": m["created_ms"]}));
        let owner = m["project_id"].as_str().map(|p| format!("p:{p}")).unwrap_or_else(|| "me".into());
        links.push(json!({"s": owner, "t": format!("m:{key}"), "w": 0.5}));
        for e in q(c, "SELECT entity_id FROM entity_mentions WHERE ref=? LIMIT 4", &[&m["id"].as_str().unwrap_or("")]) {
            links.push(json!({"s": format!("e:{}", e["entity_id"].as_str().unwrap_or("")), "t": format!("m:{key}"), "w": 0.8}));
        }
    }
    let ids: std::collections::HashSet<String> = nodes.iter().filter_map(|n| n["id"].as_str().map(String::from)).collect();
    links.retain(|l| ids.contains(l["s"].as_str().unwrap_or("")) && ids.contains(l["t"].as_str().unwrap_or("")));
    let kinds = q(c, "SELECT kind, COUNT(*) AS n FROM memories WHERE tombstoned=0 AND status='active' GROUP BY kind ORDER BY n DESC", &[]);
    let day: i64 = 86_400_000;
    let start = (now / day - 13) * day;
    let activity = q(c, "SELECT (observed_ms/86400000) AS d, SUM(kind='user_prompt') AS prompts, SUM(kind IN ('tool_ok','tool_fail')) AS actions, SUM(kind='remember') AS learned
        FROM events WHERE observed_ms>=? GROUP BY 1 ORDER BY 1", &[&start]);
    json!({"nodes": nodes, "links": links, "kinds": kinds, "activity": activity, "start_day": start / day,
        "totals": {"memories": one(c, "SELECT COUNT(*) FROM memories WHERE tombstoned=0 AND status='active'", &[]),
                   "entities": one(c, "SELECT COUNT(*) FROM entities WHERE tombstoned=0 AND pinned>=0 AND (mentions>=2 OR origin<>'auto' OR pinned=1)", &[]),
                   "events": one(c, "SELECT COALESCE(MAX(seq),0) FROM events", &[]), "projects": projects.len()}})
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn params_of(query: &str) -> std::collections::HashMap<String, String> {
    query.split('&').filter_map(|kv| kv.split_once('=').map(|(k, v)| (url_decode(k), url_decode(v)))).collect()
}

/// Identity of the project's worktree to show: the requested one, else the one with the most recent
/// journal activity (not merely the most recently scanned).
fn ident_for(st: &Store, pid: &str, wt: &str) -> Option<crate::ident::Ident> {
    let roots: Vec<(String, String)> = st
        .conn
        .prepare("SELECT w.id, w.root FROM worktrees w WHERE w.project_id=? ORDER BY (SELECT COALESCE(MAX(e.observed_ms),0) FROM events e WHERE e.worktree_id=w.id) DESC, w.last_seen DESC")
        .ok()?
        .query_map([pid], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?
        .flatten()
        .collect();
    roots
        .iter()
        .filter(|(id, _)| wt.is_empty() || id == wt)
        .find_map(|(_, r)| crate::ident::resolve(st, std::path::Path::new(r)).ok().flatten())
}

fn ident_for_project(st: &Store, pid: &str) -> Option<crate::ident::Ident> {
    ident_for(st, pid, "")
}

fn err(m: impl std::fmt::Display) -> Value {
    json!({"error": m.to_string()})
}

/// Does memory help: the quiet trial over every project, the proven recipes, what is switched on.
fn impact(st: &Store) -> Value {
    let off = crate::hooks::features_off(st);
    let recipes = q(
        &st.conn,
        "SELECT m.key, m.title, m.body, m.created_ms, m.penalty, m.project_id, p.name AS project FROM memories m LEFT JOIN projects p ON p.id=m.project_id
         WHERE m.kind='recipe' AND m.status='active' AND m.tombstoned=0 ORDER BY m.created_ms DESC LIMIT 40",
        &[],
    );
    json!({"trial": crate::trial::report(st, None).unwrap_or(Value::Null), "recipes": recipes,
        "recipes_total": one(&st.conn, "SELECT COUNT(*) FROM memories WHERE kind='recipe' AND status='active' AND tombstoned=0", &[]),
        "features": crate::hooks::FEATURES.iter().map(|(n, what)| json!({"name": n, "what": what, "on": !off.split(',').any(|x| x == *n)})).collect::<Vec<_>>()})
}

fn route(method: &str, path: &str, query: &str, token_ok: bool, local: bool) -> (u16, &'static str, Vec<u8>) {
    let js = |v: Value| (200u16, "application/json; charset=utf-8", serde_json::to_vec(&v).unwrap_or_default());
    if path == "/icon.svg" {
        return (200, "image/svg+xml", ICON.as_bytes().to_vec());
    }
    if path == "/" || path == "/index.html" {
        return (200, "text/html; charset=utf-8", PAGE.replace("__MEN_TOKEN__", TOKEN.get().map(|s| s.as_str()).unwrap_or("")).into_bytes());
    }
    let mut st = match Store::open(2000) {
        Ok(s) => s,
        Err(e) => return js(err(format!("{e:#}"))),
    };
    let p = params_of(query);
    let g = |k: &str| p.get(k).cloned().unwrap_or_default();
    let pid = g("project");
    if method == "POST" && !token_ok {
        return (403, "application/json; charset=utf-8", br#"{"error":"missing page token"}"#.to_vec());
    }
    match (method, path) {
        ("GET", "/api/home") => js(home(&st)),
        ("GET", "/api/project") => js(project(&st, &g("id"))),
        ("GET", "/api/timeline") => js(timeline(&st, &p)),
        ("GET", "/api/knowledge") => js(knowledge(&st, &pid)),
        ("GET", "/api/tests") => js(json!({"tests": tests_by_signature(&st.conn, &pid, 12)})),
        ("GET", "/api/impact") => js(impact(&st)),
        ("POST", "/api/impact/hold_back") => js(match g("n").parse::<i64>() {
            Ok(n) if (0..=50).contains(&n) => crate::trial::set_percent(&st, n).map(|_| json!({"ok": true})).unwrap_or_else(|e| err(&e.to_string())),
            _ => err("0 to 50"),
        }),
        ("POST", "/api/impact/feature") => js(crate::hooks::set_feature(&st, &g("name"), g("on") == "1").map(|_| json!({"ok": true})).unwrap_or_else(|e| err(&e.to_string()))),
        ("GET", "/api/system") => js(system(&st)),
        // read-only: where stored content would be redacted by today's secret rules (never the values)
        ("GET", "/api/audit") => js(crate::cli::audit_secrets(&st, None).unwrap_or_else(|e| err(e.to_string()))),
        ("GET", "/api/item") => js(match ident_for_project(&st, &pid) {
            Some(id) => crate::mcp::read(&st, &id, &g("id"), 80_000, 0).unwrap_or_else(|e| err(format!("{e:#}"))),
            None => err("project has no available worktree"),
        }),
        ("GET", "/api/files") => js(match ident_for(&st, &pid, &g("wt")) {
            Some(id) => files(&st, &id, &g("q")),
            None => err("project has no available worktree"),
        }),
        ("GET", "/api/file") => js(match ident_for(&st, &pid, &g("wt")) {
            Some(id) => {
                let path = g("path");
                let mut hist = crate::snapshot::history(&st, &id.worktree_id, &path).unwrap_or_default();
                hist.dedup_by(|b, a| a.object == b.object && a.status == b.status); // identical consecutive captures are one version
                let seq = p.get("seq").and_then(|x| x.parse::<i64>().ok());
                let cur = file_content(&st, &id, &path, seq);
                let diff = match (p.get("from").and_then(|x| x.parse::<i64>().ok()), &cur) {
                    (Some(f), Some((v, text))) => file_content(&st, &id, &path, Some(f)).map(|(fv, ft)| {
                        crate::cli::unified(&ft, text, &format!("{} · {}", fv.snap_id, &fv.created_at[..16]), &format!("{} · {}", v.snap_id, &v.created_at[..16]))
                    }),
                    _ => None,
                };
                json!({"path": path, "history": hist, "version": cur.as_ref().map(|c| &c.0), "content": cur.as_ref().map(|c| &c.1), "diff": diff})
            }
            None => err("project has no available worktree"),
        }),
        ("GET", "/api/search") => js(match ident_for(&st, &pid, &g("wt")) {
            Some(id) => {
                let _ = crate::indexer::drain_events(&mut st, 5000);
                crate::recall::recall(
                    &st,
                    &id,
                    &crate::recall::RecallArgs {
                        query: &g("q"),
                        kind: p.get("type").map(|s| s.as_str()).filter(|s| !s.is_empty()),
                        scope: "project",
                        as_of: p.get("as_of").filter(|s| !s.is_empty()).and_then(|w| crate::util::parse_when(w)),
                        budget: 6000,
                        cursor: 0,
                        limit: 24,
                        lexical_only: false,
                    },
                )
                .unwrap_or_else(|e| err(format!("{e:#}")))
            }
            None => err("project has no available worktree"),
        }),
        ("POST", "/api/handoff") => js(match ident_for(&st, &pid, &g("wt")) {
            Some(mut id) => crate::handoff::resume(
                &mut st,
                &mut id,
                crate::handoff::ResumeOpts { task: p.get("task").map(|s| s.as_str()).filter(|s| !s.is_empty()), session: None, prompt: None, budget_tokens: 6000, record_delivery: false, bind: false },
            )
            .map(|h| serde_json::to_value(h).unwrap_or_default())
            .unwrap_or_else(|e| err(format!("{e:#}"))),
            None => err("project has no available worktree"),
        }),
        // ---- vault: only in this computer's own `men ui`, never through a hub ----
        (_, x) if x.starts_with("/api/vault") && !local => js(err("The vault is only available in the MEN interface on the computer it belongs to.")),
        ("GET", "/api/vault") => {
            let q = g("q");
            let old = g("old") == "1";
            let entries = if q.trim().is_empty() { crate::vault::list(if pid.is_empty() { None } else { Some(pid.as_str()) }, old, 2000) } else { crate::vault::find(&q, if pid.is_empty() { None } else { Some(pid.as_str()) }, old, 200) };
            js(json!({"stats": crate::vault::stats(), "entries": entries.unwrap_or_default(), "log": crate::vault::reveals(12).unwrap_or_default()}))
        }
        ("POST", "/api/vault/reveal") => js(match crate::vault::reveal(&g("id"), "user", None, "ui") {
            Ok((m, v)) => json!({"ok": true, "entry": m, "value": v}),
            Err(e) => err(format!("{e:#}")),
        }),
        ("POST", "/api/vault/rm") => js(match crate::vault::remove(&g("id")) {
            Ok(b) => json!({"ok": b}),
            Err(e) => err(format!("{e:#}")),
        }),
        ("POST", "/api/vault/note") => js(match crate::vault::set_note(&g("id"), &crate::policy::redact(&g("note"), "note").0) {
            Ok(b) => json!({"ok": b}),
            Err(e) => err(format!("{e:#}")),
        }),
        ("POST", "/api/vault/mode") if ["prompt", "always", "never"].contains(&g("mode").as_str()) => js(match crate::vault::set_setting("reveal", &g("mode")) {
            Ok(_) => json!({"ok": true}),
            Err(e) => err(format!("{e:#}")),
        }),
        ("POST", "/api/vault/import") => js(crate::vault::backfill(&st, false).unwrap_or_else(|e| err(format!("{e:#}")))),
        // ---- user actions (token-protected) ----
        ("POST", "/api/rule/confirm") => js(match crate::knowledge::confirm_rule(&mut st, &g("key"), "ui") {
            Ok(m) => json!({"ok": true, "key": m.key, "title": m.title}),
            Err(e) => err(format!("{e:#}")),
        }),
        ("POST", "/api/rule/retract") => {
            let n = st.conn.execute("UPDATE memories SET status='retracted', superseded_ms=? WHERE key=? AND kind='instruction' AND status IN ('active','proposed')", rusqlite::params![now_ms(), g("key")]).unwrap_or(0);
            js(json!({"ok": n > 0}))
        }
        ("POST", "/api/memory/scope") => {
            // narrow a global memory to one project (or widen back): a user decision about where it applies
            let to_global = g("scope") == "global";
            let exists = one(&st.conn, "SELECT COUNT(*) FROM projects WHERE id=?", &[&pid]) > 0;
            if !to_global && !exists {
                return js(err("unknown project"));
            }
            let n = if to_global {
                st.conn.execute("UPDATE memories SET scope='global', project_id=NULL WHERE key=?", rusqlite::params![g("key")])
            } else {
                st.conn.execute("UPDATE memories SET scope='project', project_id=? WHERE key=?", rusqlite::params![pid, g("key")])
            }
            .unwrap_or(0);
            let _ = st.conn.execute("UPDATE fts_mem SET project=? WHERE ref IN (SELECT id FROM memories WHERE key=?)", rusqlite::params![if to_global { None } else { Some(pid.clone()) }, g("key")]);
            js(json!({"ok": n > 0}))
        }
        ("POST", "/api/memory/scope_origin") => {
            // the user's one-click decision: every global fact/decision goes back to the project it was written in
            // (rules are left alone — each rule's scope is confirmed individually)
            let r = (|| -> anyhow::Result<usize> {
                let tx = rusqlite::Transaction::new_unchecked(&st.conn, rusqlite::TransactionBehavior::Immediate)?;
                tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS _mv(id TEXT PRIMARY KEY, pid TEXT); DELETE FROM _mv;")?;
                tx.execute(
                    "INSERT INTO _mv SELECT m.id, w.project_id FROM memories m JOIN worktrees w ON w.id=m.worktree_id
                     WHERE m.scope='global' AND m.kind<>'instruction' AND m.tombstoned=0",
                    [],
                )?;
                let n = tx.execute("UPDATE memories SET scope='project', project_id=(SELECT pid FROM _mv WHERE _mv.id=memories.id) WHERE id IN (SELECT id FROM _mv)", [])?;
                tx.execute("UPDATE fts_mem SET project=(SELECT pid FROM _mv WHERE _mv.id=fts_mem.ref) WHERE ref IN (SELECT id FROM _mv)", [])?;
                tx.execute_batch("DELETE FROM _mv;")?;
                tx.commit()?;
                Ok(n)
            })();
            match r {
                Ok(n) => js(json!({"ok": true, "moved": n})),
                Err(e) => js(err(&e.to_string())),
            }
        }
        ("GET", "/api/me") => js(me(&st)),
        ("GET", "/api/graph") if !pid.is_empty() => js(project_graph(&st, &pid)),
        ("GET", "/api/graph") => js(graph(&st)),
        ("GET", "/api/memmeta") => js(q(&st.conn, "SELECT m.origin, m.reviewed, m.importance, m.access_count, m.last_access_ms, m.valid_from_ms, m.expires_ms, m.status, m.penalty, m.scope, m.project_id, p.name AS project,
            (SELECT COUNT(DISTINCT session_id) FROM delivered WHERE item='mem:'||m.key) AS shown, (SELECT COUNT(DISTINCT session_id) FROM delivered WHERE item='use:'||m.key AND item_ver='used') AS used,
            (SELECT COUNT(DISTINCT session_id) FROM delivered WHERE item='use:'||m.key AND item_ver='unrelated') AS in_vain FROM memories m LEFT JOIN projects p ON p.id=m.project_id WHERE m.key=? AND m.tombstoned=0 ORDER BY m.version DESC LIMIT 1", &[&g("key")]).into_iter().next().unwrap_or(Value::Null)),
        ("GET", "/api/kb") => js(kb(&st, &p)),
        ("GET", "/api/brain") => js(brain(&st)),
        ("GET", "/api/remote") => js(crate::remote::status(&st)),
        ("POST", "/api/forget_request") => js(forget_request(&mut st, &g("id"), &g("action")).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/remote/sync") => js(crate::remote::sync(&mut st).unwrap_or_else(|e| json!({"error": format!("{e:#}")}))),
        ("GET", "/api/entity") => js(crate::entities::card(&st, &g("id")).ok().flatten().unwrap_or_else(|| err("unknown entity"))),
        ("GET", "/api/entities") if p.contains_key("ask") => js(json!({"items": crate::entities::search(&st, &g("ask"), 4).unwrap_or_default()})),
        ("GET", "/api/entities") => js(json!({"items": crate::entities::list(&st, p.get("type").map(|s| s.as_str()).filter(|s| !s.is_empty()), p.get("q").map(|s| s.as_str()).filter(|s| !s.is_empty()), p.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50)).unwrap_or_default()})),
        ("GET", "/api/timeline_when") => js(match crate::context::range_of(&g("when"), now_ms()) {
            Some((a, b)) => crate::context::timeline(&st, p.get("project").map(|s| s.as_str()).filter(|s| !s.is_empty()), a, b, None, 200).unwrap_or_else(|e| err(e)),
            None => err("unrecognized time period"),
        }),
        ("POST", "/api/review/run") => js(crate::review::run(&mut st).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/review/restore") => js(crate::review::restore(&mut st, &g("key")).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/memory/review") => {
            let n = st.conn.execute("UPDATE memories SET reviewed=1 WHERE key=? AND tombstoned=0", rusqlite::params![g("key")]).unwrap_or(0);
            js(json!({"ok": n > 0}))
        }
        ("POST", "/api/memory/review_all") => {
            let n = st.conn.execute("UPDATE memories SET reviewed=1 WHERE origin LIKE 'auto:%' AND reviewed IN (0,-1) AND tombstoned=0", []).unwrap_or(0);
            js(json!({"ok": true, "n": n}))
        }
        ("POST", "/api/memory/dismiss") => {
            // the user says it is wrong or not worth keeping: it leaves recall and handoff, history keeps it
            let ids: Vec<String> = st.conn.prepare("SELECT id FROM memories WHERE key=? AND status IN ('active','proposed','conflict')").and_then(|mut s| s.query_map([g("key")], |r| r.get(0)).map(|r| r.flatten().collect())).unwrap_or_default();
            for i in &ids {
                let _ = st.conn.execute("DELETE FROM fts_mem WHERE ref=?", [i]);
                let _ = st.conn.execute("DELETE FROM vectors WHERE ref=?", [i]);
            }
            let n = st.conn.execute("UPDATE memories SET status='retracted', superseded_ms=?, reviewed=1 WHERE key=? AND status IN ('active','proposed','conflict')", rusqlite::params![now_ms(), g("key")]).unwrap_or(0);
            js(json!({"ok": n > 0}))
        }
        ("GET", "/api/memory/similar") => js(similar(&st, &g("key")).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/memory/merge") => js(merge(&mut st, &g("key"), &g("into")).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/memory/edit") => js(memory_edit(&mut st, &p).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/memory/add") => js(memory_add(&mut st, &p).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/entity/update") => js(entity_update(&st, &p).unwrap_or_else(|e| err(format!("{e:#}")))),
        ("POST", "/api/settings") => {
            let (k, v) = (g("k"), g("v"));
            let ok = match k.as_str() {
                "llm_consolidation" => ["on", "off"].contains(&v.as_str()),
                "llm_daily_limit" => v.parse::<i64>().map(|n| (1..=500).contains(&n)).unwrap_or(false),
                "auto_review" => ["on", "off"].contains(&v.as_str()),
                "llm_model" | "review_model" => crate::consolidate::MODELS.contains(&v.as_str()),
                "llm_effort" | "review_effort" => crate::consolidate::EFFORTS.contains(&v.as_str()),
                _ => false,
            };
            if !ok {
                return js(err("unknown setting or value"));
            }
            js(match st.meta_set(&k, &v) {
                Ok(_) => json!({"ok": true}),
                Err(e) => err(e),
            })
        }
        ("POST", "/api/task/status") => {
            let s = g("status");
            if !["open", "done", "abandoned"].contains(&s.as_str()) {
                return js(err("status: open|done|abandoned"));
            }
            let n = st.conn.execute("UPDATE tasks SET status=?, updated_ms=? WHERE id=?", rusqlite::params![s, now_ms(), g("id")]).unwrap_or(0);
            js(json!({"ok": n > 0}))
        }
        ("POST", "/api/backup") => {
            let dest = match p.get("dest").filter(|d| !d.is_empty()) {
                Some(d) => Some(d.clone()),
                None => st.conn.query_row("SELECT dest FROM backups WHERE ok=1 ORDER BY created_ms DESC LIMIT 1", [], |r| r.get::<_, String>(0)).ok(),
            };
            js(match dest {
                Some(d) => crate::backup::backup(&mut st, std::path::Path::new(&d)).map(|mut v| {
                    v["dest"] = json!(d);
                    v
                }).unwrap_or_else(|e| err(format!("{e:#}"))),
                None => err("specify a destination (there is no previous backup yet)"),
            })
        }
        ("POST", "/api/backup/auto") => {
            // second destination: dest2=<path> sets it, dest2="" (with second=1) removes it
            if g("second") == "1" {
                let d = p.get("dest2").cloned().unwrap_or_default();
                if !d.is_empty() && !std::path::Path::new(&d).is_absolute() {
                    return js(err("the second destination must be an absolute path"));
                }
                let _ = st.meta_set("auto_backup_dest2", &d);
                return js(json!({"ok": true, "dest2": if d.is_empty() { Value::Null } else { json!(d) }}));
            }
            // enable (dest given, or the last backup's destination) / disable (off=1)
            if g("off") == "1" {
                let _ = st.meta_set("auto_backup_dest", "");
                return js(json!({"ok": true, "enabled": false}));
            }
            let dest = match p.get("dest").filter(|d| !d.is_empty()) {
                Some(d) => Some(d.clone()),
                None => st.conn.query_row("SELECT dest FROM backups WHERE ok=1 ORDER BY created_ms DESC LIMIT 1", [], |r| r.get::<_, String>(0)).ok(),
            };
            js(match dest {
                Some(d) => {
                    let _ = st.meta_set("auto_backup_dest", &d);
                    let _ = st.meta_set("auto_backup_hours", &p.get("hours").and_then(|h| h.parse::<i64>().ok()).unwrap_or(24).max(1).to_string());
                    json!({"ok": true, "enabled": true, "dest": d})
                }
                None => err("make one backup first (men backup <destination>) so MEN knows where to save"),
            })
        }
        ("POST", "/api/export") => js(match ident_for_project(&st, &pid) {
            Some(id) => match crate::export::export(&mut st, &id).and_then(|e| crate::export::export_now(&mut st, &id).map(|_| e)) {
                Ok(e) => json!({"ok": true, "dir": e.dir, "written": e.written, "unchanged": e.unchanged}),
                Err(e) => err(format!("{e:#}")),
            },
            None => err("project has no available worktree"),
        }),
        _ => (404, "text/plain", b"not found".to_vec()),
    }
}

/// Server-sent events: one tiny message whenever the journal grows (the page then refetches).
fn stream(mut s: TcpStream) -> Result<()> {
    write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\n")?;
    s.flush()?;
    let mut last = -1i64;
    let mut idle = 0;
    loop {
        let cur = Store::open(500).ok().map(|st| one(&st.conn, "SELECT COALESCE(MAX(seq),0) FROM events", &[]) * 1000 + crate::indexer::backlog(&st).unwrap_or(0).min(999)).unwrap_or(last);
        if cur != last {
            last = cur;
            idle = 0;
            write!(s, "data: {{\"seq\":{}}}\n\n", cur / 1000)?;
        } else {
            idle += 1;
            if idle % 15 == 0 {
                write!(s, ": ping\n\n")?;
            }
        }
        s.flush()?;
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
}

/// One header line, bounded in size and by an overall deadline (a client that trickles bytes or
/// never sends a newline cannot pin a thread or grow memory).
fn read_line_bounded(r: &mut BufReader<TcpStream>, out: &mut String, deadline: std::time::Instant, budget: &mut usize) -> Result<usize> {
    let mut bytes: Vec<u8> = vec![];
    loop {
        if std::time::Instant::now() > deadline {
            anyhow::bail!("request timeout");
        }
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if take > *budget {
            anyhow::bail!("request headers too large");
        }
        *budget -= take;
        bytes.extend_from_slice(&buf[..take]);
        r.consume(take);
        if done {
            break;
        }
    }
    *out = String::from_utf8_lossy(&bytes).into_owned();
    Ok(bytes.len())
}

static CONNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_CONNS: usize = 200;
struct ConnGuard;
impl Drop for ConnGuard {
    fn drop(&mut self) {
        CONNS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn handle(mut s: TcpStream, port: u16) -> Result<()> {
    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    s.set_write_timeout(Some(std::time::Duration::from_secs(20)))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut budget = 64 * 1024usize;
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    read_line_bounded(&mut r, &mut line, deadline, &mut budget)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (mut host, mut origin, mut token) = (String::new(), String::new(), String::new());
    let mut clen = 0usize;
    loop {
        let mut h = String::new();
        if read_line_bounded(&mut r, &mut h, deadline, &mut budget)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        let (k, v) = h.split_once(':').unwrap_or((&h, ""));
        match k.trim().to_ascii_lowercase().as_str() {
            "host" => host = v.trim().to_string(),
            "origin" => origin = v.trim().to_string(),
            "x-men-token" => token = v.trim().to_string(),
            "content-length" => clen = v.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    if clen > 0 {
        let mut b = vec![0u8; clen.min(65536)];
        let _ = r.read_exact(&mut b);
    }
    // DNS-rebinding guard: only our own loopback host names.
    let mut allowed = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}"), format!("men.localhost:{port}")];
    allowed.extend(["127.0.0.1".to_string(), "localhost".to_string(), "men.localhost".to_string()]);
    let ok_host = allowed.contains(&host.to_ascii_lowercase());
    let origin_host = origin.split("://").nth(1).unwrap_or("").to_ascii_lowercase();
    let ok_origin = origin.is_empty() || allowed.contains(&origin_host);
    let token_ok = ok_origin && !token.is_empty() && Some(&token) == TOKEN.get();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    if ok_host && method == "GET" && path == "/api/stream" {
        return stream(s);
    }
    let (code, ctype, body) = if !ok_host { (403, "text/plain", b"forbidden host".to_vec()) } else { route(&method, path, query, token_ok, true) };
    let status = match code {
        200 => "OK",
        403 => "Forbidden",
        _ => "Not Found",
    };
    write!(
        s,
        "HTTP/1.1 {code} {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'self' 'unsafe-inline'; img-src 'self' data:\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(&body)?;
    Ok(())
}

/// Periodic maintenance in the resident process: embed new memories/events/symbols/entities.
fn background_loop(home: PathBuf) {
    std::thread::sleep(std::time::Duration::from_secs(3));
    loop {
        if let Ok(mut st) = Store::open_at(&home, 5000) {
            if crate::embed::installed(&home) {
                let n = crate::embed::index_pending(&mut st, crate::embed::Mode::Local, 4096, 20_000).unwrap_or(0);
                if n > 0 {
                    crate::store::set_health(&st.conn, "vectors", &format!("ok (+{n})"));
                    continue; // more may be pending: next batch right away
                }
            }
            let _ = crate::maintain::tick(&mut st);
        }
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
}

pub fn serve(port: u16, open: bool) -> Result<()> {
    let l = TcpListener::bind(("127.0.0.1", port))?;
    let _ = TOKEN.set(format!("{:016x}{:016x}", crate::util::rand_u64(), crate::util::rand_u64()));
    let url = if port == 80 { "http://men.localhost/".to_string() } else { format!("http://men.localhost:{port}/") };
    eprintln!("MEN UI: {url}  (local only, Ctrl+C to quit)  storage: {}", store::home().display());
    if open {
        let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(&url).spawn();
    }
    // The UI process is the long-lived one: it hosts the resident encoder for hooks/MCP/drain and keeps
    // vectors (and the knowledge maintenance that needs them) up to date in the background.
    let home = store::home();
    crate::embed::set_mode(crate::embed::Mode::Local);
    crate::embed::serve_socket(home.clone());
    crate::daemon::serve(home.clone());
    std::thread::spawn(move || background_loop(home));
    slow_refresh();
    for c in l.incoming().flatten() {
        // bounded: beyond the cap a connection is closed at once instead of exhausting threads/fds
        if CONNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= MAX_CONNS {
            CONNS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            continue;
        }
        let guard = ConnGuard;
        let spawned = std::thread::Builder::new().spawn(move || {
            let _guard = guard;
            let _ = handle(c, port);
        });
        if spawned.is_err() {
            // the closure (and its guard) was dropped with the failed spawn; keep serving
            continue;
        }
    }
    let _ = iso(0);
    Ok(())
}

/// Entries that say (nearly) the same as `key`: candidates to merge it into (meaning first, words as fallback).
pub(crate) fn similar(st: &Store, key: &str) -> Result<Value> {
    let (mid, title, body, rationale, project): (String, String, String, Option<String>, Option<String>) = st.conn.query_row(
        "SELECT id, title, body, rationale, project_id FROM memories WHERE key=? AND tombstoned=0 ORDER BY version DESC LIMIT 1",
        [key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let mut cands: Vec<(String, f32)> = vec![];
    let text = crate::embed::memory_text(&title, &body, rationale.as_deref());
    if let Some(v) = crate::embed::query_vec(&st.home, &text, crate::embed::mode()) {
        let projects: Vec<String> = project.iter().cloned().collect();
        cands = crate::embed::nearest(st, &v, &projects, &["memory"], 12)?.into_iter().filter(|(r, _, c)| r != &mid && *c >= 0.55).map(|(r, _, c)| (r, c)).collect();
    }
    if cands.is_empty() {
        // words: the three longest words of the title
        let mut w: Vec<&str> = title.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 4).collect();
        w.sort_by_key(|x| std::cmp::Reverse(x.len()));
        let qs = w.iter().take(3).map(|x| format!("\"{x}\"")).collect::<Vec<_>>().join(" OR ");
        if !qs.is_empty() {
            let mut s = st.conn.prepare("SELECT ref FROM fts_mem WHERE fts_mem MATCH ? AND kind LIKE 'memory:%' LIMIT 12")?;
            cands = s.query_map([qs], |r| r.get::<_, String>(0))?.flatten().filter(|r| r != &mid).map(|r| (r, 0.0)).collect();
        }
    }
    let mut out = vec![];
    for (r, c) in cands {
        let row = q(&st.conn, "SELECT m.id, m.key, m.kind, m.title, m.scope, m.project_id, p.name AS project, m.created_ms FROM memories m LEFT JOIN projects p ON p.id=m.project_id WHERE m.id=? AND m.status='active' AND m.tombstoned=0", &[&r]);
        if let Some(mut x) = row.into_iter().next() {
            if x["key"] != key {
                x["similarity"] = json!(c);
                out.push(x);
            }
        }
        if out.len() >= 5 {
            break;
        }
    }
    Ok(json!({"key": key, "candidates": out}))
}

/// Merge `key` into `into`: the duplicate leaves recall (history keeps it, linked as duplicate_of).
pub(crate) fn merge(st: &mut Store, key: &str, into: &str) -> Result<Value> {
    if key == into || into.is_empty() {
        bail!("pick another entry to merge into");
    }
    let target: String = st.conn.query_row("SELECT id FROM memories WHERE key=? AND status='active' AND tombstoned=0 ORDER BY version DESC LIMIT 1", [into], |r| r.get(0))?;
    let ids: Vec<String> = st.conn.prepare("SELECT id FROM memories WHERE key=? AND status IN ('active','proposed','conflict')")?.query_map([key], |r| r.get(0))?.flatten().collect();
    if ids.is_empty() {
        bail!("nothing to merge");
    }
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for i in &ids {
        tx.execute("DELETE FROM fts_mem WHERE ref=?", [i])?;
        tx.execute("DELETE FROM vectors WHERE ref=?", [i])?;
        tx.execute("INSERT OR IGNORE INTO links(from_id,rel,to_kind,to_id,created_at) VALUES(?,'duplicate_of','memory',?,?)", rusqlite::params![i, target, crate::util::now_iso()])?;
    }
    tx.execute("UPDATE memories SET status='superseded', superseded_ms=?, reviewed=1 WHERE key=? AND status IN ('active','proposed','conflict')", rusqlite::params![now_ms(), key])?;
    // the one that stays was confirmed by the user's choice
    tx.execute("UPDATE memories SET reviewed=1, access_count=access_count+1 WHERE id=?", [&target])?;
    tx.commit()?;
    Ok(json!({"ok": true, "merged": ids.len(), "into": into}))
}

/// The user's answer to a deletion Claude asked for: `approve` forgets for good, `dismiss` keeps it.
fn forget_request(st: &mut Store, id: &str, action: &str) -> Result<Value> {
    let (payload, project): (String, Option<String>) =
        st.conn.query_row("SELECT payload, project_id FROM events WHERE id=? AND kind='forget_request'", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let p: Value = serde_json::from_str(&payload)?;
    let (what, target) = (p["what"].as_str().unwrap_or(""), p["target"].as_str().unwrap_or(""));
    match action {
        "approve" => {
            crate::backup::apply_forget_target(st, what, target, project.as_deref(), "user_forget (requested by Claude, approved in the UI)")?;
            st.meta_set(&format!("fr:{id}"), "approved")?;
            Ok(json!({"ok": true, "forgotten": target}))
        }
        "dismiss" => {
            st.meta_set(&format!("fr:{id}"), "dismissed")?;
            // a rejected text request must not keep a copy of the text
            st.conn.execute("UPDATE events SET payload=json_set(payload,'$.target','') WHERE id=? AND json_extract(payload,'$.what')='text'", [id])?;
            Ok(json!({"ok": true}))
        }
        _ => bail!("action must be approve or dismiss"),
    }
}

// ---- entry points for the MEN Hub server (remote.rs) ----

pub fn route_pub(method: &str, path: &str, query: &str, token_ok: bool) -> (u16, &'static str, Vec<u8>) {
    let _ = TOKEN.set(format!("{:016x}{:016x}", crate::util::rand_u64(), crate::util::rand_u64()));
    route(method, path, query, token_ok, false)
}

pub fn stream_pub(s: TcpStream) -> Result<()> {
    stream(s)
}

pub fn page_token_ok(t: &str) -> bool {
    !t.is_empty() && TOKEN.get().map(|x| x == t).unwrap_or(false)
}

/// Resident encoder + background maintenance, as `men ui` runs them.
pub fn start_resident() {
    let _ = TOKEN.set(format!("{:016x}{:016x}", crate::util::rand_u64(), crate::util::rand_u64()));
    let home = store::home();
    crate::embed::set_mode(crate::embed::Mode::Local);
    crate::embed::serve_socket(home.clone());
    std::thread::spawn(move || background_loop(home));
}

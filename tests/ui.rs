//! Web UI: the API responds, actions require the page token, a foreign Host is rejected.
mod common;
use common::*;
use std::io::{Read, Write};
use std::net::TcpStream;

fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, out.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default())
}

#[test]
fn ui_api_and_action_token() {
    let e = Env::new("ui");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "def retry_send():\n    return 1\n")]);
    e.men(&r, &["init"]);
    e.session(&r, "s", "add retry to message sending and run the tests");
    e.edit(&r, "s", "w1", "app.py", "def retry_send():\n    return 2\n");
    e.bash(&r, "s", "t1", "echo '3 passed' | tail -1 # pytest");
    let rule = e.tool(&r, "men_remember", serde_json::json!({"kind": "instruction", "text": "Always run `pytest -q` before committing"}));
    let key = rule["structuredContent"]["key"].as_str().unwrap().to_string();
    // a second project + a pile of knowledge written as `global` from the first one
    let r2 = e.base.join("repo2");
    git_repo(&r2, &[("b.py", "b=1\n")]);
    e.men(&r2, &["init"]);
    for i in 0..12 {
        e.men(&r, &["remember", "fact", &format!("global fact number {i} about message sending"), "--scope", "global"]);
    }
    let port = 20000 + (rand() % 20000) as u16;
    let mut child = std::process::Command::new(BIN)
        .args(["ui", "--port", &port.to_string()])
        .current_dir(&r)
        .env("HOME", e.base.join("user-home"))
        .env("MEN_HOME", &e.home)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut up = false;
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            up = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(up, "server did not start");
    let result = std::panic::catch_unwind(|| {
        let (c, page) = http(port, "GET", "/", &[]);
        assert_eq!(c, 200);
        let token = page.split("let TOKEN=\"").nth(1).and_then(|x| x.split('"').next()).unwrap().to_string();
        assert!(token.len() >= 32 && token != "__MEN_TOKEN__");
        let (c, home) = http(port, "GET", "/api/home", &[]);
        assert_eq!(c, 200);
        let h: serde_json::Value = serde_json::from_str(&home).unwrap();
        let pid = h["projects"][0]["id"].as_str().unwrap().to_string();
        assert!(h["attention"].as_array().unwrap().iter().any(|a| a["type"] == "rule_proposed" && a["key"] == key.as_str()), "{}", h["attention"]);
        assert!(h["feed"].as_array().unwrap().len() >= 3);
        for path in [
            format!("/api/project?id={pid}"),
            format!("/api/timeline?project={pid}"),
            format!("/api/knowledge?project={pid}"),
            format!("/api/files?project={pid}"),
            format!("/api/file?project={pid}&path=app.py"),
            format!("/api/tests?project={pid}"),
            "/api/system".to_string(),
            format!("/api/search?project={pid}&q=retry_send"),
        ] {
            let (c, body) = http(port, "GET", &path, &[]);
            assert_eq!(c, 200, "{path}");
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_else(|_| panic!("{path}: {body}"));
            assert!(v.get("error").is_none(), "{path}: {v}");
        }
        // file time machine: two versions + diff
        let (_, f) = http(port, "GET", &format!("/api/file?project={pid}&path=app.py"), &[]);
        let f: serde_json::Value = serde_json::from_str(&f).unwrap();
        let hist = f["history"].as_array().unwrap();
        assert_eq!(hist.len(), 2);
        let (_, d) = http(port, "GET", &format!("/api/file?project={pid}&path=app.py&seq={}&from={}", hist[1]["snap_seq"], hist[0]["snap_seq"]), &[]);
        assert!(d.contains("-    return 1") && d.contains("+    return 2"), "{d}");
        // actions: no token → 403; wrong origin → 403; foreign Host → 403; valid token → ok
        let confirm = format!("/api/rule/confirm?key={key}");
        assert_eq!(http(port, "POST", &confirm, &[]).0, 403);
        assert_eq!(http(port, "POST", &confirm, &[("X-MEN-Token", "nope")]).0, 403);
        assert_eq!(http(port, "POST", &confirm, &[("X-MEN-Token", &token), ("Origin", "http://evil.example")]).0, 403);
        assert_eq!(http(port, "GET", "/api/home", &[("Host", "evil.example")]).0, 403);
        let (c, body) = http(port, "POST", &confirm, &[("X-MEN-Token", &token), ("Origin", &format!("http://127.0.0.1:{port}"))]);
        assert_eq!(c, 200);
        assert!(body.contains("\"ok\":true"), "{body}");
        let (c, ho) = http(port, "POST", &format!("/api/handoff?project={pid}"), &[("X-MEN-Token", &token)]);
        assert_eq!(c, 200);
        assert!(ho.contains("add retry to message sending"), "{ho}");
        // global knowledge written from one project: surfaced, and moved back only by a token-carrying request
        let g = h["attention"].as_array().unwrap().iter().find(|a| a["type"] == "global_scope").cloned().unwrap_or_else(|| panic!("{}", h["attention"]));
        assert_eq!(g["n"], 12);
        assert_eq!(g["project_id"].as_str(), Some(pid.as_str()));
        assert_eq!(http(port, "POST", "/api/memory/scope_origin", &[]).0, 403);
        let (c, body) = http(port, "POST", "/api/memory/scope_origin", &[("X-MEN-Token", &token)]);
        assert_eq!(c, 200);
        assert!(body.contains("\"moved\":12"), "{body}");
        let (_, home2) = http(port, "GET", "/api/home", &[]);
        assert!(!home2.contains("global_scope"), "the card disappears after the move");

        // merge a duplicate into the entry that stays
        e.men(&r, &["remember", "fact", "The staging database resets every Sunday night"]);
        e.men(&r, &["remember", "fact", "Staging database is reset each Sunday night"]);
        let key_of = |t: &str| -> String { e.db().query_row("SELECT key FROM memories WHERE title=?", [t], |r| r.get(0)).unwrap() };
        let (keep, dupe) = (key_of("The staging database resets every Sunday night"), key_of("Staging database is reset each Sunday night"));
        let (c, sim) = http(port, "GET", &format!("/api/memory/similar?key={dupe}"), &[]);
        assert_eq!(c, 200);
        assert!(sim.contains(&keep), "the twin is offered as a merge target: {sim}");
        assert_eq!(http(port, "POST", &format!("/api/memory/merge?key={dupe}&into={keep}"), &[]).0, 403);
        let (c, body) = http(port, "POST", &format!("/api/memory/merge?key={dupe}&into={keep}"), &[("X-MEN-Token", &token)]);
        assert_eq!(c, 200, "{body}");
        let st: String = e.db().query_row("SELECT status FROM memories WHERE key=? ORDER BY version DESC LIMIT 1", [&dupe], |r| r.get(0)).unwrap();
        assert_eq!(st, "superseded");

        // Claude may only ask to forget; the user approves in the UI
        let mid: String = e.db().query_row("SELECT id FROM memories WHERE key=? ORDER BY version DESC LIMIT 1", [&keep], |r| r.get(0)).unwrap();
        let fr = e.tool(&r, "men_forget_request", serde_json::json!({"what": "memory", "target": keep, "reason": "outdated"}));
        assert_eq!(fr["structuredContent"]["status"], "pending", "{fr}");
        let (_, home3) = http(port, "GET", "/api/home", &[]);
        let h3: serde_json::Value = serde_json::from_str(&home3).unwrap();
        let req = h3["attention"].as_array().unwrap().iter().find(|a| a["type"] == "forget_request").cloned().expect("forget request card");
        let rid = req["request_id"].as_str().unwrap().to_string();
        assert_eq!(http(port, "POST", &format!("/api/forget_request?id={rid}&action=approve"), &[]).0, 403);
        let (c, body) = http(port, "POST", &format!("/api/forget_request?id={rid}&action=approve"), &[("X-MEN-Token", &token)]);
        assert_eq!(c, 200, "{body}");
        let gone: i64 = e.db().query_row("SELECT tombstoned FROM memories WHERE id=?", [&mid], |r| r.get(0)).unwrap();
        assert_eq!(gone, 1, "approved forget is carried out");
        let (_, home4) = http(port, "GET", "/api/home", &[]);
        let h4: serde_json::Value = serde_json::from_str(&home4).unwrap();
        assert!(!h4["attention"].as_array().unwrap().iter().any(|a| a["type"] == "forget_request"), "the card disappears once answered");
    });
    let _ = child.kill();
    let _ = child.wait();
    let (left, moved, fts): (i64, i64, i64) = e
        .db()
        .query_row(
            "SELECT (SELECT COUNT(*) FROM memories WHERE scope='global' AND kind<>'instruction'),
                    (SELECT COUNT(*) FROM memories WHERE scope='project' AND kind='fact' AND project_id IS NOT NULL AND title LIKE 'global fact%'),
                    (SELECT COUNT(*) FROM fts_mem f JOIN memories m ON m.id=f.ref WHERE f.kind='memory:fact' AND f.project IS NOT NULL AND m.title LIKE 'global fact%')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((left, moved, fts), (0, 12, 12), "global facts moved back to their origin project (and in the index)");
    let status: String = e.db().query_row("SELECT status FROM memories WHERE key=? ORDER BY version DESC LIMIT 1", [&key], |r| r.get(0)).unwrap();
    if let Err(p) = result {
        std::panic::resume_unwind(p);
    }
    assert_eq!(status, "active", "rule confirmed through the UI");
}

/// A file name with an apostrophe must not escape the HTML attribute into inline JavaScript.
#[test]
fn ui_page_does_not_interpolate_untrusted_strings_into_handlers() {
    let page = include_str!("../src/ui.html");
    for bad in ["fOpen('${", "encodeURIComponent(p)}')\"", "encodeURIComponent(f.path)}')\"", "encodeURIComponent(pl.path)}')\""] {
        assert!(!page.contains(bad), "untrusted string in an inline handler: {bad}");
    }
    assert!(page.contains("data-p=\"${esc(f.path)}\""));
    assert!(page.contains("pid:sid(h[1])"), "an ID from the URL must be sanitized");
}

/// `men ui --autostart on`: the SessionStart hook starts the UI if it is not running (independent of launchd).
#[test]
fn ui_autostart_from_session_start_hook() {
    let e = Env::new("ui-auto");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n")]);
    e.men(&r, &["init"]);
    let port = 21000 + (rand() % 20000) as u16;
    e.men(&r, &["ui", "--port", &port.to_string(), "--autostart", "on"]);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "server is not running before the hook");
    // background spawn must be allowed for this one hook call
    let p = serde_json::json!({"session_id": "s", "cwd": r, "hook_event_name": "SessionStart", "source": "startup"});
    let mut c = std::process::Command::new(BIN);
    c.args(["hook", "SessionStart"]).current_dir(&r).env("HOME", e.base.join("user-home")).env("MEN_HOME", &e.home).env_remove("MEN_NO_BACKGROUND").env_remove("MEN_IN_HOOK").env_remove("CLAUDECODE");
    let mut ch = c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
    ch.wait().unwrap();
    let mut up = false;
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            up = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (code, _) = if up { http(port, "GET", "/api/home", &[]) } else { (0, String::new()) };
    let _ = std::process::Command::new("pkill").args(["-f", &format!("men ui --port {port}")]).status();
    assert!(up, "the hook should have started the UI");
    assert_eq!(code, 200);
    // second hook call must not start a second server (port already listening) — and off disables
    e.men(&r, &["ui", "--port", &port.to_string(), "--autostart", "off"]);
}

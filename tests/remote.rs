//! MEN Hub: two machines share one memory through a hub server.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Hub {
    child: Child,
    port: u16,
}
impl Drop for Hub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn start_hub(home: &Path) -> Hub {
    let port = free_port();
    let child = Command::new(BIN)
        .args(["server", "--bind", &format!("127.0.0.1:{port}")])
        .env("HOME", home.parent().unwrap().join("user-home"))
        .env("MEN_HOME", home)
        .env("MEN_NO_BACKGROUND", "1")
        .env("MEN_SEMANTIC", "0")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(t0.elapsed() < Duration::from_secs(20), "hub did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Hub { child, port }
}

/// Minimal HTTP/1.1 client: (status, headers, body)
fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, head.to_string(), body.to_string())
}

fn mcp(port: u16, token: &str, method: &str, params: Value) -> Value {
    let auth = format!("Bearer {token}");
    let (code, _, body) = http(port, "POST", "/mcp", &[("Authorization", &auth), ("Content-Type", "application/json")], &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string());
    assert_eq!(code, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn two_machines_share_memory_through_a_hub() {
    // the hub (its own store) and an access token per machine
    let hub_env = Env::new("hub");
    std::fs::create_dir_all(&hub_env.base.join("x")).unwrap();
    let tok_a = hub_env.men_json(&hub_env.base, &["server", "token", "add", "laptop"])["token"].as_str().unwrap().to_string();
    let tok_b = hub_env.men_json(&hub_env.base, &["server", "token", "add", "desktop"])["token"].as_str().unwrap().to_string();
    assert!(tok_a.starts_with("men_") && tok_a != tok_b);
    // tokens are stored only as hashes
    let meta: String = hub_env.db().query_row("SELECT v FROM meta WHERE k='hub_tokens'", [], |r| r.get(0)).unwrap();
    assert!(!meta.contains(&tok_a));
    let hub = start_hub(&hub_env.home);
    let url = format!("http://127.0.0.1:{}", hub.port);

    // machine A: a repo with a decision and a person
    let a = Env::new("hub-a");
    let ra = a.base.join("shop");
    git_repo(&ra, &[("app.py", "def checkout():\n    pass\n")]);
    a.men(&ra, &["init"]);
    a.tool(&ra, "men_remember", json!({"kind": "decision", "text": "Payments go through Stripe, never PayPal", "rationale": "lower fees in the EU"}));
    a.tool(&ra, "men_remember", json!({"kind": "preference", "scope": "personal", "text": "The user prefers short answers"}));

    // the agent's shell cannot connect a machine to a hub (that would send memory elsewhere)
    let o = a.run(&ra, &["remote", "add", &url, "--token", &tok_a], "", &[("CLAUDECODE", "1")]);
    assert_eq!(o.code, 3, "{}{}", o.stdout, o.stderr);
    // wrong token
    let o = a.run(&ra, &["remote", "add", &url, "--token", "men_wrongwrongwrongwrongwrong"], "", &[]);
    assert_ne!(o.code, 0);
    assert!(o.stderr.contains("401") || o.stderr.contains("rejected"), "{}", o.stderr);
    let r = a.men_json(&ra, &["remote", "add", &url, "--token", &tok_a]);
    assert_eq!(r["ok"], true, "{r}");
    let cfg = std::fs::metadata(a.home.join("remote.json")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(cfg.permissions().mode() & 0o777, 0o600, "token file is private");

    // machine B: a clone of the same repository at another path
    let b = Env::new("hub-b");
    let rb = b.base.join("work").join("shop-clone");
    std::fs::create_dir_all(rb.parent().unwrap()).unwrap();
    let st = Command::new("git").args(["clone", "-q"]).arg(&ra).arg(&rb).status().unwrap();
    assert!(st.success());
    b.men(&rb, &["init"]);
    b.tool(&rb, "men_remember", json!({"kind": "fact", "text": "All money amounts are integers in cents"}));
    let r = b.men_json(&rb, &["remote", "add", &url, "--token", &tok_b]);
    assert_eq!(r["ok"], true, "{r}");

    // B sees A's decision in its own project (same root commit = same project) and A's personal preference
    let s = b.men(&rb, &["search", "stripe paypal payments"]);
    assert!(s.contains("Stripe"), "A's decision reached B: {s}");
    let prof = b.tool(&rb, "men_profile", json!({}));
    assert!(prof.to_string().contains("short answers"), "personal memory travels: {prof}");
    // no duplicate project on B
    let projects: i64 = b.db().query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0)).unwrap();
    assert_eq!(projects, 1);
    // B's paths stay B's: A's worktree is not copied to B
    let foreign_wt: i64 = b.db().query_row("SELECT COUNT(*) FROM worktrees WHERE root LIKE ?", [format!("{}%", a.base.display())], |r| r.get(0)).unwrap();
    assert_eq!(foreign_wt, 0);

    // A pulls B's convention
    let r = a.men_json(&ra, &["remote", "sync"]);
    assert!(r["pulled"].as_i64().unwrap() >= 1, "{r}");
    let s = a.men(&ra, &["search", "money amounts cents"]);
    assert!(s.contains("cents"), "{s}");

    // sync is idempotent: nothing new → nothing moves, nothing duplicates
    let r = a.men_json(&ra, &["remote", "sync"]);
    assert_eq!(r["pushed"], 0, "{r}");
    assert_eq!(r["pulled"], 0, "{r}");
    let n: i64 = a.db().query_row("SELECT COUNT(*) FROM memories WHERE title LIKE '%Stripe%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);

    // the hub: one project for both machines
    let hp: i64 = hub_env.db().query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0)).unwrap();
    assert_eq!(hp, 1, "both clones are one project on the hub");

    // MCP over HTTP: needs a token; finds both machines' knowledge
    let (code, _, _) = http(hub.port, "POST", "/mcp", &[("Content-Type", "application/json")], r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    assert_eq!(code, 401);
    let init = mcp(hub.port, &tok_a, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "men-hub");
    let tools = mcp(hub.port, &tok_a, "tools/list", json!({}));
    assert!(tools["result"]["tools"].as_array().unwrap().len() >= 5);
    let rec = mcp(hub.port, &tok_a, "tools/call", json!({"name": "men_recall", "arguments": {"query": "stripe payments"}}));
    assert!(rec.to_string().contains("Stripe"), "{rec}");
    let rec = mcp(hub.port, &tok_a, "tools/call", json!({"name": "men_recall", "arguments": {"query": "money cents", "project": "shop"}}));
    assert!(rec.to_string().contains("cents"), "{rec}");

    // forgetting on one machine reaches the others
    let mid: String = a.db().query_row("SELECT id FROM memories WHERE title LIKE '%Stripe%'", [], |r| r.get(0)).unwrap();
    a.men(&ra, &["forget", "memory", &mid, "--yes"]);
    a.men_json(&ra, &["remote", "sync"]);
    b.men_json(&rb, &["remote", "sync"]);
    let s = b.men(&rb, &["search", "stripe paypal payments"]);
    assert!(!s.contains("never PayPal"), "forgotten on A → gone on B: {s}");

    // web UI: login required, then the app loads
    let (code, head, _) = http(hub.port, "GET", "/", &[], "");
    assert_eq!(code, 303);
    assert!(head.contains("Location: /login"));
    let (code, _, _) = http(hub.port, "POST", "/login", &[("Content-Type", "application/x-www-form-urlencoded")], "token=nope");
    assert_eq!(code, 401);
    let (code, head, _) = http(hub.port, "POST", "/login", &[("Content-Type", "application/x-www-form-urlencoded")], &format!("token={tok_a}"));
    assert_eq!(code, 303);
    assert!(head.contains("HttpOnly") && head.contains("SameSite=Strict"), "{head}");
    let cookie = format!("men_hub={tok_a}");
    let (code, _, body) = http(hub.port, "GET", "/", &[("Cookie", &cookie)], "");
    assert_eq!(code, 200);
    assert!(body.contains("<html"));
    let (code, _, body) = http(hub.port, "GET", "/api/home", &[("Cookie", &cookie)], "");
    assert_eq!(code, 200, "{body}");

    // a revoked token stops working
    hub_env.men(&hub_env.base, &["server", "token", "revoke", "desktop"]);
    let o = b.run(&rb, &["remote", "sync"], "", &[]);
    assert_ne!(o.code, 0, "revoked token must fail: {}", o.stdout);
}

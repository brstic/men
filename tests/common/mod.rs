#![allow(dead_code)]
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_men");

pub fn tmp_base() -> PathBuf {
    PathBuf::from(std::env::var("MEN_TEST_TMP").unwrap_or_else(|_| "/Volumes/WORK/MEN/bench/test-tmp".into()))
}

pub struct Env {
    pub base: PathBuf,
    pub home: PathBuf,
    pub now_ms: Option<i64>,
    pub extra: Vec<(String, String)>,
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub millis: u128,
}

impl Env {
    pub fn new(name: &str) -> Env {
        let base = tmp_base().join(format!("{name}-{}-{}", std::process::id(), rand()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let home = base.join("home");
        Env { base, home, now_ms: None, extra: vec![] }
    }
    pub fn at_days_ago(&mut self, d: i64) {
        self.now_ms = Some(now() - d * 86_400_000);
    }
    pub fn at_now(&mut self) {
        self.now_ms = None;
    }
    fn cmd(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        // a home folder of its own: nothing of a test ends up in the user's ~/.config or ~/.claude
        let user = self.base.join("user-home");
        let _ = std::fs::create_dir_all(&user);
        c.args(args).current_dir(cwd).env("HOME", &user).env("MEN_HOME", &self.home).env("MEN_NO_BACKGROUND", "1").env("MEN_SEMANTIC", "0").env_remove("MEN_IN_HOOK").env_remove("CLAUDE_PROJECT_DIR");
        // The suite may itself run inside Claude Code: by default the child is the *user's* terminal,
        // not an agent shell. Tests that need the agent-shell markers pass them via `envs`/`extra`.
        c.env_remove("CLAUDECODE").env_remove("CLAUDE_CODE_SESSION_ID").env_remove("MEN_TRUST_SHELL").env_remove("MEN_SESSION_ID");
        if let Some(n) = self.now_ms {
            c.env("MEN_FAKE_NOW_MS", n.to_string());
        } else {
            c.env_remove("MEN_FAKE_NOW_MS");
        }
        for (k, v) in &self.extra {
            c.env(k, v);
        }
        c
    }
    /// Run with stdin and a hard timeout (detects infinite loops).
    pub fn run(&self, cwd: &Path, args: &[&str], stdin: &str, envs: &[(&str, &str)]) -> Out {
        let mut c = self.cmd(cwd, args);
        for (k, v) in envs {
            c.env(k, v);
        }
        let t0 = Instant::now();
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn men");
        {
            let mut si = child.stdin.take().unwrap();
            let _ = si.write_all(stdin.as_bytes());
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(_) = child.try_wait().unwrap() {
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("men {args:?} nije završio za 60 s (beskonačna petlja?)");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let o = child.wait_with_output().unwrap();
        Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into(), stderr: String::from_utf8_lossy(&o.stderr).into(), millis: t0.elapsed().as_millis() }
    }
    pub fn men(&self, cwd: &Path, args: &[&str]) -> String {
        let o = self.run(cwd, args, "", &[]);
        assert_eq!(o.code, 0, "men {args:?} failed: {}\n{}", o.stderr, o.stdout);
        o.stdout
    }
    pub fn men_json(&self, cwd: &Path, args: &[&str]) -> Value {
        let mut a: Vec<&str> = args.to_vec();
        a.push("--json");
        let s = self.men(cwd, &a);
        serde_json::from_str(&s).unwrap_or_else(|e| panic!("json {e}: {s}"))
    }
    pub fn hook(&self, cwd: &Path, event: &str, payload: Value) -> Out {
        let mut p = payload;
        p["hook_event_name"] = json!(event);
        if p.get("cwd").is_none() {
            p["cwd"] = json!(cwd);
        }
        if p.get("transcript_path").is_none() {
            p["transcript_path"] = json!("/nonexistent/transcript.jsonl");
        }
        self.run(cwd, &["hook", event], &p.to_string(), &[])
    }
    pub fn hook_ctx(&self, cwd: &Path, event: &str, payload: Value) -> String {
        let o = self.hook(cwd, event, payload);
        assert_eq!(o.code, 0, "hook {event}: {}", o.stderr);
        if o.stdout.trim().is_empty() {
            return String::new();
        }
        let v: Value = serde_json::from_str(o.stdout.trim()).unwrap_or(json!({}));
        v["hookSpecificOutput"]["additionalContext"].as_str().map(|s| s.to_string()).unwrap_or_else(|| o.stdout.clone())
    }
    /// Start session + prompt.
    pub fn session(&self, cwd: &Path, sid: &str, prompt: &str) -> String {
        let a = self.hook_ctx(cwd, "SessionStart", json!({"session_id": sid, "source": "startup"}));
        let _ = self.hook_ctx(cwd, "UserPromptSubmit", json!({"session_id": sid, "prompt": prompt}));
        a
    }
    pub fn edit(&self, cwd: &Path, sid: &str, tuid: &str, rel: &str, content: &str) {
        let abs = cwd.join(rel);
        let _ = self.hook(cwd, "PreToolUse", json!({"session_id": sid, "tool_name": "Write", "tool_use_id": tuid, "tool_input": {"file_path": abs, "content": "…"}}));
        if let Some(d) = abs.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&abs, content).unwrap();
        let o = self.hook(cwd, "PostToolUse", json!({"session_id": sid, "tool_name": "Write", "tool_use_id": tuid, "tool_input": {"file_path": abs}, "tool_response": {"filePath": abs, "success": true}}));
        assert_eq!(o.code, 0);
    }
    /// Run a real shell command and report it through Pre/PostToolUse(Failure).
    pub fn bash(&self, cwd: &Path, sid: &str, tuid: &str, command: &str) -> i32 {
        let _ = self.hook(cwd, "PreToolUse", json!({"session_id": sid, "tool_name": "Bash", "tool_use_id": tuid, "tool_input": {"command": command}}));
        let o = Command::new("sh").arg("-c").arg(command).current_dir(cwd).output().unwrap();
        let code = o.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&o.stdout).to_string();
        let stderr = String::from_utf8_lossy(&o.stderr).to_string();
        if code == 0 {
            self.hook(cwd, "PostToolUse", json!({"session_id": sid, "tool_name": "Bash", "tool_use_id": tuid, "tool_input": {"command": command}, "tool_response": {"stdout": stdout, "stderr": stderr, "interrupted": false}}));
        } else {
            self.hook(cwd, "PostToolUseFailure", json!({"session_id": sid, "tool_name": "Bash", "tool_use_id": tuid, "tool_input": {"command": command}, "error": format!("Exit code {code}\n{stdout}{stderr}")}));
        }
        code
    }
    pub fn mcp(&self, cwd: &Path, calls: &[Value]) -> Vec<Value> {
        let mut input = String::new();
        input.push_str(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}}).to_string());
        input.push('\n');
        input.push_str(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
        input.push('\n');
        for (i, c) in calls.iter().enumerate() {
            let mut m = c.clone();
            if m.get("method").is_none() {
                m = json!({"jsonrpc": "2.0", "id": i + 1, "method": "tools/call", "params": c});
            }
            input.push_str(&m.to_string());
            input.push('\n');
        }
        // keep stdin open briefly so async responses arrive
        let mut c = self.cmd(cwd, &["mcp"]);
        c.env("CLAUDE_PROJECT_DIR", cwd);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut si = child.stdin.take().unwrap();
        si.write_all(input.as_bytes()).unwrap();
        let expected = calls.iter().filter(|c| c.get("method").is_none() || c.get("id").is_some()).count() + 1;
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for l in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let mut out = vec![];
        let deadline = Instant::now() + Duration::from_secs(30);
        while out.len() < expected && Instant::now() < deadline {
            if let Ok(l) = rx.recv_timeout(Duration::from_millis(200)) {
                out.push(serde_json::from_str::<Value>(&l).unwrap_or_else(|_| panic!("non-JSON on MCP stdout: {l}")));
            }
        }
        drop(si);
        let _ = child.wait();
        out.sort_by_key(|m| m["id"].as_i64().unwrap_or(-1));
        out
    }
    pub fn tool(&self, cwd: &Path, name: &str, args: Value) -> Value {
        let r = self.mcp(cwd, &[json!({"name": name, "arguments": args})]);
        let m = r.iter().find(|m| m["id"] == 1).cloned().unwrap_or_else(|| panic!("no response: {r:?}"));
        m["result"].clone()
    }
    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home.join("men.db")).unwrap()
    }
}

pub fn rand() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(now() as u64);
    h.finish() & 0xffffff
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

pub fn git_repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    let g = |a: &[&str]| {
        let o = Command::new("git").args(a).current_dir(dir).output().unwrap();
        assert!(o.status.success(), "git {a:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    g(&["init", "-q", "-b", "main"]);
    g(&["config", "user.email", "t@example.invalid"]);
    g(&["config", "user.name", "t"]);
    for (p, c) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, c).unwrap();
    }
    g(&["add", "-A"]);
    g(&["commit", "-qm", "init"]);
}

pub fn git(dir: &Path, a: &[&str]) -> String {
    let o = Command::new("git").args(a).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "git {a:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// Recursively search raw bytes of every file under `dir` for `needle`.
pub fn grep_bytes(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut hits = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(b) = std::fs::read(&p) {
                if b.windows(needle.len()).any(|w| w == needle) {
                    hits.push(p);
                }
            }
        }
    }
    hits
}

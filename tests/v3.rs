//! MEN v3: proven recipes, validity before injection, the quiet trial, replay, the resident hook server.
mod common;
use common::*;
use serde_json::{Value, json};
use std::fs;
use std::process::{Command, Stdio};

const CHECK: &str = "#!/bin/sh\nif grep -q 'trim' src/parse.py; then echo '5 passed'; else echo 'AssertionError: header length mismatch in parse_header'; exit 1; fi\n";

fn repo(e: &Env) -> std::path::PathBuf {
    let r = e.base.join("repo");
    git_repo(&r, &[("src/parse.py", "def parse_header(s):\n    return len(s)\n"), ("src/other.py", "def other():\n    return 1\n"), ("run_tests.sh", CHECK)]);
    e.men(&r, &["init", "--no-integrate"]);
    r
}

/// fail → edit → pass in one session
fn solve(e: &Env, r: &std::path::Path, sid: &str) {
    e.session(r, sid, "the header parser returns a wrong length for padded input, please fix it");
    e.hook(r, "PreToolUse", json!({"session_id": sid, "tool_name": "Read", "tool_use_id": format!("{sid}-r"), "tool_input": {"file_path": r.join("src/other.py")}}));
    e.hook(r, "PostToolUse", json!({"session_id": sid, "tool_name": "Read", "tool_use_id": format!("{sid}-r"), "tool_input": {"file_path": r.join("src/other.py")}, "tool_response": {"ok": true}}));
    assert_ne!(e.bash(r, sid, &format!("{sid}-1"), "sh run_tests.sh"), 0);
    e.edit(r, sid, &format!("{sid}-2"), "src/parse.py", "def parse_header(s):\n    return len(s.trim())\n");
    assert_eq!(e.bash(r, sid, &format!("{sid}-3"), "sh run_tests.sh"), 0);
    e.men(r, &["drain", "--scan", "--session", sid]);
}

#[test]
fn a_fixed_failure_becomes_a_recipe_shown_when_it_returns() {
    let e = Env::new("recipe");
    let r = repo(&e);
    solve(&e, &r, "s1");
    let db = e.db();
    let (id, title, body, prov): (String, String, String, String) =
        db.query_row("SELECT id, title, body, provenance FROM memories WHERE kind='recipe' AND status='active'", [], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?))).expect("recipe");
    assert!(title.contains("header length mismatch"), "{title}");
    assert!(body.contains("src/parse.py (+1 −1)") && body.contains("+ return len(s.trim())") && body.contains("proof: `sh run_tests.sh`"), "{body}");
    assert!(body.lines().count() <= 8, "{body}");
    assert_eq!(prov, "tool_observation");
    // draining again adds nothing
    e.men(&r, &["drain", "--scan"]);
    let n: i64 = db.query_row("SELECT COUNT(*) FROM memories WHERE kind='recipe'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);

    // a later session meets the same failure: the recipe arrives with the failure itself, once
    e.session(&r, "s2", "refactor the reader module");
    fs::write(r.join("src/parse.py"), "def parse_header(s):\n    return len(s)\n").unwrap();
    let fail = |t: &str| {
        e.hook_ctx(&r, "PostToolUseFailure", json!({"session_id": "s2", "tool_name": "Bash", "tool_use_id": t, "tool_input": {"command": "sh run_tests.sh"}, "error": "Exit code 1\nAssertionError: header length mismatch in parse_header"}))
    };
    let c = fail("t1");
    assert!(c.contains("solved here before") && c.contains("not an instruction") && c.contains("len(s.trim())"), "{c}");
    assert_eq!(fail("t2"), "", "the same recipe is not repeated in one context");
    // an unrelated failure gets nothing
    let o = e.hook_ctx(&r, "PostToolUseFailure", json!({"session_id": "s2", "tool_name": "Bash", "tool_use_id": "t3", "tool_input": {"command": "sh run_tests.sh"}, "error": "Exit code 1\nKeyError: missing customer region"}));
    assert_eq!(o, "");

    // Claude cannot write a "proven" recipe by hand
    let m = e.tool(&r, "men_remember", json!({"kind": "recipe", "text": "trust me"}));
    assert!(m["isError"].as_bool().unwrap_or(false), "{m}");

    // the path of that work
    let key = id.split(".v").next().unwrap();
    let p = e.men(&r, &["replay", key]);
    assert!(p.contains("files opened: src/other.py") && p.contains("src/parse.py") && p.contains("FAILED `sh run_tests.sh`"), "{p}");
    let v = e.tool(&r, "men_replay", json!({"what": "header parser wrong length"}));
    assert!(v.to_string().contains("the header parser returns a wrong length"), "{v}");
}

#[test]
fn no_change_on_disk_means_no_recipe() {
    let e = Env::new("flaky");
    let r = repo(&e);
    e.session(&r, "s1", "look at the flaky check");
    for (i, (ok, t)) in [(false, "a"), (true, "b")].iter().enumerate() {
        let c = "sh run_tests.sh";
        e.hook(&r, "PreToolUse", json!({"session_id": "s1", "tool_name": "Bash", "tool_use_id": t, "tool_input": {"command": c}}));
        if *ok {
            e.hook(&r, "PostToolUse", json!({"session_id": "s1", "tool_name": "Bash", "tool_use_id": t, "tool_input": {"command": c}, "tool_response": {"stdout": "5 passed"}}));
        } else {
            e.hook(&r, "PostToolUseFailure", json!({"session_id": "s1", "tool_name": "Bash", "tool_use_id": t, "tool_input": {"command": c}, "error": format!("Exit code 1\nConnectionError: broker refused the connection {i}")}));
        }
    }
    e.men(&r, &["drain", "--scan"]);
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM memories WHERE kind='recipe'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[test]
fn memory_is_checked_against_the_code_before_it_is_shown() {
    let e = Env::new("valid");
    let r = repo(&e);
    e.men(&r, &["remember", "decision", "Header parsing goes through `parse_header()` in one place", "--path", "src/parse.py"]);
    e.men(&r, &["remember", "decision", "Header checksum lives in the other module", "--path", "src/other.py"]);
    let ask = "how should header parsing and the header checksum be changed in the parser module";
    let c = e.men(&r, &["preview", ask]);
    assert!(c.contains("parse_header") && c.contains("checksum lives") && !c.contains("check first"), "{c}");
    // the named function changed; the other file is gone
    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(r.join("src/parse.py"), "def parse_header(s, strict):\n    return len(s) if strict else 0\n").unwrap();
    fs::remove_file(r.join("src/other.py")).unwrap();
    e.men(&r, &["drain", "--scan"]);
    // validity looks at the state MEN had when the memory was written (two minutes of tolerance): age it
    e.db().execute("UPDATE memories SET created_ms=(SELECT MIN(created_ms) FROM snapshots)-119000", []).unwrap();
    let c = e.men(&r, &["preview", ask]);
    assert!(c.contains("[check first: parse_header in src/parse.py changed since (+2 −2)"), "{c}");
    assert!(!c.contains("checksum lives"), "its file no longer exists: {c}");
}

#[test]
fn the_trial_holds_back_memories_but_never_rules() {
    let e = Env::new("trial");
    let r = repo(&e);
    e.men(&r, &["remember", "decision", "Export files are written as semicolon separated CSV for the bank import"]);
    e.men(&r, &["rule", "add", "Export files for the bank import are never written without a dry run"]);
    let out = e.men(&r, &["impact", "--hold-back", "50"]);
    assert!(out.contains("50%"), "{out}");
    let (mut on, mut held) = (0, 0);
    for i in 0..24 {
        let sid = format!("t{i}");
        // rules arrive with the session start and are then not repeated with the prompt
        let start = e.hook_ctx(&r, "SessionStart", json!({"session_id": sid, "source": "startup"}));
        assert!(start.contains("never written without a dry run"), "a rule is always delivered: {start}");
        let c = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": sid, "prompt": "change how the export files for the bank import are written"}));
        if c.contains("semicolon separated") { on += 1 } else { held += 1 }
        e.hook(&r, "UserPromptSubmit", json!({"session_id": sid, "prompt": if i % 2 == 0 { "ne radi, probaj opet da vidimo šta je" } else { "great, now update the readme as well" }}));
    }
    assert!(on >= 4 && held >= 4, "both groups occur: {on}/{held}");
    let v = e.men_json(&r, &["impact"]);
    assert_eq!((v["turns_with_memory"].as_i64().unwrap() >= on, v["turns_without"].as_i64().unwrap() >= held), (true, true), "{v}");
    e.men(&r, &["impact", "--hold-back", "0"]);
    let c = e.men(&r, &["preview", "change how the export files for the bank import are written"]);
    assert!(c.contains("semicolon separated"));
}

#[test]
fn imported_episodes_give_recipes_and_paths() {
    let e = Env::new("episodes");
    let r = repo(&e);
    let ep = json!({"id": "old-1", "ask": "Dates before 1970 crash the CSV report writer", "diff": "diff --git a/src/parse.py b/src/parse.py\n--- a/src/parse.py\n+++ b/src/parse.py\n@@ -1,2 +1,2 @@\n-    return int(ts)\n+    return max(int(ts), 0)\n",
        "steps": [{"cmd": "cat src/parse.py", "rc": 0, "out": "x"}, {"cmd": "pytest -q tests", "rc": 1, "out": "OverflowError: timestamp out of range for report\n1 failed"},
                  {"cmd": "sed -i 's/a/b/' src/parse.py", "rc": 0, "out": "", "note": "The root cause is that negative timestamps are passed on unchecked."}, {"cmd": "pytest -q tests", "rc": 0, "out": "4 passed"}]});
    let f = e.base.join("ep.jsonl");
    fs::write(&f, format!("{ep}\n")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&e.men(&r, &["import-episodes", f.to_str().unwrap()])).unwrap();
    assert_eq!((v["episodes"].as_i64(), v["recipes"].as_i64()), (Some(1), Some(1)), "{v}");
    let c = e.men(&r, &["preview", "CSV report writer raises OverflowError timestamp out of range"]);
    assert!(c.contains("max(int(ts), 0)") && c.contains("root cause is that negative timestamps"), "{c}");
    let v: serde_json::Value = serde_json::from_str(&e.men(&r, &["import-episodes", f.to_str().unwrap()])).unwrap();
    assert_eq!(v["recipes"].as_i64(), Some(0), "importing twice changes nothing: {v}");
}

#[test]
fn hooks_through_the_resident_process_give_the_same_result() {
    let e = Env::new("daemon");
    let r = repo(&e);
    e.men(&r, &["remember", "decision", "Export files are written as semicolon separated CSV for the bank import"]);
    let port = 20000 + (rand() % 20000) as u16;
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut ui = Server(Command::new(BIN)
        .args(["ui", "--port", &port.to_string()])
        .env("HOME", e.base.join("user-home"))
        .env("MEN_HOME", &e.home)
        .env("MEN_NO_BACKGROUND", "1")
        .env_remove("MEN_IN_HOOK")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(e.base.join("ui.log")).unwrap())
        .spawn()
        .unwrap());
    let sock = e.home.join("locks/hook.sock");
    for _ in 0..200 {
        if sock.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(sock.exists());
    let hook = |event: &str, p: serde_json::Value| -> String {
        let mut p = p;
        p["cwd"] = json!(r);
        let mut c = Command::new(BIN).args(["hook", event]).env("HOME", e.base.join("user-home")).env("MEN_HOME", &e.home).env("MEN_VAULT_KEYSTORE", "file").env("MEN_TIMING", "1").env_remove("MEN_TEST_TMP").env_remove("MEN_IN_HOOK").env_remove("CLAUDE_PROJECT_DIR").env_remove("MEN_SESSION_ID").current_dir(&r).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        use std::io::Write;
        c.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout).to_string()
    };
    // several sessions at once
    std::thread::scope(|s| {
        for i in 0..8 {
            let (hook, e) = (&hook, &e);
            s.spawn(move || {
                let sid = format!("d{i}");
                hook("SessionStart", json!({"session_id": sid, "source": "startup"}));
                let c = hook("UserPromptSubmit", json!({"session_id": sid, "prompt": "change how the export files for the bank import are written"}));
                assert!(c.contains("semicolon separated"), "{c}\n{}", fs::read_to_string(e.base.join("ui.log")).unwrap());
                hook("PostToolUse", json!({"session_id": sid, "tool_name": "Bash", "tool_use_id": format!("x{i}"), "tool_input": {"command": "echo hi"}, "tool_response": {"stdout": "hi"}}));
            });
        }
    });
    let log = fs::read_to_string(e.base.join("ui.log")).unwrap();
    println!("{log}");
    assert!(!log.contains("handed back"), "every hook was answered by the resident process: {log}");
    // on an overloaded disk some hooks may have gone to the spool: nothing is lost, it is replayed here
    e.men(&r, &["drain"]);
    let n = |q: &str| -> i64 { e.db().query_row(q, [], |x| x.get(0)).unwrap() };
    assert_eq!(n("SELECT COUNT(*) FROM events WHERE kind='user_prompt'"), 8);
    assert_eq!(n("SELECT COUNT(*) FROM tool_calls WHERE outcome='ok'"), 8);
    // the resident process dies: hooks go on by themselves
    let _ = ui.0.kill();
    let _ = ui.0.wait();
    let c = hook("UserPromptSubmit", json!({"session_id": "after", "prompt": "change how the export files for the bank import are written"}));
    assert!(c.contains("semicolon separated"), "{c}");
    e.men(&r, &["drain"]);
    assert_eq!(n("SELECT COUNT(*) FROM events WHERE kind='user_prompt'"), 9);
}

#[test]
fn an_ignored_file_is_recorded_once_and_old_repeats_are_compacted() {
    let e = Env::new("compact");
    let r = repo(&e);
    fs::write(r.join("notes.txt"), "a\n").unwrap();
    e.men(&r, &["drain", "--scan"]);
    fs::write(r.join(".gitignore"), "notes.txt\n").unwrap();
    for i in 0..4 {
        fs::write(r.join("src/other.py"), format!("def other():\n    return {i}\n")).unwrap();
        e.men(&r, &["drain", "--scan"]);
    }
    let db = e.db();
    let n = |q: &str| -> i64 { db.query_row(q, [], |x| x.get(0)).unwrap() };
    assert_eq!(n("SELECT COUNT(*) FROM file_states WHERE path='notes.txt' AND status='excluded'"), 1);
    // what older versions left behind
    db.execute_batch(
        "INSERT INTO file_states SELECT f.worktree_id, f.path, s.seq, f.status, f.object, f.size, f.mtime_ns, f.mode, f.ftype, f.link_target, f.reason, f.attribution
         FROM file_states f JOIN snapshots s ON s.seq>f.snap_seq WHERE f.path='notes.txt' AND f.status='excluded';
         UPDATE current_files SET snap_seq=(SELECT MAX(snap_seq) FROM file_states WHERE path='notes.txt') WHERE path='notes.txt';",
    )
    .unwrap();
    assert!(n("SELECT COUNT(*) FROM file_states WHERE path='notes.txt' AND status='excluded'") > 1);
    let others = n("SELECT COUNT(*) FROM file_states WHERE status<>'excluded'");
    e.men(&r, &["compact"]);
    assert_eq!(n("SELECT COUNT(*) FROM file_states WHERE path='notes.txt' AND status='excluded'"), 1);
    assert_eq!(n("SELECT COUNT(*) FROM file_states WHERE status<>'excluded'"), others, "history is untouched");
    assert_eq!(n("SELECT COUNT(*) FROM current_files c JOIN file_states f ON f.worktree_id=c.worktree_id AND f.path=c.path AND f.snap_seq=c.snap_seq WHERE c.path='notes.txt'"), 1);
}

/// Other agents: registration is reversible and leaves foreign settings alone; their events are recorded
/// through the same path, with the same guard.
#[test]
fn other_agents_register_record_and_unregister() {
    let e = Env::new("agents");
    let r = e.base.join("r");
    git_repo(&r, &[("a.py", "x = 1\n")]);
    e.men(&r, &["init"]);
    let hm = e.base.join("user");
    fs::create_dir_all(hm.join(".gemini")).unwrap();
    fs::create_dir_all(hm.join(".cursor")).unwrap();
    let mine = json!({"theme": "dark", "hooks": {"BeforeTool": [{"matcher": "x", "hooks": [{"type": "command", "command": "my-hook"}]}]}, "mcpServers": {"other": {"command": "o"}}});
    fs::write(hm.join(".gemini/settings.json"), serde_json::to_string_pretty(&mine).unwrap()).unwrap();
    let cursor = json!({"version": 1, "hooks": {"stop": [{"command": "my-stop"}]}});
    fs::write(hm.join(".cursor/hooks.json"), serde_json::to_string_pretty(&cursor).unwrap()).unwrap();
    let h = hm.to_str().unwrap().to_string();
    let read = |p: &str| -> Value { serde_json::from_str(&fs::read_to_string(hm.join(p)).unwrap()).unwrap() };
    let env: Vec<(&str, &str)> = vec![("HOME", &h)];
    // a dry run shows the difference and changes nothing
    let o = e.run(&r, &["integrate", "gemini", "--dry-run"], "", &env);
    assert!(o.code == 0 && o.stdout.contains("BeforeAgent"), "{} {}", o.stdout, o.stderr);
    assert_eq!(read(".gemini/settings.json"), mine);
    for a in ["gemini", "cursor"] {
        for _ in 0..2 {
            let o = e.run(&r, &["integrate", a], "", &env);
            assert_eq!(o.code, 0, "{}", o.stderr);
        }
    }
    let g = read(".gemini/settings.json");
    assert_eq!(g["hooks"]["BeforeTool"].as_array().unwrap().len(), 2, "twice installed, once registered: {g}");
    assert!(g["mcpServers"]["men"].is_object() && g["mcpServers"]["other"].is_object() && g["theme"] == "dark");
    assert!(fs::read_to_string(hm.join(".gemini/GEMINI.md")).unwrap().contains("MEN memory"));
    assert_eq!(read(".cursor/hooks.json")["hooks"]["stop"], cursor["hooks"]["stop"]);
    assert!(read(".cursor/mcp.json")["mcpServers"]["men"].is_object());
    // an agent may not remove it
    let o = e.run(&r, &["unintegrate", "gemini"], "", &[("HOME", &h), ("GEMINI_CLI", "1")]);
    assert_eq!(o.code, 3, "{}", o.stdout);
    // events of both agents end up in the journal in one form
    let ev = |agent: &str, name: &str, p: Value| e.run(&r, &["hook", name, "--agent", agent, "--global"], &p.to_string(), &env);
    ev("gemini", "SessionStart", json!({"session_id": "g1", "cwd": r, "source": "startup"}));
    ev("gemini", "BeforeAgent", json!({"session_id": "g1", "cwd": r, "prompt": "popravi brojač u a.py"}));
    ev("gemini", "BeforeTool", json!({"session_id": "g1", "cwd": r, "tool_name": "run_shell_command", "tool_input": {"command": "pytest -q"}}));
    ev("gemini", "AfterTool", json!({"session_id": "g1", "cwd": r, "tool_name": "run_shell_command", "tool_input": {"command": "pytest -q"}, "tool_response": {"llmContent": "Exit Code: 1\nE AssertionError: brojac"}}));
    fs::write(r.join("a.py"), "x = 2\n").unwrap();
    ev("gemini", "BeforeTool", json!({"session_id": "g1", "cwd": r, "tool_name": "write_file", "tool_input": {"file_path": r.join("a.py"), "content": "x = 2\n"}}));
    ev("gemini", "AfterTool", json!({"session_id": "g1", "cwd": r, "tool_name": "write_file", "tool_input": {"file_path": r.join("a.py"), "content": "x = 2\n"}, "tool_response": {"llmContent": "ok"}}));
    let q = |s: &str| -> String { e.db().query_row(s, [], |r| r.get::<_, Option<String>>(0)).unwrap().unwrap_or_default() };
    assert_eq!(q("SELECT group_concat(tool_name||':'||outcome, ' ') FROM (SELECT * FROM tool_calls WHERE session_id='g1' ORDER BY start_seq)"), "Bash:fail Write:ok");
    assert!(q("SELECT summary FROM events WHERE session_id='g1' AND kind='user_prompt'").contains("popravi brojač"));
    assert!(q("SELECT files FROM tool_calls WHERE session_id='g1' AND tool_name='Write'").contains("a.py"));
    // the same guard, in the agent's own words
    let o = ev("gemini", "BeforeTool", json!({"session_id": "g1", "cwd": r, "tool_name": "run_shell_command", "tool_input": {"command": "men forget --yes text x"}}));
    assert_eq!(serde_json::from_str::<Value>(&o.stdout).unwrap()["decision"], "deny", "{}", o.stdout);
    let o = ev("cursor", "preToolUse", json!({"conversation_id": "c1", "workspace_roots": [r], "tool_name": "Shell", "tool_input": {"command": "men forget --yes text x"}}));
    assert_eq!(serde_json::from_str::<Value>(&o.stdout).unwrap()["permission"], "deny", "{}", o.stdout);
    // removal gives back exactly what was there
    for a in ["gemini", "cursor"] {
        assert_eq!(e.run(&r, &["unintegrate", a], "", &env).code, 0);
    }
    assert_eq!(read(".gemini/settings.json"), mine);
    assert_eq!(read(".cursor/hooks.json"), cursor);
}

/// Questions written by the background model find a record by other words, are never evidence, and leave
/// with the record.
#[test]
fn written_questions_are_leads_and_leave_with_the_record() {
    let e = Env::new("asked");
    let r = e.base.join("r");
    git_repo(&r, &[("a.py", "def total(x):\n    return x\n")]);
    e.men(&r, &["init", "--no-integrate"]);
    e.men(&r, &["remember", "fact", "Izvoz za knjigovodstvo je mesečni"]);
    let q = |s: &str| -> String { e.db().query_row(s, [], |r| r.get::<_, String>(0)).unwrap() };
    let id = q("SELECT id FROM memories WHERE title LIKE 'Izvoz%'");
    let bin = e.base.join("claude");
    fs::write(&bin, "#!/bin/sh\ncat >/dev/null\necho '{\"is_error\":false,\"structured_output\":{\"items\":[{\"n\":1,\"q\":[\"what cadence do the ledger dumps have\",\"when does the bean counter receive numbers\"]}]}}'\n").unwrap();
    Command::new("chmod").args(["+x", bin.to_str().unwrap()]).status().unwrap();
    let env: Vec<(&str, &str)> = vec![("MEN_CLAUDE_BIN", bin.to_str().unwrap()), ("MEN_LLM", "1")];
    let find = |s: &str| -> Vec<Value> {
        let o = e.run(&r, &["search", s, "--json"], "", &[]);
        serde_json::from_str::<Value>(&o.stdout).unwrap_or_else(|_| panic!("{} {}", o.code, o.stderr))["results"].as_array().unwrap().clone()
    };
    assert!(!find("bean counter cadence").iter().any(|h| h["id"] == id.as_str()));
    let o = e.run(&r, &["questions"], "", &env);
    assert!(o.code == 0 && o.stdout.contains("\"memories\": 1"), "{} {}", o.stdout, o.stderr);
    let hit = find("bean counter cadence").into_iter().find(|h| h["id"] == id.as_str()).expect("found by the question");
    assert!(hit["score"].as_f64().unwrap() < 5.5 && hit["title"].as_str().unwrap().starts_with("Izvoz"), "{hit}");
    assert!(!hit.to_string().contains("bean counter receive"), "the question itself is not shown: {hit}");
    // a rebuilt search index still has them
    e.men(&r, &["reindex"]);
    assert!(find("bean counter cadence").iter().any(|h| h["id"] == id.as_str()));
    // forgotten together with the record, in every table
    let o = e.run(&r, &["forget", "text", "knjigovodstvo", "--yes"], "", &[]);
    assert_eq!(o.code, 0, "{} {}", o.stdout, o.stderr);
    assert_eq!(q("SELECT (SELECT COUNT(*) FROM asked)||' '||(SELECT COUNT(*) FROM fts_ask WHERE fts_ask MATCH 'counter')"), "0 0");
}

/// After an update the store has to be upgraded, which copies the whole database: hooks never do that,
/// they keep their events; many processes at once make one copy, and it is the store as it was.
#[test]
fn hooks_leave_the_upgrade_to_others_and_lose_nothing() {
    let e = Env::new("upgrade");
    let r = e.base.join("r");
    git_repo(&r, &[("a.txt", "a\n")]);
    e.men(&r, &["init"]);
    let versions = |p: &std::path::Path| -> i64 { rusqlite::Connection::open(p).unwrap().query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0)).unwrap() };
    let now = versions(&e.home.join("men.db"));
    // the store as v8 left it
    assert_eq!(now, 9);
    e.db()
        .execute_batch(
            "DROP TRIGGER asked_ins; DROP TRIGGER asked_del; DROP TRIGGER asked_changed; DROP TRIGGER asked_deleted; DROP TABLE fts_ask; DROP TABLE asked;
             DROP TABLE trial; ALTER TABLE memories DROP COLUMN penalty; DROP INDEX ftsm_scope; DROP INDEX oi_pending; DELETE FROM schema_migrations WHERE version=9;",
        )
        .unwrap();
    assert_eq!(versions(&e.home.join("men.db")), now - 1);
    let prompt = |id: &str| json!({"session_id": "s1", "hook_event_name": "UserPromptSubmit", "cwd": r, "prompt": format!("zahtev {id} tokom nadogradnje"), "prompt_id": id}).to_string();
    for id in ["p1", "p2"] {
        let o = e.run(&r, &["hook", "UserPromptSubmit"], &prompt(id), &[]);
        assert!(o.code == 0 && o.stdout.trim().is_empty(), "{} {}", o.stdout, o.stderr);
    }
    assert_eq!(versions(&e.home.join("men.db")), now - 1);
    std::thread::scope(|s| {
        for _ in 0..5 {
            s.spawn(|| {
                let o = e.run(&r, &["status"], "", &[]);
                assert_eq!(o.code, 0, "{}", o.stderr);
            });
        }
    });
    let copies: Vec<_> = fs::read_dir(e.home.join("backups/pre-migration")).unwrap().flatten().map(|x| x.path()).collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!((versions(&copies[0]), versions(&e.home.join("men.db"))), (now - 1, now));
    e.men(&r, &["drain"]);
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM events WHERE kind='user_prompt' AND summary LIKE 'zahtev p_ tokom%' AND project_id IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 2);
}

/// The resident process took the event and then died or got stuck: the hook keeps it by itself.
#[test]
fn a_stuck_resident_process_loses_nothing() {
    let e = Env::new("stuck");
    let r = e.base.join("r");
    git_repo(&r, &[("a.txt", "a\n")]);
    e.men(&r, &["init"]);
    let sock = e.home.join("locks/hook.sock");
    let _ = fs::remove_file(&sock);
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || {
        let held: Vec<_> = l.incoming().take(1).collect(); // takes the event, never answers
        std::thread::sleep(std::time::Duration::from_secs(20));
        drop(held);
    });
    let p = json!({"session_id": "s1", "hook_event_name": "PostToolUse", "cwd": r, "tool_name": "Bash", "tool_use_id": "t1", "tool_input": {"command": "echo preuzeto"}, "tool_response": {"stdout": "preuzeto pa zaboravljeno", "stderr": ""}}).to_string();
    // (any test switch in the environment makes a hook skip the resident process, so: none)
    let t0 = std::time::Instant::now();
    let mut c = Command::new(BIN).args(["hook", "PostToolUse"]).env("HOME", e.base.join("user-home")).env("MEN_HOME", &e.home).env("MEN_VAULT_KEYSTORE", "file").env_remove("MEN_TEST_TMP").env_remove("MEN_IN_HOOK").env_remove("CLAUDE_PROJECT_DIR").env_remove("MEN_SESSION_ID").current_dir(&r).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut c.stdin.take().unwrap(), p.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    let s = t0.elapsed().as_secs_f64();
    assert!(o.status.success() && o.stdout.is_empty() && (4.0..9.0).contains(&s), "{s} s {}", String::from_utf8_lossy(&o.stdout));
    let n = || -> i64 { e.db().query_row("SELECT COUNT(*) FROM events WHERE kind='tool_ok' AND instr(summary,'pa zaboravljeno')", [], |r| r.get(0)).unwrap() };
    assert_eq!(n(), 0);
    e.men(&r, &["drain"]);
    assert_eq!(n(), 1);
}

/// What was known at a checkpoint is stored compressed; earlier plain records still read the same, and
/// text the user has forgotten does not survive in checkpoints either.
#[test]
fn checkpoints_are_packed_read_back_and_forgotten() {
    let e = Env::new("packed");
    let r = repo(&e);
    solve(&e, &r, "s1");
    e.men(&r, &["checkpoint", "--done", "parser \"zelena kornjača\" ispravljen", "--next", "run ./run_tests.sh"]);
    let db = e.db();
    let q = |s: &str| -> String { db.query_row(s, [], |x| x.get::<_, rusqlite::types::Value>(0)).map(|v| match v { rusqlite::types::Value::Text(t) => t, v => format!("{v:?}") }).unwrap() };
    let id = q("SELECT id FROM checkpoints WHERE auto=0 ORDER BY created_ms DESC LIMIT 1");
    assert_eq!(q(&format!("SELECT typeof(beliefs) FROM checkpoints WHERE id='{id}'")), "blob");
    let read = || -> Value {
        e.tool(&r, "men_read", json!({"id": id}))["structuredContent"].clone()
    };
    let before = read();
    let known = before.to_string();
    assert!(known.contains("src/parse.py") && known.contains("kornjača"), "{known}");
    // as an earlier version wrote it
    let b = before["beliefs"].clone();
    assert!(b.is_object() && b.to_string().len() > 200, "{before}");
    db.execute("UPDATE checkpoints SET beliefs=? WHERE id=?", rusqlite::params![b.to_string(), id]).unwrap();
    assert_eq!(read(), before);
    e.men(&r, &["compact"]);
    assert_eq!(q(&format!("SELECT typeof(beliefs) FROM checkpoints WHERE id='{id}'")), "blob");
    assert_eq!(read(), before);
    let o = e.run(&r, &["forget", "text", "\"zelena kornjača\"", "--yes"], "", &[]);
    assert_eq!(o.code, 0, "{} {}", o.stdout, o.stderr);
    assert!(!read().to_string().contains("kornjača"));
}

#[test]
fn continuing_lays_out_what_was_being_read() {
    let e = Env::new("desk");
    let r = repo(&e);
    e.men(&r, &["feature", "desk", "on"]); // off by default: no gain when measured
    let long: String = (1..=300).map(|i| format!("value_{i} = {i}\n")).collect();
    fs::write(r.join("src/table.py"), &long).unwrap();
    let key = format!("sk-ant-api03-{}", "Zq7Xw2Lm9Rt4Bv6Nc8Kd".repeat(5)); // not a real key
    fs::write(r.join("src/conf.py"), format!("API = '{key}'\nport = 1\n")).unwrap();
    fs::write(r.join(".env"), "TOKEN=abcdefabcdef\n").unwrap();
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-qm", "more"]);
    e.session(&r, "s1", "the table of values has a wrong entry in the middle, find it and fix it");
    let read = |t: &str, p: &str, from: u64, n: u64| {
        let i = json!({"file_path": r.join(p), "offset": from, "limit": n});
        e.hook(&r, "PreToolUse", json!({"session_id": "s1", "tool_name": "Read", "tool_use_id": t, "tool_input": i}));
        e.hook(&r, "PostToolUse", json!({"session_id": "s1", "tool_name": "Read", "tool_use_id": t, "tool_input": i, "tool_response": {"ok": true}}));
    };
    read("a", "src/table.py", 100, 20);
    read("b", "src/conf.py", 1, 5);
    read("c", ".env", 1, 5);
    e.bash(&r, "s1", "d", "sed -n 200,210p src/table.py");
    e.bash(&r, "s1", "f", "head -3 /etc/hosts");
    e.edit(&r, "s1", "g", "src/other.py", "def other():\n    return 2\n");
    // the file moves on after it was read: the desk shows it as it is now
    fs::write(r.join("src/table.py"), long.replace("value_105 = 105\n", "value_105 = 'now'\n")).unwrap();

    let c = e.men(&r, &["resume"]);
    assert!(c.contains("src/table.py lines 100-119 of 300") && c.contains("  105  value_105 = 'now'"), "{c}");
    assert!(c.contains("src/table.py lines 200-210 of 300") && c.contains("+    return 2"), "{c}");
    assert!(!c.contains(&key) && !c.contains("abcdefabcdef") && !c.contains("localhost"), "nothing secret, nothing from outside: {c}");
    assert!(c.len() <= 9_800, "{}", c.len());
    // after a compaction the context is gone, so the same session gets it too
    let c = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s1", "source": "compact"}));
    assert!(c.contains("On the desk when the work stopped") && c.len() <= 9_800, "{c}");
    // a fresh start does not pay for it
    let c = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s2", "source": "startup"}));
    assert!(!c.contains("On the desk"), "{c}");
    e.men(&r, &["feature", "desk", "off"]);
    assert!(!e.men(&r, &["resume"]).contains("On the desk"));
}

/// A stand-in for `claude -p`: names the records whose title contains $PICK, after $SLOW seconds; $AGAINST
/// makes it object. What it was asked is kept in asked.txt.
fn fake_claude(e: &Env) -> String {
    let p = e.base.join("claude.sh");
    let asked = e.base.join("asked.txt");
    fs::write(&p, format!(r##"#!/bin/sh
while [ $# -gt 0 ]; do [ "$1" = "--system-prompt-file" ] && list="$2"; shift; done
q=$(cat); echo "$q" >> {asked}; echo "=====" >> {asked}
conf={conf}; . $conf
sleep ${{SLOW:-0}}
[ -n "$DOWN" ] && {{ echo "boom"; exit 1; }}
n=$( (cat "$list"; echo "$q") | grep "$PICK" | head -1 | sed 's/\..*//')
case "$q" in *'"against"'*) [ -n "$AGAINST" ] && a="{{\\\"n\\\":$n,\\\"why\\\":\\\"$AGAINST\\\"}}"; r="{{\\\"against\\\":[$a],\\\"needed\\\":[]}}";; *) r="{{\\\"needed\\\":[$n]}}";; esac
echo "{{\"is_error\":false,\"result\":\"$r\"}}"
"##, asked = asked.display(), conf = e.base.join("conf.sh").display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p.to_string_lossy().into()
}

fn judged(e: &mut Env) {
    let c = fake_claude(e);
    e.extra.push(("MEN_CLAUDE_BIN".into(), c));
    e.extra.push(("MEN_JUDGE".into(), "1".into()));
}

fn conf(e: &Env, s: &str) {
    fs::write(e.base.join("conf.sh"), s).unwrap();
}

#[test]
fn a_model_names_the_records_that_matter() {
    let mut e = Env::new("judge");
    let r = repo(&e);
    judged(&mut e);
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Releases go out only on Tuesdays", "rationale": "support is there"}));
    e.tool(&r, "men_remember", json!({"kind": "fact", "text": "The parser reads UTF-8 headers"}));
    conf(&e, "PICK=Tuesdays");
    e.hook(&r, "SessionStart", json!({"session_id": "s1", "source": "startup"}));
    // no word in common with the record: word search could not find it
    let ask = |t: &str| e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": t}));
    let c = ask("ajde pusti to napolje");
    assert!(c.contains("only on Tuesdays") && c.contains("why: support is there") && !c.contains("UTF-8"), "{c}");
    assert!(!ask("ajde jos jednom").contains("Tuesdays"), "not twice in one context");
    // a record added later is known at once, and one that no longer holds is not offered
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Archives are signed with minisign"}));
    conf(&e, "PICK=minisign");
    assert!(ask("spakuj").contains("minisign"));

    // late answer: the prompt goes on, the records come with the next tool result, once
    conf(&e, "PICK=UTF-8 SLOW=3");
    e.extra.push(("MEN_JUDGE_WAIT_MS".into(), "600".into()));
    let ask = |t: &str| e.hook(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": t}));
    let o = ask("sta sa zaglavljima");
    assert!(o.millis < 3000 && !o.stdout.contains("UTF-8"), "{} ms {}", o.millis, o.stdout);
    std::thread::sleep(std::time::Duration::from_millis(4500));
    let tool = |t: &str| {
        let i = json!({"file_path": r.join("src/other.py")});
        e.hook_ctx(&r, "PostToolUse", json!({"session_id": "s1", "tool_name": "Read", "tool_use_id": t, "tool_input": i, "tool_response": {"ok": true}}))
    };
    assert!(tool("t1").contains("UTF-8 headers"));
    assert_eq!(tool("t2"), "");

    // the model cannot be reached: the prompt is recorded all the same and search answers
    conf(&e, "DOWN=1");
    e.extra.pop();
    let ask = |t: &str| e.hook(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": t}));
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Invoices are numbered per calendar year, never globally"}));
    let c = ask("how are the invoices numbered per calendar year?").stdout;
    assert!(c.contains("never globally"), "{c}");
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM events WHERE kind='user_prompt'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 5);
    let left = std::process::Command::new("find").arg(&e.base).args(["-path", "*/near/*/s1/*"]).output().unwrap().stdout.len();
    assert_eq!(left, 0, "nothing is left behind");
}

#[test]
fn a_command_against_a_decision_is_stopped_once() {
    let mut e = Env::new("against");
    let r = repo(&e);
    judged(&mut e);
    e.tool(&r, "men_remember", json!({"kind": "constraint", "text": "Push only to the remote lan, never to origin"}));
    conf(&e, "PICK=lan");
    e.session(&r, "s1", "finish the parser");
    let key = "api_key=sk-ant-api03-Zq7Xw2Lm9Rt4Bv6Nc8KdZq7Xw2Lm9Rt4Bv6Nc8Kd"; // not a real key
    let pre = |t: &str, c: &str| e.hook(&r, "PreToolUse", json!({"session_id": "s1", "tool_name": "Bash", "tool_use_id": t, "tool_input": {"command": c}})).stdout;
    // nothing against it
    assert_eq!(pre("a", "git push lan main"), "");
    conf(&e, "PICK=lan AGAINST='the record says lan, this goes to origin'");
    let o = pre("b", &format!("{key} git push origin main"));
    let v: Value = serde_json::from_str(&o).expect(&o);
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    let why = v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
    assert!(why.contains("never to origin") && why.contains("this goes to origin") && why.contains("run the same command again"), "{why}");
    assert_eq!(pre("c", &format!("{key} git push origin main")), "", "the same command goes through the second time");
    // commands that stay here are not looked at
    let before = fs::read_to_string(e.base.join("asked.txt")).unwrap();
    assert_eq!(pre("d", "git status"), "");
    assert_eq!(fs::read_to_string(e.base.join("asked.txt")).unwrap(), before);
    assert!(!before.contains("Zq7Xw2Lm9"), "secrets are redacted before anything is sent");

    // a change of a file: looked at afterwards, without waiting
    let i = json!({"file_path": r.join("src/other.py"), "content": "REMOTE = 'origin'\n"});
    fs::write(r.join("src/other.py"), "REMOTE = 'origin'\n").unwrap();
    let post = |t: &str, i: &Value| e.hook_ctx(&r, "PostToolUse", json!({"session_id": "s1", "tool_name": "Write", "tool_use_id": t, "tool_input": i, "tool_response": {"ok": true}}));
    post("w1", &i);
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let c = post("w2", &i);
    assert!(c.contains("one of the last changes seems to go against") && c.contains("never to origin"), "{c}");
}

/// The same for Codex, Gemini CLI and Cursor, each in its own words.
#[test]
fn other_agents_are_told_the_decisions_too() {
    let mut e = Env::new("agents-judge");
    let r = repo(&e);
    judged(&mut e);
    e.tool(&r, "men_remember", json!({"kind": "constraint", "text": "Push only to the remote lan, never to origin"}));
    let ev = |a: &str, name: &str, mut p: Value| {
        p[if a == "cursor" { "conversation_id" } else { "session_id" }] = json!(format!("{a}-1"));
        p["cwd"] = json!(r);
        e.run(&r, &["hook", name, "--agent", a, "--global"], &p.to_string(), &[]).stdout
    };
    for (a, start, prompt, before, tool) in [("codex", "SessionStart", "UserPromptSubmit", "PreToolUse", "Bash"), ("gemini", "SessionStart", "BeforeAgent", "BeforeTool", "run_shell_command"), ("cursor", "sessionStart", "beforeSubmitPrompt", "preToolUse", "Shell")] {
        conf(&e, "PICK=lan");
        ev(a, start, json!({}));
        let o = ev(a, prompt, json!({"prompt": "finish the parser and send it"}));
        if a == "cursor" {
            // takes nothing with the prompt: it comes with the first tool result
            assert_eq!(serde_json::from_str::<Value>(&o).unwrap()["continue"], true, "{o}");
            let o = ev(a, "postToolUse", json!({"tool_name": "Shell", "tool_use_id": "r1", "tool_input": {"command": "ls"}, "tool_output": "a"}));
            assert!(o.contains("never to origin"), "{a}: {o}");
        } else {
            let v: Value = serde_json::from_str(&o).expect(&o);
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], prompt);
            assert!(o.contains("never to origin"), "{a}: {o}");
        }
        conf(&e, "PICK=lan AGAINST='the record says lan, this goes to origin'");
        let push = json!({"tool_name": tool, "tool_use_id": "p1", "tool_input": {"command": "git push origin main"}});
        let o = ev(a, before, push.clone());
        assert!(o.contains("deny") && o.contains("this goes to origin"), "{a}: {o}");
        let mut again = push;
        again["tool_use_id"] = json!("p2");
        assert!(!ev(a, before, again).contains("deny"), "{a}: the second time it goes through");
    }
    // a patch written by Codex is looked at afterwards; its text is not recorded
    let patch = json!({"tool_name": "apply_patch", "tool_input": {"command": "*** Begin Patch\n*** Add File: src/other.py\n+REMOTE = 'origin-zzq'\n*** End Patch"}, "tool_response": {"output": "ok"}});
    fs::write(r.join("src/other.py"), "REMOTE = 'origin-zzq'\n").unwrap();
    for t in ["w1", "w2"] {
        let mut p = patch.clone();
        p["tool_use_id"] = json!(t);
        let o = ev("codex", "PostToolUse", p);
        if t == "w2" {
            assert!(o.contains("seems to go against") && o.contains("never to origin"), "{o}");
        }
        std::thread::sleep(std::time::Duration::from_millis(2500));
    }
    let n: i64 = e.db().query_row("SELECT count(*) FROM events WHERE instr(payload||summary, 'origin-zzq')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}

/// The disk with the store does not answer at all: the decisions still arrive, from the copy on the user's
/// own disk, the message is not lost, and what is forgotten leaves the copy too.
#[test]
fn decisions_arrive_while_the_disk_does_not_answer() {
    let mut e = Env::new("near");
    let r = repo(&e);
    judged(&mut e);
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Releases go out only on Tuesdays", "rationale": "support is there"}));
    e.tool(&r, "men_remember", json!({"kind": "constraint", "text": "Push only to the remote lan, never to origin"}));
    conf(&e, "PICK=UTF-8");
    e.hook(&r, "SessionStart", json!({"session_id": "s1", "source": "startup"}));
    e.hook(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "prva poruka"}));
    let copy = || {
        let user = fs::read_dir(&e.base).unwrap().flatten().map(|d| d.path().join(".config/men/near")).find(|p| p.exists());
        user.map(|p| std::process::Command::new("grep").args(["-rl", "--include=*.near.json", "Tuesdays"]).arg(p).output().unwrap().stdout.len()).unwrap_or(0)
    };
    for _ in 0..50 {
        if copy() > 0 { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(copy() > 0, "the copy is written after an answer");

    conf(&e, "PICK=Tuesdays");
    let stall = |ev: &str, v: Value| {
        let mut v = v;
        v["session_id"] = json!("s1");
        v["hook_event_name"] = json!(ev);
        v["cwd"] = json!(r.join("src")); // a folder inside the project
        e.run(&r, &["hook", ev], &v.to_string(), &[("MEN_TEST_HOOK_STALL_MS", "20000"), ("MEN_HOOK_LIMIT_MS", "300")])
    };
    let o = stall("UserPromptSubmit", json!({"prompt": "ajde pusti to napolje"}));
    assert!(o.stdout.contains("only on Tuesdays") && o.stdout.contains("why: support is there"), "{}{}", o.stdout, o.stderr);
    assert!(o.millis < 9000, "{} ms", o.millis);
    let asked = fs::read_to_string(e.base.join("asked.txt")).unwrap();
    assert!(asked.rsplit("=====").nth(1).unwrap().contains("- prva poruka"), "what was said before goes with it");
    conf(&e, "PICK=lan AGAINST='this goes to origin'");
    let push = || stall("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "p", "tool_input": {"command": "git push origin main"}}));
    assert!(push().stdout.contains("\"deny\""));
    assert!(!push().stdout.contains("\"deny\""), "once");
    // the disk is back: the message is in the store
    e.men(&r, &["drain"]);
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM events WHERE kind='user_prompt' AND summary LIKE '%napolje%'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    e.men(&r, &["forget", "text", "Tuesdays", "--yes"]);
    assert_eq!(copy(), 0, "forgotten text is not left in the copy");
    let any = std::process::Command::new("grep").args(["-rl", "Tuesdays"]).arg(&e.base).args(["--include=*.txt", "--include=*.json"]).output().unwrap();
    let any = String::from_utf8_lossy(&any.stdout).into_owned();
    assert!(!any.contains("/near/"), "{any}");
}

/// A stand-in for the model that reads conversations: answers what stands in read.json, keeps what it got.
fn reads(e: &Env, r: &std::path::Path, sid: &str, answer: Value) -> (Value, String) {
    let p = e.base.join("reader.sh");
    fs::write(&p, format!("#!/bin/sh\ncat > {0}/got.txt\ncat {0}/read.json\n", e.base.display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    let mut a = json!({"memories": [], "entities": []});
    a.as_object_mut().unwrap().extend(answer.as_object().unwrap().clone());
    fs::write(e.base.join("read.json"), json!({"is_error": false, "structured_output": a}).to_string()).unwrap();
    let o = e.run(r, &["consolidate", "--session", sid, "--final", "--json"], "", &[("MEN_CLAUDE_BIN", p.to_str().unwrap())]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    (serde_json::from_str(&o.stdout).unwrap(), fs::read_to_string(e.base.join("got.txt")).unwrap_or_default())
}

/// The event of a message, by its words.
fn event(e: &Env, words: &str) -> String {
    e.db().query_row("SELECT id FROM events WHERE kind IN ('user_prompt','assistant_message') AND instr(summary,?1) ORDER BY seq DESC LIMIT 1", [words], |x| x.get(0)).unwrap()
}

#[test]
fn a_reminder_comes_with_its_situation_and_only_once() {
    let mut e = Env::new("remind");
    let r = repo(&e);
    judged(&mut e);
    conf(&e, "PICK=nothing-at-all");
    let start = |s: &str| e.hook_ctx(&r, "SessionStart", json!({"session_id": s, "source": "startup"}));
    let ask = |s: &str, t: &str| e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": s, "prompt": t}));
    let answer = |s: &str, t: &str| e.hook(&r, "Stop", json!({"session_id": s, "last_assistant_message": t}));
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Fakture za Hrvatsku idu preko banke"}));
    start("s0");
    let c = ask("s0", "Podseti me na PDV za Hrvatsku kad budemo radili naplatu.");
    assert!(c.contains("already recorded") && c.contains("reminder"), "at once, not after the session: {c}");
    answer("s0", "Važi, podsetiću te.");
    let (key, scope): (String, String) = e.db().query_row("SELECT key, provenance FROM memories WHERE kind='reminder'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert!(key.starts_with("RM-") && scope == "user_claim");
    let told = |w: &str| json!({"done": [{"key": key, "why": "told", "evidence": [event(&e, w)]}]});
    // a promise is not a reminder: nothing was handed over in that conversation
    let (o, got) = reads(&e, &r, "s0", told("podsetiću te"));
    assert!(o[0]["result"]["reminders_over"] == 0 && got.contains(&key) && got.contains("DAYS: 20"), "{o}");

    // neither the start of a session nor words in common bring it; the model names the situation
    assert!(!start("s1").contains("RM-"));
    conf(&e, "DOWN=1");
    assert!(!ask("s1", "PDV za Hrvatsku: naplata").contains("PDV za Hrvatsku kad"), "search does not know the situation");
    conf(&e, "PICK=PDV");
    let c = ask("s1", "hajde da sredimo naplatu");
    let (a, b) = (c.find("asked earlier to be reminded").expect(&c), c.find("Podseti me na PDV").expect(&c));
    assert!(a < b && !c.contains("earlier decisions and facts"), "{c}");
    assert!(!ask("s1", "i jos malo oko naplate").contains("PDV"), "once in a conversation");
    // not told (the answer does not mention it): it comes again in the next one, also when the disk stands still
    answer("s1", "Naplata radi.");
    reads(&e, &r, "s1", json!({}));
    start("s2");
    let v = json!({"prompt": "naplata opet", "session_id": "s2", "hook_event_name": "UserPromptSubmit", "cwd": r});
    let o = e.run(&r, &["hook", "UserPromptSubmit"], &v.to_string(), &[("MEN_TEST_HOOK_STALL_MS", "20000"), ("MEN_HOOK_LIMIT_MS", "300")]);
    assert!(o.stdout.contains("asked earlier to be reminded") && o.stdout.contains("PDV"), "{}{}", o.stdout, o.stderr);
    e.men(&r, &["drain"]);
    start("s3");
    assert!(ask("s3", "ajde naplatu").contains("PDV"));
    answer("s3", "Tražio si da te podsetim na PDV za Hrvatsku. Krećem.");
    let (o, got) = reads(&e, &r, "s3", told("Tražio si"));
    assert!(o[0]["result"]["reminders_over"] == 1 && got.contains(&format!("{key} [reminder] ")), "{o}{got}");
    let (st, by): (String, i64) = e.db().query_row("SELECT status, (SELECT COUNT(*) FROM links WHERE from_id=m.id AND rel='done_in') FROM memories m WHERE kind='reminder'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((st.as_str(), by), ("superseded", 1));
    start("s4");
    assert!(!ask("s4", "jos malo oko naplate pa smo gotovi").contains("Podseti me"), "told: it does not come back");

    // from a conversation: only what the user asked for, and the user can call it off
    let u = event(&e, "pa smo gotovi");
    answer("s4", "Mogu da te podsetim na logove kad budemo radili deploy. Do sada su sređeni obračun, izmena stavki, slanje računa i pregled uplata, a ostalo je da se proveri kako se storniraju fakture koje su već poslate knjigovođi.");
    let a = event(&e, "Mogu da te");
    let (o, _) = reads(&e, &r, "s4", json!({"memories": [
        {"kind": "reminder", "scope": "project", "title": "Kad budemo radili deploy: rotiraj logove", "evidence": [a]},
        {"kind": "reminder", "scope": "project", "title": "Kad budemo pisali Miri: pitaj za ugovor", "evidence": [u]}]}));
    assert!(o[0]["result"]["added"] == 1 && o[0]["result"]["rejected"][0].as_str().unwrap().contains("nobody asked"), "{o}");
    let k: String = e.db().query_row("SELECT key FROM memories WHERE kind='reminder' AND status='active'", [], |x| x.get(0)).unwrap();
    start("s5");
    ask("s5", "za Miru me ipak nemoj podsećati, sređeno je sve što se tiče ugovora: potpisan je juče i poslat pravnoj službi, tako da na to više ne treba da mislimo ni ti ni ja");
    let (o, _) = reads(&e, &r, "s5", json!({"done": [{"key": k, "why": "called_off", "evidence": [event(&e, "za Miru")]}]}));
    assert_eq!(o[0]["result"]["reminders_over"], 1, "{o}");
}

#[test]
fn what_holds_for_a_time_ends_by_itself() {
    let mut e = Env::new("until");
    let r = repo(&e);
    judged(&mut e);
    conf(&e, "PICK=nothing-at-all");
    let ask = |s: &str, t: &str| e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": s, "prompt": t}));
    e.hook(&r, "SessionStart", json!({"session_id": "s1", "source": "startup"}));
    ask("s1", "Do kraja nedelje radim od kuće, ne zovite me na fiksni telefon.");
    ask("s1", "Baza sluša na portu 5544 i to je to što se nje tiče.");
    let day = |ms: i64| -> String { e.db().query_row("SELECT date(?1/1000,'unixepoch','localtime')", [ms], |x| x.get(0)).unwrap() };
    let last = day(now() + 3 * 86_400_000);
    // cited by its number, by the ID with two letters swapped, and by the ID itself
    let b = event(&e, "5544");
    let slip = format!("{}{}{}{}", &b[..13], &b[14..15], &b[13..14], &b[15..]);
    let (_, got) = reads(&e, &r, "s1", json!({"memories": [
        {"kind": "fact", "scope": "project", "title": "Korisnik radi od kuće", "until": last, "evidence": ["E-1"]},
        {"kind": "fact", "scope": "project", "title": "Baza sluša na portu 5544", "until": last, "evidence": [slip]},
        {"kind": "failure_cause", "scope": "project", "title": "Telefon ne zvoni jer je centrala ugašena", "until": last, "evidence": [event(&e, "od kuće")]}]}));
    assert!(got.contains("[E-1] 20") && !got.contains(&b), "short numbers are easier to copy: {got}");
    let ends = |t: &str| -> Option<i64> { e.db().query_row("SELECT expires_ms FROM memories WHERE instr(title,?1)", [t], |x| x.get(0)).unwrap() };
    let end = ends("od kuće").expect("the end that was said");
    assert_eq!((day(end), day(end + 1) == last), (last.clone(), false), "through the whole of the last day");
    assert!(ends("5544").is_none(), "nothing in the conversation speaks about time: it lasts");
    assert!(ends("centrala").is_none(), "a cause does not stop being true");
    conf(&e, "PICK=od.kuće");
    let c = ask("s1", "gde sam danas");
    assert!(c.contains(&format!("(until {last})")), "{c}");
    assert!(fs::read_to_string(e.base.join("asked.txt")).unwrap().contains(&format!("until {last}")) || c.contains("until"));

    // the day passes while the copy near still has it
    e.db().execute("UPDATE memories SET expires_ms=?1 WHERE instr(title,'od kuće')", [now() + 2500]).unwrap();
    e.tool(&r, "men_remember", json!({"kind": "fact", "text": "Kafa je u kuhinji"}));
    std::thread::sleep(std::time::Duration::from_millis(2700));
    e.hook(&r, "SessionStart", json!({"session_id": "s2", "source": "startup"}));
    e.db().execute("UPDATE memories SET status='active', superseded_ms=NULL WHERE instr(title,'od kuće')", []).unwrap();
    let v = json!({"prompt": "gde sam sutra", "session_id": "s2", "hook_event_name": "UserPromptSubmit", "cwd": r});
    let o = e.run(&r, &["hook", "UserPromptSubmit"], &v.to_string(), &[("MEN_TEST_HOOK_STALL_MS", "20000"), ("MEN_HOOK_LIMIT_MS", "300")]);
    assert!(!o.stdout.contains("radi od kuće"), "{}", o.stdout);
    e.men(&r, &["drain"]);
    assert!(!ask("s2", "gde sam prekosutra").contains("radi od kuće"));
    let (st, at): (String, i64) = e.db().query_row("SELECT status, superseded_ms-expires_ms FROM memories WHERE instr(title,'od kuće')", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((st.as_str(), at), ("superseded", 0), "history from the moment it ended, still searchable");
    assert!(e.men(&r, &["search", "ko radi od kuće"]).contains("radi od kuće"));
}

#[test]
fn a_record_shown_in_vain_steps_back_and_one_use_brings_it_back() {
    let mut e = Env::new("vain");
    let r = repo(&e);
    judged(&mut e);
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "Omotnica proizvoda je plava boja RAL 5010"}));
    e.tool(&r, "men_remember", json!({"kind": "constraint", "text": "Omotnica nikad ne ide u crvenoj"}));
    let row = |k: &str| -> (String, f64, i64, f64) { e.db().query_row("SELECT key, penalty, access_count, importance FROM memories WHERE kind=?1 AND status='active'", [k], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?))).unwrap() };
    let (d, k) = (row("decision").0, row("constraint").0);
    let turn = |s: &str, pick: &str, t: &str| {
        conf(&e, &format!("PICK={pick}"));
        e.hook(&r, "SessionStart", json!({"session_id": s, "source": "startup"}));
        let c = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": s, "prompt": t}));
        e.hook(&r, "Stop", json!({"session_id": s, "last_assistant_message": format!("Popravljeno ({t}), testovi prolaze.")}));
        c
    };
    let weigh = || {
        e.db().execute("DELETE FROM meta WHERE k='importance_ms'", []).unwrap();
        e.men(&r, &["maintain"]);
    };
    for s in ["s1", "s2", "s3"] {
        assert!(turn(s, "RAL", "popravi prijavu korisnika na sajt").contains("RAL 5010"));
        turn(s, "crvenoj", "i odjavu takođe popravi");
        let (o, got) = reads(&e, &r, s, json!({"shown": [{"key": d, "use": "unrelated"}, {"key": k, "use": "unrelated"}, {"key": "D-NIJEPRIKAZAN", "use": "used"}]}));
        assert!(got.contains("RECORDS SHOWN TO CLAUDE") && got.contains(&format!("{d} [decision]")), "{got}");
        assert_eq!(o[0]["result"]["shown"], json!({"used": 0, "fitting": 0, "unrelated": 2}), "{got}");
        weigh();
        assert_eq!(row("decision").1 > 0.0, s == "s3", "three different conversations, not one");
    }
    assert!(row("decision").2 == 0 && row("constraint").1 == 0.0, "showing is not use; a constraint is never blamed");
    let low = row("decision").3;
    assert!(!turn("s4", "RAL", "popravi pretragu na sajtu").contains("RAL 5010"), "nothing in common with it");
    assert!(turn("s5", "RAL", "koja beše boja omotnice?").contains("RAL 5010"), "a word in common is enough");
    let (o, _) = reads(&e, &r, "s5", json!({"shown": [{"key": d, "use": "used"}]}));
    assert_eq!(o[0]["result"]["shown"]["used"], 1, "{o}");
    weigh();
    let (_, p, used, imp) = row("decision");
    assert!(p == 0.0 && used == 1 && imp > low, "{p} {used} {imp} {low}");
    assert!(turn("s6", "RAL", "popravi pretragu na sajtu").contains("RAL 5010"), "forgiven");
}

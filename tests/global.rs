//! Globalna integracija (`men integrate claude --global`): MEN u svakoj Claude sesiji.
mod common;
use common::*;
use serde_json::json;
use std::fs;

#[test]
fn global_hooks_auto_init_git_repos_without_duplicates() {
    let e = Env::new("global");
    let fake_home = e.base.join("user");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    // postojeći korisnikov settings mora ostati netaknut osim MEN unosa
    fs::write(fake_home.join(".claude/settings.json"), "{\n  \"model\": \"x\"\n}\n").unwrap();
    let h = fake_home.to_string_lossy().to_string();
    // bez `claude` u PATH-u: MCP korak se samo prijavi, ostalo se primeni
    let env: &[(&str, &str)] = &[("HOME", &h), ("PATH", "/usr/bin:/bin")];
    let o = e.run(&e.base, &["integrate", "claude", "--global"], "", env);
    assert_eq!(o.code, 0, "{}\n{}", o.stderr, o.stdout);
    let s = fs::read_to_string(fake_home.join(".claude/settings.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["model"], "x", "{s}");
    assert!(v["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str().unwrap().contains("hook SessionStart --global --men-managed"), "{s}");
    let md = fs::read_to_string(fake_home.join(".claude/CLAUDE.md")).unwrap();
    assert!(md.contains("MEN:BEGIN") && md.contains("NOT_INITIALIZED"), "{md}");

    let hook = |cwd: &std::path::Path, ev: &str, p: serde_json::Value| {
        let mut p = p;
        p["hook_event_name"] = json!(ev);
        p["cwd"] = json!(cwd);
        p["transcript_path"] = json!("/nonexistent/t.jsonl");
        let o = e.run(cwd, &["hook", ev, "--global", "--men-managed"], &p.to_string(), env);
        assert_eq!(o.code, 0, "{}", o.stderr);
        o
    };
    let count = |root: &std::path::Path| -> i64 {
        e.db().query_row("SELECT COUNT(*) FROM events e JOIN worktrees w ON w.id=e.worktree_id WHERE w.root=?", [fs::canonicalize(root).unwrap().to_string_lossy()], |r| r.get(0)).unwrap()
    };

    // 1) nov git repo: prva sesija ga sama inicijalizuje i beleži
    let a = e.base.join("a");
    git_repo(&a, &[("main.py", "print(1)\n")]);
    hook(&a, "SessionStart", json!({"session_id": "g1", "source": "startup"}));
    hook(&a, "UserPromptSubmit", json!({"session_id": "g1", "prompt": "popravi main"}));
    let st = e.men(&a, &["status"]);
    assert!(!st.contains("not initialized"), "{st}");
    assert!(count(&a) >= 2, "događaji u auto-inicijalizovanom repou");
    assert!(fs::read_to_string(a.join(".git/info/exclude")).unwrap().contains("Memory"));

    // 2) direktorijum bez Git-a: ništa
    let plain = e.base.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let o = hook(&plain, "SessionStart", json!({"session_id": "g2", "source": "startup"}));
    assert!(o.stdout.trim().is_empty());
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM worktrees WHERE root LIKE '%/plain'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "bez Git-a nema auto-inicijalizacije");

    // 3) repo sa .nomen: ništa
    let b = e.base.join("b");
    git_repo(&b, &[("x.txt", "x\n")]);
    fs::write(b.join(".nomen"), "").unwrap();
    hook(&b, "SessionStart", json!({"session_id": "g3", "source": "startup"}));
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM worktrees WHERE root LIKE '%/b'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, ".nomen isključuje repo");

    // 4) projekat sa sopstvenom integracijom: globalni hook ćuti, projektni beleži jednom
    let c = e.base.join("c");
    git_repo(&c, &[("y.txt", "y\n")]);
    e.men(&c, &["init", "--no-scan"]);
    e.run(&c, &["integrate", "claude"], "", env);
    let before = count(&c);
    hook(&c, "UserPromptSubmit", json!({"session_id": "g4", "prompt": "samo jednom"}));
    assert_eq!(count(&c), before, "globalni hook ne sme da duplira projektni");
    e.hook(&c, "UserPromptSubmit", json!({"session_id": "g4", "prompt": "samo jednom"}));
    assert_eq!(count(&c), before + 1);

    // 5) uklanjanje: samo MEN unosi
    let o = e.run(&e.base, &["unintegrate", "claude", "--global"], "", env);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let s = fs::read_to_string(fake_home.join(".claude/settings.json")).unwrap();
    assert!(!s.contains("men-managed") && s.contains("\"model\""), "{s}");
    assert!(!fs::read_to_string(fake_home.join(".claude/CLAUDE.md")).unwrap_or_default().contains("MEN:BEGIN"));
}

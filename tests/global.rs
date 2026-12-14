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

#[test]
fn setup_is_one_command_for_hooks_mcp_vectors_and_the_interface() {
    let e = Env::new("setup");
    let fake_home = e.base.join("user");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    let h = fake_home.to_string_lossy().to_string();
    let env: &[(&str, &str)] = &[("HOME", &h), ("PATH", "/usr/bin:/bin")];
    let o = e.run(&e.base, &["setup"], "", env);
    assert_eq!(o.code, 0, "{}\n{}", o.stderr, o.stdout);
    let s = fs::read_to_string(fake_home.join(".claude/settings.json")).unwrap();
    assert!(s.contains("hook SessionStart --global --men-managed"), "{s}");
    assert!(fs::read_to_string(fake_home.join(".claude/CLAUDE.md")).unwrap().contains("MEN:BEGIN"));
    assert!(o.stdout.contains("Search by meaning") && o.stdout.contains("Web interface: http://127.0.0.1:7777"), "{}", o.stdout);
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let port: String = db.query_row("SELECT v FROM meta WHERE k='ui_autostart_port'", [], |r| r.get(0)).unwrap();
    assert_eq!(port, "7777", "the interface starts with every session");
    // opting out of the extras
    let e2 = Env::new("setup2");
    let o = e2.run(&e2.base, &["setup", "--no-vectors", "--no-ui"], "", env);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(!o.stdout.contains("Web interface") && !o.stdout.contains("Search by meaning"), "{}", o.stdout);
}

#[test]
fn one_command_per_folder_init_connects_and_integrate_initializes() {
    let e = Env::new("onecmd");
    let fake_home = e.base.join("user");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    let h = fake_home.to_string_lossy().to_string();
    let env: &[(&str, &str)] = &[("HOME", &h), ("PATH", "/usr/bin:/bin")];
    // without the global integration: `men init` alone connects the folder to Claude Code
    let a = e.base.join("a");
    git_repo(&a, &[("app.py", "x=1\n")]);
    let o = e.run(&a, &["init"], "", env);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(o.stdout.contains("Claude Code: connected"), "{}", o.stdout);
    assert!(fs::read_to_string(a.join(".mcp.json")).unwrap().contains("men"));
    assert!(fs::read_to_string(a.join(".claude/settings.local.json")).unwrap().contains("UserPromptSubmit"));
    assert!(fs::read_to_string(a.join("CLAUDE.md")).unwrap().contains("MEN"));
    // `men integrate claude` alone initializes the folder first
    let b = e.base.join("b");
    git_repo(&b, &[("main.rs", "fn main(){}\n")]);
    let o = e.run(&b, &["integrate", "claude"], "", env);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(o.stdout.contains("MEN initialized"), "{}", o.stdout);
    assert!(e.run(&b, &["status"], "", env).code == 0);
    assert!(fs::read_to_string(b.join(".mcp.json")).unwrap().contains("men"));
    // opting out
    let c = e.base.join("c");
    git_repo(&c, &[("x.txt", "x\n")]);
    let o = e.run(&c, &["init", "--no-integrate"], "", env);
    assert_eq!(o.code, 0);
    assert!(!c.join(".mcp.json").exists());
    // with the global integration on, init does not add a project copy of it
    assert_eq!(e.run(&e.base, &["integrate", "claude", "--global", "--no-ui", "--no-vectors"], "", env).code, 0);
    let d = e.base.join("d");
    git_repo(&d, &[("y.txt", "y\n")]);
    let o = e.run(&d, &["init"], "", env);
    assert!(o.stdout.contains("global integration covers"), "{}", o.stdout);
    assert!(!d.join(".mcp.json").exists());
}

#[test]
fn init_refuses_a_folder_of_projects_and_forget_project_removes_one_completely() {
    let e = Env::new("broad");
    let fake_home = e.base.join("user");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    let h = fake_home.to_string_lossy().to_string();
    let env: &[(&str, &str)] = &[("HOME", &h), ("PATH", "/usr/bin:/bin")];
    // a folder that holds projects is not one project
    let all = e.base.join("Projects");
    for p in ["alpha", "beta", "gamma"] {
        fs::create_dir_all(all.join(p)).unwrap();
        fs::write(all.join(p).join("package.json"), "{}").unwrap();
    }
    let o = e.run(&all, &["init"], "", env);
    assert_ne!(o.code, 0);
    assert!(o.stderr.contains("folder of projects") && o.stderr.contains("--force"), "{}", o.stderr);
    assert!(!all.join(".men-id").exists(), "nothing recorded");
    let o = e.run(&fake_home, &["init"], "", env);
    assert!(o.code != 0 && o.stderr.contains("home folder"), "{}", o.stderr);
    // one of them is fine
    let a = all.join("alpha");
    fs::write(a.join("index.js"), "function hello(){ return 'zdravo' }\n").unwrap();
    let o = e.run(&a, &["init", "--no-integrate"], "", env);
    assert_eq!(o.code, 0, "{}", o.stderr);
    e.run(&a, &["remember", "decision", "Alpha koristi Express"], "", env);
    e.run(&a, &["remember", "preference", "--scope", "personal", "Volim kratke odgovore"], "", env);
    assert!(e.run(&a, &["search", "zdravo"], "", env).stdout.contains("index.js"));
    assert!(e.run(&a, &["search", "Express"], "", env).stdout.contains("Alpha koristi"));
    // preview changes nothing; the agent shell cannot execute it
    let o = e.run(&a, &["forget", "project", "alpha"], "", env);
    assert!(o.stdout.contains("Preview only") && o.stdout.contains("alpha"), "{}", o.stdout);
    let o = e.run(&a, &["forget", "project", "alpha", "--yes"], "", &[env[0], env[1], ("CLAUDECODE", "1")]);
    assert_eq!(o.code, 3, "{}{}", o.stdout, o.stderr);
    assert!(a.join(".men-id").exists());
    let o = e.run(&a, &["forget", "project", "alpha", "--yes"], "", env);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(!a.join(".men-id").exists(), "the folder marker is gone");
    assert!(a.join("index.js").exists(), "the user's files are untouched");
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let n = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(n("SELECT COUNT(*) FROM projects"), 0);
    assert_eq!(n("SELECT COUNT(*) FROM file_states") + n("SELECT COUNT(*) FROM events") + n("SELECT COUNT(*) FROM objects") + n("SELECT COUNT(*) FROM fts_code"), 0);
    assert_eq!(n("SELECT COUNT(*) FROM memories WHERE scope='personal' AND title LIKE 'Volim kratke%'"), 1, "personal knowledge stays");
    assert_eq!(n("SELECT COUNT(*) FROM memories WHERE title LIKE 'Alpha koristi%'"), 0);
    // the folder can be set up again from scratch
    let o = e.run(&a, &["init", "--no-integrate"], "", env);
    assert!(o.code == 0 && o.stdout.contains("MEN initialized"), "{}", o.stdout);
}

#[test]
fn init_in_a_subfolder_of_a_folder_project_makes_that_folder_its_own_project() {
    let e = Env::new("nested");
    let parent = e.base.join("work");
    fs::create_dir_all(parent.join("notes")).unwrap();
    fs::write(parent.join("notes/a.txt"), "parent file\n").unwrap();
    assert_eq!(e.run(&parent, &["init", "--no-integrate", "--force"], "", &[]).code, 0);
    let child = parent.join("support");
    fs::create_dir_all(&child).unwrap();
    fs::write(child.join("ticket.txt"), "child file\n").unwrap();
    let o = e.run(&child, &["init", "--no-integrate"], "", &[]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(o.stdout.contains("MEN initialized") && o.stdout.contains("support"), "{}", o.stdout);
    assert!(o.stdout.contains("\"captured\": 1") && !o.stdout.contains("parent file"), "only its own files are read: {}", o.stdout);
    assert!(child.join(".men-id").is_file());
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    assert_eq!(db.query_row("SELECT COUNT(*) FROM projects", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    // the parent's next scan leaves the child out
    let s = e.men_json(&parent, &["snapshot"]);
    let cur: i64 = db.query_row("SELECT COUNT(*) FROM current_files c JOIN worktrees w ON w.id=c.worktree_id WHERE w.root=? AND c.path LIKE 'support/%' AND c.status NOT IN ('deleted','excluded')", [parent.canonicalize().unwrap().to_string_lossy()], |r| r.get(0)).unwrap();
    assert_eq!(cur, 0, "{s}");
}

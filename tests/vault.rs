//! Vault: secrets MEN sees are stored encrypted and can be found and read again — by the user always,
//! by Claude only when the user's own message asks for a credential.
mod common;
use common::*;
use serde_json::json;
use std::fs;

const DB_PASS: &str = "Kx9!vaultDbPass2026";
const PROSE: &str = "Zima2026!stagingAdm";
const MYSQL: &str = "S3cretMysqlRoot77";
const SAVED: &str = "plain-words-no-rule-catches";

#[test]
fn vault_captures_finds_reveals_and_never_stores_plaintext() {
    let e = Env::new("vault");
    let r = e.base.join("shop");
    git_repo(&r, &[("app.py", "print(1)\n")]);
    // a sensitive file: its contents are never stored as a file, its values go to the vault
    fs::write(r.join(".env"), format!("# local\nDB_HOST=localhost\nDB_PASSWORD=\"{DB_PASS}\"\nexport API_TOKEN=tok_live_0123456789abcdef\n")).unwrap();
    e.men(&r, &["init", "--name", "shop"]);
    e.men(&r, &["snapshot"]);

    let list = e.men_json(&r, &["vault", "list"]);
    let names: Vec<&str> = list["entries"].as_array().unwrap().iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"DB_PASSWORD") && names.contains(&"API_TOKEN") && names.contains(&"DB_HOST"), "{list}");
    let dbp = list["entries"].as_array().unwrap().iter().find(|v| v["name"] == "DB_PASSWORD").unwrap();
    assert!(dbp["source"].as_str().unwrap().contains(".env"), "{dbp}");
    assert!(!list.to_string().contains(DB_PASS), "list never shows values");
    // descriptive titles: the neighbouring DB_HOST names the server, the name reads as words
    assert_eq!(dbp["title"], "Database password · localhost", "{dbp}");
    let tok = list["entries"].as_array().unwrap().iter().find(|v| v["name"] == "API_TOKEN").unwrap();
    assert_eq!(tok["title"], "API token", "{tok}");

    // a password in the user's own words + one in a command
    e.session(&r, "s1", &format!("lozinka za staging admin je {PROSE}"));
    assert_eq!(e.bash(&r, "s1", "t1", &format!("echo mysql -u root -p{MYSQL} shop")), 0);
    let ev: String = e.db().query_row("SELECT summary FROM events WHERE kind='user_prompt' ORDER BY seq DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    assert!(ev.contains("[REDACTED:prose_secret V-"), "the event keeps a reference: {ev}");

    let found = e.men_json(&r, &["vault", "find", "staging", "admin"]);
    let first = &found["entries"][0];
    assert!(first["name"].as_str().unwrap().contains("staging admin"), "{found}");
    let prose_id = first["id"].as_str().unwrap().to_string();
    // both database passwords come before DB_HOST (asked for a password, not a host)
    let found = e.men_json(&r, &["vault", "find", "šifra", "za", "bazu"]);
    let top: Vec<&str> = found["entries"].as_array().unwrap().iter().take(2).map(|v| v["name"].as_str().unwrap()).collect();
    assert!(top.contains(&"DB_PASSWORD") && !top.contains(&"DB_HOST"), "{found}");
    let found = e.men_json(&r, &["vault", "find", "DB_PASSWORD"]);
    assert_eq!(found["entries"][0]["name"], "DB_PASSWORD", "{found}");
    let my = e.men_json(&r, &["vault", "find", "mysql", "root"]);
    let mp = my["entries"].as_array().unwrap().iter().find(|v| v["kind"] == "mysql_password_flag").expect("mysql entry");
    assert_eq!(mp["title"], "MySQL password · user root · from a command", "{mp}");
    // found by words of the title too ("database password" → DB_PASSWORD)
    let f = e.men_json(&r, &["vault", "find", "database", "localhost"]);
    assert_eq!(f["entries"][0]["name"], "DB_PASSWORD", "{f}");

    // the user reads a value in their own terminal
    assert_eq!(e.men(&r, &["vault", "get", &prose_id]).trim(), PROSE);

    // Claude: the latest user message does not ask for a credential → refused
    e.hook(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "dodaj test za app.py"}));
    let g = e.tool(&r, "men_vault_get", json!({"id": dbp["id"]}));
    assert_eq!(g["isError"], true, "{g}");
    assert!(g.to_string().contains("VAULT_NEEDS_USER_REQUEST") && !g.to_string().contains(DB_PASS), "{g}");
    let o = e.run(&r, &["vault", "get", dbp["id"].as_str().unwrap()], "", &[("CLAUDECODE", "1"), ("MEN_SESSION_ID", "s1")]);
    assert_eq!(o.code, 3, "agent shell refused too: {}", o.stdout);
    assert!(!o.stdout.contains(DB_PASS));

    // …the user asks → the prompt context names the entry, and Claude may read it
    let ctx = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "daj mi šifru za bazu"}));
    assert!(ctx.contains("MEN vault") && ctx.contains("DB_PASSWORD") && !ctx.contains(DB_PASS), "{ctx}");
    let f = e.tool(&r, "men_vault_find", json!({"query": "baza password"}));
    assert!(!f.to_string().contains(DB_PASS), "find never returns values");
    let g = e.tool(&r, "men_vault_get", json!({"id": dbp["id"]}));
    assert_eq!(g["isError"], false, "{g}");
    assert_eq!(g["structuredContent"]["value"], DB_PASS);

    // Claude repeats the value in its answer: stored masked, although no rule would catch it alone
    e.hook(&r, "Stop", json!({"session_id": "s1", "last_assistant_message": format!("Lozinka baze: {DB_PASS} (iz .env)")}));
    // `men vault get` run through Bash: only the fact that it ran is recorded
    e.hook(&r, "PostToolUse", json!({"session_id": "s1", "tool_name": "Bash", "tool_use_id": "t9", "tool_input": {"command": format!("men vault get {prose_id}")}, "tool_response": {"stdout": PROSE, "stderr": ""}}));

    // a value Claude saves explicitly (no rule would recognise it)
    let s = e.tool(&r, "men_vault_save", json!({"name": "router admin", "value": SAVED, "note": "TP-Link in the office"}));
    assert_eq!(s["isError"], false, "{s}");
    let f = e.men_json(&r, &["vault", "find", "router"]);
    assert_eq!(f["entries"][0]["name"], "router admin", "{f}");

    // reads are logged
    let log = e.men_json(&r, &["vault", "log"]);
    assert!(log["reveals"].as_array().unwrap().iter().any(|x| x["who"] == "model"), "{log}");

    e.men(&r, &["drain"]);
    e.men(&r, &["export"]);
    // nowhere in the store (db, WAL, spool, objects, export, vault) is any value in plain text
    for v in [DB_PASS, PROSE, MYSQL, SAVED, "tok_live_0123456789abcdef"] {
        let hits = grep_bytes(&e.home, v.as_bytes());
        assert!(hits.is_empty(), "{v} in clear text: {hits:?}");
        let hits = grep_bytes(&r.join("Memory"), v.as_bytes());
        assert!(hits.is_empty(), "{v} in the Markdown export: {hits:?}");
    }

    // backup → restore elsewhere → with the exported key the vault opens
    let key = e.men(&r, &["vault", "key", "export"]).trim().to_string();
    assert_eq!(key.len(), 64);
    let bdir = e.base.join("bk");
    e.men(&r, &["backup", bdir.to_str().unwrap()]);
    let into = e.base.join("restored");
    e.men(&r, &["restore", bdir.to_str().unwrap(), "--into", into.to_str().unwrap()]);
    let e2 = Env { base: e.base.clone(), home: into.clone(), now_ms: None, extra: vec![] };
    let o = e2.run(&e.base, &["vault", "get", &prose_id], "", &[]);
    assert_ne!(o.code, 0, "no key in the restored store yet");
    let o = e2.run(&e.base, &["vault", "key", "import"], &key, &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(e2.men(&e.base, &["vault", "get", &prose_id]).trim(), PROSE);

    // forgetting the text removes it from the vault too; Claude cannot remove entries
    let o = e.run(&r, &["vault", "rm", &prose_id], "", &[("CLAUDECODE", "1")]);
    assert_eq!(o.code, 3);
    e.men(&r, &["forget", "text", MYSQL, "--yes"]);
    let my = e.men_json(&r, &["vault", "find", "mysql", "root"]);
    assert!(!my["entries"].as_array().unwrap().iter().any(|v| v["kind"] == "mysql_password_flag"), "{my}");
}

#[test]
fn rotated_env_value_keeps_history() {
    let e = Env::new("vault-rot");
    let r = e.base.join("svc");
    git_repo(&r, &[("main.go", "package main\n")]);
    fs::write(r.join(".env"), "STRIPE_SECRET=first-value-123\n").unwrap();
    e.men(&r, &["init"]);
    e.men(&r, &["snapshot"]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(r.join(".env"), "STRIPE_SECRET=second-value-456\n").unwrap();
    e.men(&r, &["snapshot"]);
    let cur = e.men_json(&r, &["vault", "list"]);
    let rows: Vec<_> = cur["entries"].as_array().unwrap().iter().filter(|v| v["name"] == "STRIPE_SECRET").collect();
    assert_eq!(rows.len(), 1, "one current value: {cur}");
    let id = rows[0]["id"].as_str().unwrap().to_string();
    assert_eq!(e.men(&r, &["vault", "get", &id]).trim(), "second-value-456");
    let all = e.men_json(&r, &["vault", "list", "--old"]);
    assert_eq!(all["entries"].as_array().unwrap().iter().filter(|v| v["name"] == "STRIPE_SECRET").count(), 2, "{all}");
}

/// Secrets stored before the vault existed (old .env scan, older events) are taken in by `men vault import`.
#[test]
fn import_takes_in_existing_secrets() {
    let e = Env::new("vault-imp");
    let r = e.base.join("old");
    git_repo(&r, &[("a.txt", "a\n")]);
    fs::write(r.join(".env"), "OLD_DB_PASSWORD=older-pass-9911\n").unwrap();
    // the vault is off while this store is filled (as before the vault existed)
    let off: &[(&str, &str)] = &[("MEN_VAULT_KEYSTORE", "off")];
    assert_eq!(e.run(&r, &["init"], "", off).code, 0);
    e.run(&r, &["snapshot"], "", off);
    let o = e.run(&r, &["hook", "UserPromptSubmit"], &json!({"hook_event_name": "UserPromptSubmit", "session_id": "o1", "cwd": r, "prompt": "the password for the old ftp is Ftp!old2020x"}).to_string(), off);
    assert_eq!(o.code, 0);
    assert!(e.men_json(&r, &["vault", "list"])["entries"].as_array().map(|a| a.is_empty()).unwrap_or(true));
    // a record written before today's rules existed still holds the value in plain text
    e.db().execute("UPDATE events SET summary='the password for the old ftp is Ftp!old2020x' WHERE kind='user_prompt'", []).unwrap();
    let v = e.men_json(&r, &["vault", "import"]);
    assert_eq!(v["file_values"], 1, "{v}");
    assert!(v["text_values"].as_u64().unwrap() >= 1, "{v}");
    let f = e.men_json(&r, &["vault", "find", "OLD_DB_PASSWORD"]);
    assert_eq!(e.men(&r, &["vault", "get", f["entries"][0]["id"].as_str().unwrap()]).trim(), "older-pass-9911");
    let f = e.men_json(&r, &["vault", "find", "old", "ftp"]);
    assert_eq!(e.men(&r, &["vault", "get", f["entries"][0]["id"].as_str().unwrap()]).trim(), "Ftp!old2020x");
}

/// The vault serves every session: also in a folder MEN does not track (not a git repo, no `men init`).
#[test]
fn vault_works_in_untracked_folders() {
    let e = Env::new("vault-anywhere");
    let r = e.base.join("shop");
    git_repo(&r, &[("app.py", "print(1)\n")]);
    fs::write(r.join(".env"), format!("DB_HOST=db.shop.test\nDB_PASSWORD={DB_PASS}\n")).unwrap();
    e.men(&r, &["init", "--name", "shop"]);
    e.men(&r, &["snapshot"]);
    let elsewhere = e.base.join("downloads");
    fs::create_dir_all(&elsewhere).unwrap();

    // finding: the whole vault, no project needed
    let f = e.tool(&elsewhere, "men_vault_find", json!({"query": "database password"}));
    assert_eq!(f["isError"], false, "{f}");
    let entry = f["structuredContent"]["entries"][0].clone();
    assert_eq!(entry["name"], "DB_PASSWORD", "{f}");
    assert!(entry["title"].as_str().unwrap().contains("db.shop.test"), "{entry}");
    let all = e.tool(&elsewhere, "men_vault_find", json!({}));
    assert!(all["structuredContent"]["entries"].as_array().unwrap().len() >= 2, "empty query lists everything: {all}");

    // reading: the default policy still needs the user's own request, noted by the hook (no text kept)
    e.hook(&elsewhere, "UserPromptSubmit", json!({"session_id": "u1", "prompt": "napravi README"}));
    let g = e.tool(&elsewhere, "men_vault_get", json!({"id": entry["id"]}));
    assert_eq!(g["isError"], true, "{g}");
    assert!(g.to_string().contains("VAULT_NEEDS_USER_REQUEST") && !g.to_string().contains(DB_PASS), "{g}");
    let ctx = e.hook_ctx(&elsewhere, "UserPromptSubmit", json!({"session_id": "u1", "prompt": "daj mi šifru za shop bazu"}));
    assert!(ctx.contains("MEN vault") && ctx.contains("DB_PASSWORD") && !ctx.contains(DB_PASS), "{ctx}");
    let g = e.tool(&elsewhere, "men_vault_get", json!({"id": entry["id"]}));
    assert_eq!(g["structuredContent"]["value"], DB_PASS, "{g}");
    // …and through Claude's shell
    let o = e.run(&elsewhere, &["vault", "get", entry["id"].as_str().unwrap()], "", &[("CLAUDECODE", "1")]);
    assert_eq!(o.stdout.trim(), DB_PASS, "{}", o.stderr);
    assert!(!fs::read_to_string(e.home.join("vault.db")).unwrap_or_default().contains("šifru"), "the prompt text is not kept");

    // the prompt cannot be forged from Claude's shell here either
    let o = e.hook(&elsewhere, "PreToolUse", json!({"session_id": "u1", "tool_name": "Bash", "tool_input": {"command": "echo '{}' | men hook UserPromptSubmit"}}));
    assert!(o.stdout.contains("\"deny\""), "{}", o.stdout);
    // nothing about this folder is journaled
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM events WHERE summary LIKE '%downloads%' OR payload LIKE '%downloads%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[test]
fn secrets_left_in_old_records_are_replaced_by_their_reference() {
    let e = Env::new("vault-mask");
    let r = e.base.join("shop");
    git_repo(&r, &[("app.py", "print(1)\n")]);
    fs::write(r.join(".env"), format!("DB_HOST=database-host-one\nDB_PASSWORD=\"{DB_PASS}\"\n")).unwrap();
    e.men(&r, &["init", "--name", "shop"]);
    e.men(&r, &["snapshot"]);
    e.session(&r, "s1", "sredi izvestaj o prodaji na database-host-one");
    e.men(&r, &["remember", "decision", "Izvestaj o prodaji ide petkom"]);
    e.men(&r, &["drain"]);
    // as an older version left it: the password in the message, in a record and in the search index
    let db = e.db();
    let leak = format!("sredi izvestaj, lozinka {DB_PASS} vazi");
    assert!(db.execute("UPDATE events SET summary=?1, payload=json_object('prompt', ?1) WHERE kind='user_prompt'", [&leak]).unwrap() > 0);
    assert!(db.execute("UPDATE fts_mem SET text=?1 WHERE kind='event:user_prompt'", [&leak]).unwrap() > 0);
    assert!(db.execute("UPDATE memories SET body=?1", [&leak]).unwrap() > 0);

    let count = || -> i64 {
        ["SELECT count(*) FROM events WHERE instr(summary||payload, ?1)", "SELECT count(*) FROM fts_mem WHERE instr(text, ?1)", "SELECT count(*) FROM memories WHERE instr(body, ?1)"]
            .iter()
            .map(|q| db.query_row(q, [DB_PASS], |r| r.get::<_, i64>(0)).unwrap())
            .sum()
    };
    let before = count();
    let dry = e.men_json(&r, &["audit", "--mask"]);
    assert_eq!(dry["applied"], false);
    assert_eq!(dry["found"].as_array().unwrap().len(), 1, "the host is not a secret: {dry}");
    assert!(!dry.to_string().contains(DB_PASS));
    assert_eq!(count(), before, "looking changes nothing");
    let id = dry["found"][0]["id"].as_str().unwrap().to_string();
    e.men_json(&r, &["audit", "--mask", "--apply", "--skip", &id]);
    assert_eq!(count(), before, "a skipped entry is left alone");

    e.men_json(&r, &["audit", "--mask", "--apply"]);
    assert_eq!(count(), 0);
    let p: String = db.query_row("SELECT payload FROM events WHERE kind='user_prompt'", [], |r| r.get(0)).unwrap();
    let p: serde_json::Value = serde_json::from_str(&p).unwrap();
    assert_eq!(p["prompt"], json!(format!("sredi izvestaj, lozinka [REDACTED:vault {id}] vazi")));
    // the value is still there for the user, the rest of the text is still found, the file has no trace
    assert_eq!(e.men(&r, &["vault", "get", &id]).trim(), DB_PASS);
    let n: i64 = db.query_row("SELECT count(*) FROM fts_mem WHERE fts_mem MATCH 'izvestaj AND vazi'", [], |r| r.get(0)).unwrap();
    assert!(n > 0);
    assert_eq!(e.men_json(&r, &["audit", "--mask"])["found"], json!([]));
    drop(db);
    for f in ["men.db", "men.db-wal"] {
        let raw = fs::read(e.home.join(f)).unwrap_or_default();
        assert!(!raw.windows(DB_PASS.len()).any(|w| w == DB_PASS.as_bytes()), "{f} still holds it");
    }
}

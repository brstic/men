//! MEN v2: automatic consolidation (fake `claude -p`), personal scope, entities, context at SessionStart.
mod common;
use common::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const FAKE: &str = r#"#!/bin/sh
in=$(cat)
printf '%s' "$in" > "$FAKE_IN"
id=$(printf '%s' "$in" | grep -o '\[E-[0-9A-Z]*\] [0-9-]* [0-9:]* USER' | head -1 | sed 's/^\[\([^]]*\)\].*/\1/')
cat <<JSON
{"type":"result","is_error":false,"structured_output":{"memories":[
 {"kind":"decision","scope":"project","title":"Baza je PostgreSQL 16, ne MySQL","body":"JSONB polja za konfiguraciju","rationale":"korisnik je tako odlučio","alternatives":["MySQL 8"],"evidence":["$id"]},
 {"kind":"preference","scope":"personal","title":"Korisnik želi kratke odgovore na srpskom","evidence":["$id"]},
 {"kind":"fact","scope":"project","title":"Izmišljena činjenica bez dokaza","evidence":["E-NEPOSTOJI0000000"]}],
 "entities":[{"type":"person","name":"Marko Petrović","summary":"DevOps kolega, radi deploy","attrs":{"email":"marko@firma.rs"},"evidence":["$id"]}]}}
JSON
"#;

fn fake_bin(e: &Env, name: &str, body: &str) -> std::path::PathBuf {
    let f = e.base.join(name);
    fs::write(&f, body).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).unwrap();
    f
}

#[test]
fn consolidation_extracts_with_evidence_personal_scope_and_no_secrets() {
    let e = Env::new("cons");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    let fake = fake_bin(&e, "fake-claude.sh", FAKE);
    let fin = e.base.join("fake-in.txt");
    e.session(
        &r,
        "s1",
        "Koristimo PostgreSQL 16 umesto MySQL zbog JSONB polja. Kolega Marko Petrović (marko@firma.rs) radi deploy. Moj token je ghp_abcdefghijklmnopqrstuvwxyz0123456789 i odgovaraj kratko na srpskom.",
    );
    let envs = [("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_IN", fin.to_str().unwrap())];
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &envs);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let sent = fs::read_to_string(&fin).unwrap();
    assert!(sent.contains("PostgreSQL 16"), "the conversation is sent");
    assert!(!sent.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"), "secrets are redacted before the model sees them");
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let row = |sql: &str| -> Option<(String, String, Option<String>, String)> { db.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok() };
    let d = row("SELECT scope, origin, project_id, provenance FROM memories WHERE title LIKE 'Baza je PostgreSQL%'").expect("decision extracted");
    assert_eq!((d.0.as_str(), d.1.as_str(), d.2.is_some()), ("project", "auto:llm", true));
    assert_eq!(d.3, "model_inference", "an extraction is the extractor's reading, not the user's claim");
    let p = row("SELECT scope, origin, project_id, provenance FROM memories WHERE title LIKE 'Korisnik želi kratke%'").expect("personal preference extracted");
    assert_eq!((p.0.as_str(), p.2.is_none()), ("personal", true));
    assert!(row("SELECT scope, origin, project_id, provenance FROM memories WHERE title LIKE 'Izmišljena%'").is_none(), "no evidence from this batch → rejected");
    let ent: String = db.query_row("SELECT summary FROM entities WHERE name='Marko Petrović' AND tombstoned=0", [], |r| r.get(0)).expect("entity");
    assert!(ent.contains("DevOps"));
    // nothing new → no second call
    let o2 = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &envs);
    assert!(o2.stdout.contains("skipped"), "only its own extractions are new: {}", o2.stdout);
    let calls: i64 = db.query_row("SELECT SUM(calls) FROM llm_usage", [], |r| r.get(0)).unwrap();
    assert_eq!(calls, 1);
    // the agent shell cannot force a run past the user's switch/limit
    let o3 = e.run(&r, &["consolidate", "--session", "s1", "--force"], "", &[("CLAUDECODE", "1")]);
    assert_ne!(o3.code, 0);
    // a new session starts with the profile and the person card is delivered when named
    let ctx = e.hook_ctx(&r, "SessionStart", serde_json::json!({"session_id": "s2", "source": "startup"}));
    assert!(ctx.contains("kratke odgovore"), "profile in SessionStart: {ctx}");
    let d = e.hook_ctx(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s2", "prompt": "pitaj za deploy, Marko Petrović zna kako ide"}));
    assert!(d.contains("DevOps"), "entity card for a named person: {d}");
    // search finds the extracted decision
    let s = e.men(&r, &["search", "koja baza podataka"]);
    assert!(s.contains("PostgreSQL 16"), "{s}");
}

#[test]
fn consolidation_off_switch_and_daily_limit() {
    let e = Env::new("cons-off");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "x=1\n")]);
    e.men(&r, &["init"]);
    e.session(&r, "s1", "Ovo je dovoljno dug zahtev o tome kako se pravi release za Windows build mašinu.");
    let fake = fake_bin(&e, "never.sh", "#!/bin/sh\necho called > \"$FAKE_IN\"\nexit 1\n");
    let fin = e.base.join("called.txt");
    let envs = [("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_IN", fin.to_str().unwrap())];
    e.men(&r, &["settings", "set", "llm_consolidation", "off"]);
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &envs);
    assert!(o.stdout.contains("disabled"), "{}", o.stdout);
    assert!(!fin.exists(), "switched off: the model is never called");
    // the agent shell cannot switch it back on
    let o = e.run(&r, &["settings", "set", "llm_consolidation", "on"], "", &[("CLAUDECODE", "1")]);
    assert_ne!(o.code, 0);
    e.men(&r, &["settings", "set", "llm_consolidation", "on"]);
    e.men(&r, &["settings", "set", "llm_daily_limit", "1"]);
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    db.execute("INSERT INTO llm_usage(day,calls,chars_in,chars_out,failures) VALUES(date('now','localtime'),1,0,0,0)", []).unwrap();
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &envs);
    assert!(o.stdout.contains("limit"), "{}", o.stdout);
    assert!(!fin.exists(), "over the daily limit: deferred, not called");
}

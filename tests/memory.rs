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

/// F3/F5/F6: deterministic extraction from the user's own words, commits as events, a deletion Claude
/// can only request, a time filter in recall, and a procedure checked against what actually ran.
#[test]
fn statements_commits_forget_requests_time_filter_and_revalidation() {
    use serde_json::json;
    let e = Env::new("stmts");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    let ctx = e.session(&r, "s1", "ok");
    let _ = ctx;
    let c = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "Remember that the staging database is reset every Sunday. Always run make check before committing. My email is ana@example.com"}));
    assert!(c.contains("MEN already recorded"), "{c}");
    let db = e.db();
    let row = |sql: &str| -> (String, String, String, i64) { db.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap() };
    let f = row("SELECT kind, scope, provenance, reviewed FROM memories WHERE title LIKE 'The staging database%'");
    assert_eq!((f.0.as_str(), f.1.as_str(), f.2.as_str(), f.3), ("fact", "project", "user_claim", 0));
    let rule = row("SELECT kind, scope, status, reviewed FROM memories WHERE title LIKE 'Always run make check%'");
    assert_eq!((rule.0.as_str(), rule.2.as_str()), ("instruction", "proposed"), "a rule from a sentence is only a proposal");
    let me = row("SELECT kind, scope, provenance, reviewed FROM memories WHERE title LIKE 'My email is%'");
    assert_eq!(me.1, "personal");
    // the same sentence again does not duplicate
    e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "remember that the staging database is reset every Sunday"}));
    let n: i64 = db.query_row("SELECT COUNT(*) FROM memories WHERE title LIKE 'The staging database%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    // narrative "always" is not a rule
    e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s1", "prompt": "it always fails on CI, can you look"}));
    let rules: i64 = db.query_row("SELECT COUNT(*) FROM memories WHERE kind='instruction'", [], |r| r.get(0)).unwrap();
    assert_eq!(rules, 1);

    // a commit becomes its own event with the message
    std::fs::write(r.join("app.py"), "x=2\n").unwrap();
    assert_eq!(e.bash(&r, "s1", "c1", "git add -A && git -c user.email=t@example.invalid -c user.name=t commit -qm 'Switch billing to integer cents' -m 'Float rounding broke VAT totals'"), 0);
    let cm: String = db.query_row("SELECT summary FROM events WHERE kind='commit'", [], |r| r.get(0)).expect("commit event");
    assert!(cm.contains("Switch billing to integer cents") && cm.contains("Float rounding"), "{cm}");
    let s = e.men(&r, &["search", "integer cents billing"]);
    assert!(s.contains("commit"), "{s}");

    // Claude can only ask to forget; nothing is deleted until the user approves
    let mid: String = db.query_row("SELECT id FROM memories WHERE title LIKE 'The staging database%'", [], |r| r.get(0)).unwrap();
    let fr = e.tool(&r, "men_forget_request", json!({"what": "memory", "target": mid, "reason": "the user said this is wrong"}));
    assert_eq!(fr["structuredContent"]["status"], "pending", "{fr}");
    let still: i64 = db.query_row("SELECT tombstoned FROM memories WHERE id=?", [&mid], |r| r.get(0)).unwrap();
    assert_eq!(still, 0);
    let req: String = db.query_row("SELECT id FROM events WHERE kind='forget_request'", [], |r| r.get(0)).unwrap();
    assert!(req.len() > 3);

    // time filter: a period named in the question keeps only that period
    let t = e.tool(&r, "men_recall", json!({"query": "staging database reset", "when": "last month"}));
    assert_eq!(t["structuredContent"]["results"].as_array().map(|a| a.len()), Some(0), "nothing from last month: {t}");
    let t = e.tool(&r, "men_recall", json!({"query": "staging database reset", "when": "today"}));
    assert!(t.to_string().contains("staging database"), "{t}");
    let t = e.tool(&r, "men_recall", json!({"query": "staging database reset", "mode": "lexical"}));
    assert!(t.to_string().contains("staging database"), "{t}");

    // a procedure whose host last failed is flagged at session start
    e.bash(&r, "s1", "b1", "ssh -o BatchMode=yes -o ConnectTimeout=1 deploy@203.0.113.9 true");
    e.men(&r, &["remember", "procedure", "Deploy: ssh deploy@203.0.113.9 and restart the service"]);
    let start = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s2", "source": "startup"}));
    assert!(start.contains("FAILED"), "procedure revalidated against the last ssh run: {start}");
}

#[test]
fn automatic_backup_keeps_rotation_and_writes_a_second_destination() {
    let e = Env::new("bk2");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    e.session(&r, "s1", "dodaj proveru ulaza");
    let (d1, d2) = (e.base.join("bk-main"), e.base.join("bk-second"));
    // five older snapshots on five different days in the main destination
    let snaps = d1.join("men-backup").join("db");
    fs::create_dir_all(&snaps).unwrap();
    let now = std::time::SystemTime::now();
    for i in 1..=5u64 {
        let f = snaps.join(format!("B-old{i}.db"));
        fs::write(&f, b"x").unwrap();
        let t = now - std::time::Duration::from_secs(i * 86_400);
        fs::File::options().write(true).open(&f).unwrap().set_modified(t).unwrap();
    }
    let o = e.run(&r, &["settings", "set", "auto_backup_dest", d1.to_str().unwrap()], "", &[]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let o = e.run(&r, &["settings", "set", "auto_backup_dest2", d2.to_str().unwrap()], "", &[]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let o = e.run(&r, &["drain", "--budget-ms", "20000"], "", &[]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let n_main = fs::read_dir(&snaps).unwrap().filter(|x| x.as_ref().unwrap().path().extension().map(|e| e == "db").unwrap_or(false)).count();
    assert_eq!(n_main, 6, "an automatic backup keeps 7 daily copies (5 old + the new one), not only 3");
    assert!(d2.join("men-backup").join("manifest.json").exists(), "the second destination got a backup too");
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let dests: i64 = db.query_row("SELECT COUNT(DISTINCT dest) FROM backups WHERE ok=1", [], |r| r.get(0)).unwrap();
    assert_eq!(dests, 2);
    // a manual backup still keeps only the newest 3
    let m = e.base.join("bk-manual");
    for _ in 0..4 {
        e.session(&r, "s2", "još jedna izmena");
        let o = e.run(&r, &["backup", m.to_str().unwrap()], "", &[]);
        assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    }
    assert_eq!(fs::read_dir(m.join("men-backup").join("db")).unwrap().count(), 3);
}

const FAKE_REVIEW: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$FAKE_ARGS"
in=$(cat)
k1=$(printf '%s' "$in" | grep -o '^### [A-Z]-[0-9A-Z]* .decision' | head -1 | sed 's/^### //; s/ .*//')
k2=$(printf '%s' "$in" | grep -o '^### [A-Z]-[0-9A-Z]* .preference' | tail -1 | sed 's/^### //; s/ .*//')
k3=$(printf '%s' "$in" | grep -o '^### [A-Z]-[0-9A-Z]* .preference' | head -1 | sed 's/^### //; s/ .*//')
if [ -n "$FAKE_UNSURE" ]; then
cat <<JSON
{"type":"result","is_error":false,"structured_output":{"decisions":[{"key":"$k1","action":"unsure","reason":"contradicts another entry"}]}}
JSON
else
cat <<JSON
{"type":"result","is_error":false,"structured_output":{"decisions":[
 {"key":"$k1","action":"drop","reason":"transient"},
 {"key":"$k3","action":"keep","reason":"useful"},
 {"key":"$k2","action":"edit","title":"Korisnik želi kratke odgovore, na srpskom","reason":"clearer"}]}}
JSON
fi
"#;

#[test]
fn automatic_review_decides_instead_of_the_user_and_a_drop_can_be_restored() {
    let e = Env::new("review");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    let fake = fake_bin(&e, "fake-claude.sh", FAKE);
    let fin = e.base.join("fake-in.txt");
    e.session(&r, "s1", "Koristimo PostgreSQL 16 umesto MySQL zbog JSONB polja. Odgovaraj kratko na srpskom.");
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &[("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_IN", fin.to_str().unwrap())]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    // the reviewer waits a moment after extraction; age the entries
    db.execute("UPDATE memories SET created_ms=created_ms-600000 WHERE origin LIKE 'auto:%'", []).unwrap();
    let rev = fake_bin(&e, "fake-review.sh", FAKE_REVIEW);
    let args = e.base.join("fake-args.txt");
    let envs = [("MEN_CLAUDE_BIN", rev.to_str().unwrap()), ("FAKE_ARGS", args.to_str().unwrap())];
    let o = e.run(&r, &["review", "run"], "", &envs);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(o.stdout.contains("dropped 1") && o.stdout.contains("fixed 1"), "{}", o.stdout);
    let a = fs::read_to_string(&args).unwrap();
    assert!(a.contains("opus") && a.contains("--effort") && a.contains("medium") && a.contains("--json-schema"), "stronger model, medium effort, structured output: {a}");
    let n = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(n("SELECT COUNT(*) FROM memories WHERE origin LIKE 'auto:%' AND reviewed=0 AND status='active'"), 0, "nothing is left for the user");
    assert_eq!(n("SELECT COUNT(*) FROM memories WHERE title='Korisnik želi kratke odgovore, na srpskom' AND status='active' AND reviewed=2 AND scope='personal'"), 1, "fixed title, a new version");
    let dropped: String = db.query_row("SELECT key FROM memories m JOIN links l ON l.from_id=m.id AND l.rel='auto_dropped'", [], |r| r.get(0)).unwrap();
    assert!(!e.men(&r, &["search", "koja baza podataka"]).contains("PostgreSQL 16"), "a dropped entry leaves recall");
    // the user can undo it
    let o = e.run(&r, &["review", "restore", &dropped], "", &[]);
    assert!(o.stdout.contains("restored"), "{}{}", o.stdout, o.stderr);
    assert!(e.men(&r, &["search", "koja baza podataka"]).contains("PostgreSQL 16"), "restored entry is searchable again");
    // only what the reviewer could not decide reaches the user
    db.execute("UPDATE memories SET reviewed=0 WHERE key=?", [&dropped]).unwrap();
    let o = e.run(&r, &["review", "run"], "", &[envs[0], envs[1], ("FAKE_UNSURE", "1")]);
    assert!(o.stdout.contains("unsure 1"), "{}", o.stdout);
    assert_eq!(n("SELECT COUNT(*) FROM memories WHERE reviewed=-1 AND status='active'"), 1);
    let st = e.run(&r, &["review", "status"], "", &[]);
    assert!(st.stdout.contains("\"pending\": 0") && st.stdout.contains("unsure 1"), "{}", st.stdout);
    // the user picks the models and effort; nonsense is refused
    assert_eq!(e.run(&r, &["settings", "set", "review_model", "gpt-9"], "", &[]).code == 0, false);
    assert_eq!(e.run(&r, &["settings", "set", "review_effort", "turbo"], "", &[]).code == 0, false);
    assert_eq!(e.run(&r, &["settings", "set", "review_model", "sonnet"], "", &[]).code, 0);
    assert_eq!(e.run(&r, &["settings", "set", "review_effort", "high"], "", &[]).code, 0);
    db.execute("UPDATE memories SET reviewed=0 WHERE reviewed=-1", []).unwrap();
    e.run(&r, &["review", "run"], "", &[envs[0], envs[1], ("FAKE_UNSURE", "1")]);
    let a = fs::read_to_string(&args).unwrap();
    assert!(a.contains("sonnet") && a.contains("high"), "{a}");
}

/// Notes what it was sent, part by part; a record named in "updates" is given a new version.
const FAKE_PARTS: &str = r#"#!/bin/sh
n=$(ls "$FAKE_DIR" | wc -l | tr -d ' ')
cat > "$FAKE_DIR/$n"
id=$(grep -o '\[E-[0-9A-Z]*\] [0-9-]* [0-9:]* USER' "$FAKE_DIR/$n" | head -1 | sed 's/^\[\([^]]*\)\].*/\1/')
key=$(grep -o 'D-[0-9A-Z]* .decision|project. Kes cuvamo u Memcached' "$FAKE_DIR/$n" | head -1 | cut -d' ' -f1)
up=""; [ -n "$key" ] && up="\"updates\":\"$key\","
cat <<JSON
{"type":"result","is_error":false,"structured_output":{"memories":[{"kind":"decision","scope":"project",$up"title":"Odluka iz dela broj $n razgovora","evidence":["$id"]}],"entities":[]}}
JSON
"#;

#[test]
fn a_long_conversation_is_read_whole_and_an_old_decision_is_replaced() {
    let e = Env::new("consparts");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    // an old decision, then far more newer records than the extractor is shown by age
    e.men(&r, &["remember", "decision", "Kes cuvamo u Memcached na serveru gama"]);
    for i in 0..90 {
        e.men(&r, &["remember", "fact", &format!("Cinjenica broj {i} o izvestaju {}", i * 7)]);
    }
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    db.execute("UPDATE memories SET created_ms=created_ms-86400000 WHERE title LIKE 'Kes cuvamo%'", []).unwrap();
    let long = "tekst o poslu ".repeat(200);
    e.hook(&r, "SessionStart", serde_json::json!({"session_id": "s1", "source": "startup"}));
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": format!("PRVI-DEO kes vise ne cuvamo u Memcached nego u Redis. {long}")}));
    for i in 0..45 {
        e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": format!("poruka {i} {long}")}));
    }
    let fake = fake_bin(&e, "fake-parts.sh", FAKE_PARTS);
    let dir = e.base.join("parts");
    fs::create_dir_all(&dir).unwrap();
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &[("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_DIR", dir.to_str().unwrap())]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let parts: Vec<String> = (0..fs::read_dir(&dir).unwrap().count()).map(|n| fs::read_to_string(dir.join(n.to_string())).unwrap()).collect();
    assert!(parts.len() >= 2, "a long conversation takes several calls: {}", parts.len());
    assert!(parts[0].contains("PRVI-DEO"), "the beginning is not left out");
    for i in 0..45 {
        assert_eq!(parts.iter().filter(|p| p.contains(&format!("poruka {i} "))).count(), 1, "message {i} is read once");
    }
    let old: String = db.query_row("SELECT status FROM memories WHERE title LIKE 'Kes cuvamo%'", [], |r| r.get(0)).unwrap();
    assert_eq!(old, "superseded", "the old decision was found among many newer records and replaced");
}

#[test]
fn a_new_record_is_told_what_it_may_replace_and_the_export_keeps_hand_edits() {
    let e = Env::new("nearby");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    e.men(&r, &["remember", "decision", "Izvestaji za knjigovodstvo se salju petkom ujutru"]);
    let v = e.tool(&r, "men_remember", serde_json::json!({"kind": "decision", "text": "Izvestaji za knjigovodstvo se salju ponedeljkom uvece"}))["structuredContent"].clone();
    assert!(v["in_force_nearby"][0]["title"].as_str().unwrap_or("").contains("petkom"), "{v}");
    let key = v["in_force_nearby"][0]["key"].as_str().unwrap().to_string();
    let again = e.tool(&r, "men_remember", serde_json::json!({"kind": "decision", "text": "Izvestaji za knjigovodstvo se salju ponedeljkom uvece", "key": key, "expected_version": 1}));
    assert_eq!(again["structuredContent"]["version"], 2, "{again}");
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM memories WHERE status='active' AND title LIKE 'Izvestaji%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "one decision is in force, not two or three");
    // the export: a page edited by hand is kept aside, others are written over without a word
    e.men(&r, &["export"]);
    let page = r.join("Memory/decisions").join(format!("{key}.md"));
    let gen1 = fs::read_to_string(&page).unwrap();
    e.men(&r, &["export"]);
    assert_eq!(gen1, fs::read_to_string(&page).unwrap(), "unchanged pages are not written again");
    fs::write(&page, format!("{gen1}\nrucna izmena\n")).unwrap();
    // the record of what was written was lost (a crash in the middle): no false conflict for the untouched ones
    rusqlite::Connection::open(e.home.join("men.db")).unwrap().execute("UPDATE export_pages SET hash='x'", []).unwrap();
    e.men(&r, &["remember", "decision", "Izvestaji za knjigovodstvo se salju utorkom", "--key", &key]);
    e.men(&r, &["export"]);
    let c: Vec<_> = fs::read_dir(r.join("Memory/notes/conflicts")).unwrap().flatten().collect();
    assert_eq!(c.len(), 1, "only the page edited by hand");
    assert!(fs::read_to_string(c[0].path()).unwrap().contains("rucna izmena"));
}

/// "1. da 2. ne" means nothing without the question: Claude's answers are kept whole, reach the extractor
/// with what the user said next, survive a disk that is away, and are not doubled by the transcript.
#[test]
fn what_claude_said_is_kept_and_read_with_the_agreement() {
    let e = Env::new("answers");
    let r = e.base.join("repo");
    git_repo(&r, &[("app.py", "x=1\n")]);
    e.men(&r, &["init"]);
    let ask = format!("Uradio sam pregled. {} Predlog: 1. kes selimo na Redis 2. dnevnike brisemo posle 7 dana. Da li da uradim?", "dugacko objasnjenje o radu ".repeat(300));
    e.hook(&r, "SessionStart", serde_json::json!({"session_id": "s1", "source": "startup"}));
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": "pregledaj kes i dnevnike i predlozi sta da menjamo"}));
    e.hook(&r, "Stop", serde_json::json!({"session_id": "s1", "last_assistant_message": ask}));
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": "1. da 2. ne, dnevnike cuvamo godinu dana"}));
    // a continuation asked for by another hook is an answer too
    e.hook(&r, "Stop", serde_json::json!({"session_id": "s1", "stop_hook_active": true, "last_assistant_message": "Kes je sada na Redis."}));
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let kept: Vec<String> = db.prepare("SELECT summary FROM events WHERE kind='assistant_message' ORDER BY seq").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert_eq!(kept, vec![ask.clone(), "Kes je sada na Redis.".to_string()], "whole, in order");

    let fake = fake_bin(&e, "fake-parts.sh", FAKE_PARTS);
    let dir = e.base.join("parts");
    fs::create_dir_all(&dir).unwrap();
    let o = e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &[("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_DIR", dir.to_str().unwrap())]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let part = fs::read_to_string(dir.join("0")).unwrap();
    let (q, a) = (part.find("kes selimo na Redis 2. dnevnike brisemo").expect("the end of a long answer is read"), part.find("1. da 2. ne").unwrap());
    assert!(q < a);

    // a bare "da" in the next part is read, together with the question that ended the part before
    let run = || e.run(&r, &["consolidate", "--session", "s1", "--final", "--json"], "", &[("MEN_CLAUDE_BIN", fake.to_str().unwrap()), ("FAKE_DIR", dir.to_str().unwrap())]);
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": "i sta dalje sa bekapom?"}));
    e.hook(&r, "Stop", serde_json::json!({"session_id": "s1", "last_assistant_message": "Predlazem bekap u 02:00 na server delta. Slazes li se?"}));
    run();
    let n = fs::read_dir(&dir).unwrap().count();
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": "da"}));
    run();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), n + 1, "the short answer is worth a call");
    let part = fs::read_to_string(dir.join(n.to_string())).unwrap();
    assert!(part.find("said just before").unwrap() < part.find("server delta").unwrap() && part.contains("the new part:"), "{part}");
    e.hook(&r, "Stop", serde_json::json!({"session_id": "s1", "last_assistant_message": "Podeseno."}));
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s1", "prompt": "ok"}));
    run();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), n + 1, "an ok that answers nothing is not");

    // the same session's transcript: the answer that is there already is not added again, a missing one is
    let proj = e.base.join("transcripts/p");
    fs::create_dir_all(&proj).unwrap();
    let line = |t: &str, text: &str, at: &str| serde_json::json!({"type": t, "timestamp": at, "message": {"role": t, "content": [{"type": "text", "text": text}]}}).to_string();
    let lines = [
        line("user", "pregledaj", "2026-12-01T10:00:00Z"), line("assistant", "Gledam fajlove.", "2026-12-01T10:00:05Z"), line("assistant", &ask, "2026-12-01T10:01:00Z"),
        line("user", "1. da 2. ne", "2026-12-01T10:02:00Z"), line("assistant", "Gotovo, a port je 6380.", "2026-12-01T10:03:00Z"),
    ];
    fs::write(proj.join("s1.jsonl"), lines.join("\n")).unwrap();
    fs::write(proj.join("unknown.jsonl"), lines.join("\n")).unwrap();
    for added in [1, 0] {
        let o = e.men(&r, &["import-transcript", "--answers", e.base.join("transcripts").to_str().unwrap()]);
        let v: serde_json::Value = serde_json::from_str(&o).unwrap();
        assert_eq!((v["sessions"].as_i64(), v["answers_added"].as_i64()), (Some(1), Some(added)), "{v}");
    }
    let n: i64 = db.query_row("SELECT count(*) FROM events WHERE kind='assistant_message' AND summary LIKE 'Gledam%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "the narration of the work is not an answer");
}

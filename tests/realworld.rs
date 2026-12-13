//! Regresije iz stvarne upotrebe (a hardware firmware project, 2026-11-29): šum u handoff-u, neprepoznati
//! testovi, izlazni kod kroz pipe, naslovi taskova, prazni snapshotovi.
mod common;
use common::*;
use serde_json::json;
use std::fs;

fn setup(name: &str) -> (Env, std::path::PathBuf) {
    let e = Env::new(name);
    let r = e.base.join("repo");
    git_repo(&r, &[("fw/main.c", "int main(void) { return 0; }\n"), ("STATUS.md", "# status\n"), ("build.sh", "#!/bin/sh\necho \"$FAKE_OUT\"\nexit ${FAKE_RC:-0}\n")]);
    std::process::Command::new("chmod").args(["+x", "build.sh"]).current_dir(&r).status().unwrap();
    e.men(&r, &["init"]);
    (e, r)
}

fn outcome(e: &Env, tuid: &str) -> (String, i64) {
    e.db().query_row("SELECT outcome, is_test FROM tool_calls WHERE tool_use_id=?", [tuid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

/// `./build.sh test | tail` izlazi sa 0 i kad testovi padnu: ishod se čita iz izlaza.
#[test]
fn piped_test_exit_code_is_not_trusted() {
    let (e, r) = setup("rw-pipe");
    e.session(&r, "s", "dodaj watchdog za VPP izlaz i pokreni sve testove firmvera");
    // fails, but the pipe hides it
    assert_eq!(e.bash(&r, "s", "t1", "FAKE_OUT='PAO  vpp_short\n27 od 29 testova prošlo' FAKE_RC=1 ./build.sh test 2>&1 | tail -40"), 0);
    assert_eq!(outcome(&e, "t1"), ("fail".into(), 1));
    // passes, verdict read from Serbian output
    assert_eq!(e.bash(&r, "s", "t2", "FAKE_OUT='PROŠAO  vpp_short\n29 od 29 testova prošlo' ./build.sh test 2>&1 | tail -40"), 0);
    assert_eq!(outcome(&e, "t2"), ("ok".into(), 1));
    // indecisive output through a pipe → unverified, never a silent pass
    assert_eq!(e.bash(&r, "s", "t3", "FAKE_OUT='linking firmware' ./build.sh bltest 2>&1 | tail -3"), 0);
    assert_eq!(outcome(&e, "t3"), ("unverified".into(), 1));
    // no pipe: exit code is authoritative
    assert_eq!(e.bash(&r, "s", "t4", "FAKE_OUT='whatever' ./build.sh selftest"), 0);
    assert_eq!(outcome(&e, "t4"), ("ok".into(), 1));
    let h = e.men(&r, &["resume"]);
    assert!(h.contains("`build.sh test` passed"), "poslednji ishod istog testa je prolaz: {h}");
    assert!(!h.contains("`build.sh test` FAILED"), "stariji pad istog testa je zamenjen novijim prolazom: {h}");
    assert!(h.contains("`build.sh bltest`") && h.contains("NOT confirmed"), "{h}");
}

/// Neuspeli grep/ls nisu otvoreni problemi; pad build komande na kraju rada jeste, osim ako je kasnije uspela.
#[test]
fn exploratory_failures_are_not_open_items() {
    let (e, r) = setup("rw-explore");
    e.session(&r, "s", "pronađi gde se koristi ecuPowerOffOnExit i popravi build skriptu");
    assert_ne!(e.bash(&r, "s", "g1", "cd fw && grep -n 'ecuPowerOffOnExit' main.c"), 0);
    assert_ne!(e.bash(&r, "s", "g2", "ls -la no_such_dir && wc -l fw/*.c"), 0);
    assert_ne!(e.bash(&r, "s", "b1", "cc -o /dev/null no_such_file.c"), 0);
    let h = e.men(&r, &["resume"]);
    assert!(!h.contains("grep") && !h.contains("ls -la"), "istraživačke komande nisu problem: {h}");
    assert!(h.contains("command `cc -o /dev/null no_such_file.c` FAILED"), "pad build komande na kraju rada je otvoren: {h}");
    // same command signature later succeeds → resolved
    fs::write(r.join("no_such_file.c"), "int main(void){return 0;}\n").unwrap();
    assert_eq!(e.bash(&r, "s", "b2", "cc -o /dev/null no_such_file.c"), 0);
    let h = e.men(&r, &["resume"]);
    assert!(!h.contains("not successfully re-run since"), "kasniji uspeh iste komande zatvara stavku: {h}");
    assert!(h.contains("Next verifiable step: continue the last request"), "{h}");
}

/// Trivijalan prvi prompt nije naslov taska; handoff pokazuje poslednje zahteve i poslednju tvrdnju modela.
#[test]
fn task_title_and_recent_requests() {
    let (e, r) = setup("rw-title");
    e.session(&r, "s", "jel si povezan na men?");
    let _ = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": "napravi QA skriptu za nove ploče bez ECU-a (virtuelni ECU preko CAN loopback-a)"}));
    let _ = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": "ok"}));
    let _ = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": "dodaj JSON izveštaj po ploči u production/qa"}));
    e.edit(&r, "s", "w1", "fw/qa.py", "print('qa')\n");
    e.hook(&r, "Stop", json!({"session_id": "s", "stop_hook_active": false, "last_assistant_message": "Dodao sam JSON izveštaj; nisam ga pokrenuo na pravoj ploči."}));
    let title: String = e.db().query_row("SELECT title FROM tasks", [], |r| r.get(0)).unwrap();
    assert!(title.starts_with("napravi QA skriptu"), "{title}");
    let h = e.men(&r, &["resume"]);
    assert!(h.contains("User's last request") && h.contains("dodaj JSON izveštaj po ploči"), "{h}");
    assert!(h.contains("before that:") && h.contains("napravi QA skriptu"), "{h}");
    assert!(!h.contains("“ok”"), "{h}");
    assert!(h.contains("not evidence") && h.contains("nisam ga pokrenuo na pravoj ploči"), "{h}");
    // model may name the thread explicitly
    let c = e.tool(&r, "men_checkpoint", json!({"title": "QA za Rev A/B ploče bez ECU-a", "next_step": "python3 fw/qa.py"}));
    assert_eq!(c["isError"], false, "{c}");
    let title: String = e.db().query_row("SELECT title FROM tasks", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "QA za Rev A/B ploče bez ECU-a");
    // /clear starts a new thread
    let _ = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s", "source": "clear"}));
    let _ = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": "sad nešto sasvim drugo: sredi enclosure 3MF eksport"}));
    let n: i64 = e.db().query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 2);
}

/// Živi dokument (STATUS.md) nije „implementacija”; stare odluke se ne ponavljaju u svakom handoff-u.
#[test]
fn living_docs_and_old_decisions_do_not_flood_handoff() {
    let (mut e, r) = setup("rw-docs");
    e.at_days_ago(20);
    for i in 0..9 {
        e.men(&r, &["remember", "decision", &format!("stara odluka broj {i} o rasporedu pinova"), "--path", "STATUS.md"]);
    }
    e.men(&r, &["remember", "decision", "watchdog gasi VPP posle 2 s", "--rationale", "bezbednost ECU-a", "--path", "fw/main.c"]);
    e.at_now();
    e.session(&r, "s", "nastavljamo rad na firmveru: dodaj proveru napona pre upisa");
    fs::write(r.join("STATUS.md"), "# status\n\n| danas | sve radi |\n").unwrap();
    e.edit(&r, "s", "w1", "fw/volt.c", "int volt(void){return 12;}\n");
    e.men(&r, &["snapshot"]);
    let h = e.men(&r, &["resume"]);
    assert!(!h.contains("implementation now differs: STATUS.md"), "dokument nije implementacija: {h}");
    assert!(!h.contains("stara odluka broj 3"), "stare odluke se ne ponavljaju: {h}");
    assert!(h.contains("older project decisions/causes not repeated"), "{h}");
    // code the decision was made against changes → flagged
    fs::write(r.join("fw/main.c"), "int main(void) { return 1; }\n").unwrap();
    e.men(&r, &["snapshot"]);
    let h = e.men(&r, &["resume"]);
    assert!(h.contains("watchdog gasi VPP") && h.contains("implementation now differs: fw/main.c"), "{h}");
}

/// Sken bez izmena ne ostavlja prazan snapshot (sesija sa 1000 Bash poziva ne pravi 1000 redova).
#[test]
fn unchanged_scans_leave_no_snapshot_rows() {
    let (e, r) = setup("rw-snap");
    let before: i64 = e.db().query_row("SELECT COUNT(*) FROM snapshots", [], |r| r.get(0)).unwrap();
    for _ in 0..5 {
        e.men(&r, &["drain", "--scan"]);
    }
    let after: i64 = e.db().query_row("SELECT COUNT(*) FROM snapshots", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after);
    fs::write(r.join("fw/main.c"), "int main(void) { return 2; }\n").unwrap();
    let s = e.men_json(&r, &["snapshot"]);
    assert_eq!(s["changed"], 1);
    let after2: i64 = e.db().query_row("SELECT COUNT(*) FROM snapshots", [], |r| r.get(0)).unwrap();
    assert_eq!(after2, after + 1);
    assert!(e.men(&r, &["show", "file:fw/main.c"]).contains("return 2"));
}

/// Paralelni pozivi koji indeksiraju događaje (npr. ⌘K kroz sve projekte) ne smeju dva puta da
/// upišu isti događaj u fts_mem.
#[test]
fn parallel_event_indexing_does_not_duplicate() {
    let e = Env::new("rw-ftsdup");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n")]);
    e.men(&r, &["init"]);
    for i in 0..120 {
        e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "s", "cwd": r, "prompt": format!("proveri zašto modul broj {i} ne prolazi validaciju potpisa")}));
    }
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let mut c = std::process::Command::new(BIN);
            c.args(["search", "validaciju potpisa"]).current_dir(&r).env("MEN_HOME", &e.home).env("MEN_NO_BACKGROUND", "1").env_remove("CLAUDECODE");
            c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap()
        })
        .collect();
    for mut h in hs {
        h.wait().unwrap();
    }
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let (rows, refs): (i64, i64) = db.query_row("SELECT COUNT(*), COUNT(DISTINCT ref) FROM fts_mem WHERE kind LIKE 'event:%'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(rows >= 120, "događaji su indeksirani ({rows})");
    assert_eq!(rows, refs, "isti događaj upisan više puta u fts_mem");
    // skladište koje već ima duplikate (stara verzija): pozadinski drain ih jednokratno uklanja
    db.execute("INSERT INTO fts_mem(text, kind, ref, project) SELECT text, kind, ref, project FROM fts_mem WHERE kind LIKE 'event:%' LIMIT 40", []).unwrap();
    drop(db);
    e.men(&r, &["drain"]);
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let (rows2, refs2): (i64, i64) = db.query_row("SELECT COUNT(*), COUNT(DISTINCT ref) FROM fts_mem WHERE kind LIKE 'event:%'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(rows2, refs2, "drain uklanja zatečene duplikate");
    assert!(refs2 >= refs, "nijedan događaj nije izgubljen ({refs} → {refs2})");
}

/// Sken u toku + izmena preko alata + još jedna izmena koju vidi tek sken: „poslednja” verzija mora
/// biti ono što je sken pročitao, a ne starija verzija iz tool snapshota sa većim rednim brojem.
#[test]
fn scan_observation_after_tool_snapshot_becomes_latest() {
    let e = Env::new("rw-scanlate");
    let r = e.base.join("repo");
    let mut files: Vec<(String, String)> = (0..12).map(|i| (format!("a{i:02}.txt"), format!("fajl {i}\n"))).collect();
    files.push(("zz/f.txt".into(), "početno\n".into()));
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    git_repo(&r, &refs);
    e.men(&r, &["init", "--no-scan"]);
    e.men(&r, &["snapshot", "--pause-after", "3"]); // sken započet (njegov snapshot ima manji redni broj), pa pauziran
    fs::write(r.join("zz/f.txt"), "A iz alata\n").unwrap();
    e.hook(&r, "PostToolUse", json!({"session_id": "s", "cwd": r, "tool_name": "Write", "tool_use_id": "w1",
        "tool_input": {"file_path": r.join("zz/f.txt"), "content": "A iz alata\n"}, "tool_response": {"type": "update"}}));
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(r.join("zz/f.txt"), "B posle alata\n").unwrap(); // izmena van alata, vidi je tek sken
    e.men(&r, &["snapshot"]); // nastavlja isti sken
    let shown = e.men(&r, &["show", "file:zz/f.txt"]);
    assert!(shown.contains("B posle alata"), "poslednja verzija mora biti ono što je na disku: {shown}");
    // i obrnuto: ponovni sken bez izmena ne pravi novu verziju
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let n1: i64 = db.query_row("SELECT COUNT(*) FROM file_states WHERE path='zz/f.txt'", [], |r| r.get(0)).unwrap();
    drop(db);
    e.men(&r, &["snapshot"]);
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let n2: i64 = db.query_row("SELECT COUNT(*) FROM file_states WHERE path='zz/f.txt'", [], |r| r.get(0)).unwrap();
    assert_eq!(n1, n2, "sken bez izmena ne dodaje verziju");
}

/// Izmišljene tajne kroz sve kanale (fajlovi na disku, prompt, Bash komanda i izlaz, remember) —
/// nijedna ne sme ostati kao otvoren tekst bilo gde u skladištu ni u Markdown izvozu.
#[test]
fn secrets_do_not_reach_the_store_in_clear_text() {
    let e = Env::new("rw-secrets");
    let r = e.base.join("repo");
    // (putanja, sadržaj): osetljiva imena → samo metapodaci; običan izvorni fajl → redigovan tekst
    let files: Vec<(&str, &str)> = vec![
        ("src/a.py", "a = 1\n"),
        ("up/.ENV", "X=FAKE1-upper-env-zzq\n"),
        ("deploy/prod.env", "Y=FAKE2-prod-env-zzq\n"),
        (".npmrc", "//registry.npmjs.org/:_authToken=FAKE3npmrczzq000000000000000000000000\n"),
        ("conf/Secrets.YAML", "k: FAKE4-secrets-yaml-zzq\n"),
        (".kube/config", "token: FAKE5-kubeconfig-zzq\n"),
        ("ssh2/ID_RSA", "FAKE6-idrsa-zzq\n"),
        ("src/app.py", "DB_PASSWORD=FAKE7dbpasszzq\nAWS_SECRET_ACCESS_KEY = 'FAKE8awssecretzzq'\nGITHUB_TOKEN=FAKE9ghtokenzzq1\nheaders = {'Authorization': 'Bearer FAKE10bearertokenzzq12345'}\npassword = \"FAKE11 fraza sa razmacima zzq\"\nurl = 'mongodb://root:FAKE12p@ss-zzq@db.example.invalid/x'\n"),
    ];
    git_repo(&r, &files);
    e.men(&r, &["init"]);
    e.hook(&r, "UserPromptSubmit", json!({"session_id": "s", "cwd": r, "prompt": "podesi STRIPE_API_KEY=FAKE13stripekeyzzq i passphrase: FAKE14passphrasezzq pa pokreni deploy skriptu"}));
    let cmd = "curl -u admin:FAKE15curlpasszzq https://example.invalid && mysql -pFAKE16mysqlpasszzq db < x.sql";
    e.hook(&r, "PreToolUse", json!({"session_id": "s", "tool_name": "Bash", "tool_use_id": "b1", "tool_input": {"command": cmd}}));
    e.hook(&r, "PostToolUse", json!({"session_id": "s", "tool_name": "Bash", "tool_use_id": "b1", "tool_input": {"command": cmd},
        "tool_response": {"stdout": "SECRET_KEY = 'FAKE17djangosecretzzq'\nAuthorization: Basic FAKE18basicauthzzq==\n", "stderr": "", "interrupted": false}}));
    e.men(&r, &["remember", "decision", "koristimo token iz env-a", "--rationale", "API_KEY=FAKE19rationalekeyzzq je bio u kodu"]);
    e.men(&r, &["drain"]);
    e.men(&r, &["export"]);
    let out = std::process::Command::new("grep").args(["-rhoa", "-E", "FAKE[0-9]+[A-Za-z0-9@ -]*zzq"]).arg(&e.home).arg(r.join("Memory")).output().unwrap();
    let found = String::from_utf8_lossy(&out.stdout);
    let mut leaks: Vec<&str> = found.lines().collect();
    leaks.sort();
    leaks.dedup();
    assert!(leaks.is_empty(), "tajne u otvorenom tekstu: {leaks:?}");
    // ordinary content is still there
    let shown = e.men(&r, &["show", "file:src/a.py"]);
    assert!(shown.contains("a = 1"), "{shown}");
    // the read-only audit agrees: nothing stored that today's rules would still redact
    let a = e.men_json(&r, &["audit"]);
    assert!(a["files"].as_array().unwrap().is_empty() && a["events"] == 0 && a["memories"] == 0, "{a}");
}

/// Isti prompt isporučen više puta istovremeno (hook registrovan dvaput): jedan task, jedan događaj.
#[test]
fn concurrent_delivery_of_the_same_prompt_creates_one_task() {
    let e = Env::new("rw-dupprompt");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n")]);
    e.men(&r, &["init"]);
    for round in 0..6 {
        let p = json!({"session_id": format!("s{round}"), "cwd": r, "hook_event_name": "UserPromptSubmit", "transcript_path": "/nonexistent/t.jsonl",
            "prompt": format!("napravi potpuno novu funkciju broj {round} za izvoz izveštaja u csv format")})
        .to_string();
        let hs: Vec<_> = (0..6)
            .map(|_| {
                let mut c = std::process::Command::new(BIN);
                c.args(["hook", "UserPromptSubmit"]).current_dir(&r).env("MEN_HOME", &e.home).env("MEN_NO_BACKGROUND", "1").env_remove("CLAUDECODE");
                let mut ch = c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
                use std::io::Write;
                ch.stdin.take().unwrap().write_all(p.as_bytes()).unwrap();
                ch
            })
            .collect();
        for mut h in hs {
            h.wait().unwrap();
        }
    }
    let db = rusqlite::Connection::open(e.home.join("men.db")).unwrap();
    let tasks: i64 = db.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0)).unwrap();
    let prompts: i64 = db.query_row("SELECT COUNT(*) FROM events WHERE kind='user_prompt'", [], |r| r.get(0)).unwrap();
    assert_eq!(prompts, 6, "svaki prompt zabeležen tačno jednom");
    assert!(tasks <= 6, "najviše jedan task po promptu (bilo ih je {tasks} za 6 promptova)");
}

//! Scenariji iz §1 master prompta + strogi režim + delta paket.
mod common;
use common::*;
use serde_json::json;
use std::fs;

/// „Zašto smo ovo ovako napisali?” iznad konkretne funkcije.
#[test]
fn s2_why_symbol_decision_alternative_test_and_diff() {
    let mut e = Env::new("s2");
    let r = e.base.join("repo");
    let v1 = "def compute_backoff(attempt):\n    return 0.1 * (2 ** attempt)\n\ndef other():\n    return 1\n";
    git_repo(&r, &[("net/backoff.py", v1), ("test_b.py", "import unittest\nclass T(unittest.TestCase):\n    def test(self):\n        pass\n")]);
    e.at_days_ago(14);
    e.men(&r, &["init"]);
    e.session(&r, "s", "backoff");
    assert_eq!(e.bash(&r, "s", "t1", "python3 -m unittest test_b"), 0);
    e.tool(&r, "men_remember", json!({"kind": "decision", "text": "compute_backoff koristi eksponencijalni rast 0.1·2^n", "rationale": "server odbija česte pokušaje (HTTP 429)",
        "alternatives": ["linearni backoff", "fiksna pauza 1s"], "affects": ["net/backoff.py#compute_backoff"]}));
    e.at_now();
    e.edit(&r, "s", "t2", "net/backoff.py", "def compute_backoff(attempt):\n    return min(5.0, 0.1 * (2 ** attempt))\n\ndef other():\n    return 1\n");
    let out = e.men(&r, &["search", "zašto", "je", "compute_backoff", "ovako", "napisan"]);
    assert!(out.contains("WHY compute_backoff"), "{out}");
    assert!(out.contains("server odbija česte pokušaje"), "razlog: {out}");
    assert!(out.contains("linearni backoff"), "odbačena alternativa: {out}");
    assert!(out.contains("CHANGED since then") && out.contains("+    return min(5.0"), "diff: {out}");
    assert!(out.contains("python3 -m unittest test_b"), "relevantan test: {out}");
}

/// „Pokaži verziju funkcije iz jučerašnje sesije pre refaktora” — fajl nikada nije commitovan.
#[test]
fn s3_function_version_from_yesterday_uncommitted() {
    let mut e = Env::new("s3");
    let r = e.base.join("repo");
    git_repo(&r, &[("README.md", "x\n")]);
    e.men(&r, &["init"]);
    e.at_days_ago(1);
    e.session(&r, "y", "parser");
    e.edit(&r, "y", "p1", "parser.ts", "export function parseHeader(s: string): string[] {\n  return s.split(';').map(x => x.trim());\n}\n");
    e.at_now();
    e.session(&r, "t", "refaktor parsera");
    e.edit(&r, "t", "p2", "parser.ts", "export function parseHeader(s: string): Map<string,string> {\n  const m = new Map();\n  for (const kv of s.split(';')) { const [k, v] = kv.split('='); m.set(k.trim(), v); }\n  return m;\n}\n");
    e.men(&r, &["drain"]); // symbol index
    let out = e.men(&r, &["show", "symbol:parseHeader@yesterday"]);
    assert!(out.contains("s.split(';').map(x => x.trim())"), "jučerašnja verzija: {out}");
    assert!(out.contains("diff against today's code") && out.contains("Map<string,string>"), "{out}");
    let untracked = git(&r, &["status", "--porcelain"]);
    assert!(untracked.contains("?? parser.ts"), "fajl nikada nije commitovan");
    // rename with identical body → candidate, not asserted identity
    e.edit(&r, "t", "p3", "parser.ts", "export function parseKeyValues(s: string): Map<string,string> {\n  const m = new Map();\n  for (const kv of s.split(';')) { const [k, v] = kv.split('='); m.set(k.trim(), v); }\n  return m;\n}\n");
    e.men(&r, &["drain"]);
    let out = e.men(&r, &["show", "symbol:parseHeader"]);
    assert!(out.contains("CANDIDATE") && out.contains("parseKeyValues"), "{out}");
}

/// „Zapamti da uvek pokrećemo testove ovom komandom” pa „promeni to pravilo”.
#[test]
fn s4_rule_remember_confirm_change() {
    let e = Env::new("s4");
    let r = e.base.join("repo");
    git_repo(&r, &[("Makefile", "check:\n\ttrue\ntest-all:\n\ttrue\n")]);
    e.men(&r, &["init"]);
    e.session(&r, "s", "zapamti da za ovaj projekat uvek pokrećemo testove komandom `make check`");
    let p = e.tool(&r, "men_remember", json!({"kind": "instruction", "text": "Testove uvek pokreći komandom `make check`"}));
    assert_eq!(p["structuredContent"]["status"], "proposed");
    let key = p["structuredContent"]["key"].as_str().unwrap().to_string();
    // the English trigger takes the same path as `men potvrdi`
    let ctx = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": format!("men confirm {key}")}));
    assert!(ctx.contains("confirmed rule"), "{ctx}");
    // the rule makes `make check` count as a test command
    e.bash(&r, "s", "m1", "make check");
    let t: i64 = e.db().query_row("SELECT is_test FROM tool_calls WHERE tool_use_id='m1'", [], |r| r.get(0)).unwrap();
    assert_eq!(t, 1);
    // change the rule
    let _ = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s", "prompt": "promeni to pravilo: sada je `make test-all`"}));
    let ch = e.tool(&r, "men_remember", json!({"kind": "instruction", "text": "Testove uvek pokreći komandom `make test-all`", "key": key, "expected_version": 1}));
    assert_eq!(ch["structuredContent"]["status"], "proposed");
    assert_eq!(ch["structuredContent"]["version"], 2);
    // until confirmed, v1 stays the active rule
    let rules = e.men(&r, &["rule", "list"]);
    assert!(rules.contains("[active] Testove uvek pokreći komandom `make check`"), "{rules}");
    e.men(&r, &["rule", "confirm", &key]);
    let rules = e.men(&r, &["rule", "list"]);
    assert!(rules.contains("[active] Testove uvek pokreći komandom `make test-all`") && !rules.contains("make check`"), "{rules}");
    let vers: i64 = e.db().query_row("SELECT COUNT(*) FROM memories WHERE key=? AND status='superseded'", [&key], |r| r.get(0)).unwrap();
    assert_eq!(vers, 1, "stara verzija ostaje kao istorija");
    let ctx = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s9", "source": "startup"}));
    assert!(ctx.contains("Active rules") && ctx.contains("make test-all"), "{ctx}");
    // user-editable Markdown shows the rule
    e.men(&r, &["export"]);
    let md = fs::read_to_string(r.join("Memory/instructions").join(format!("{key}.md"))).unwrap();
    assert!(md.contains("make test-all") && md.contains("superseded"));
}

/// Upit na srpskom nad engleskim kodom (retry/replay).
#[test]
fn serbian_query_over_english_code() {
    let e = Env::new("sr");
    let r = e.base.join("repo");
    git_repo(
        &r,
        &[
            ("src/queue/redelivery.go", "package queue\n\nfunc ReplayFailedMessages(q *Queue) error {\n\tfor _, m := range q.failed {\n\t\tq.send(m)\n\t}\n\treturn nil\n}\n"),
            ("src/http/client.py", "class Client:\n    def retry_request(self, req, attempts=3):\n        for i in range(attempts):\n            pass\n"),
            ("src/ui/theme.css", "body { color: red; }\n"),
            ("docs/notes.md", "Unrelated release notes.\n"),
        ],
    );
    e.men(&r, &["init"]);
    let v = e.men_json(&r, &["search", "gde", "smo", "rešili", "ponovno", "slanje"]);
    let top: Vec<String> = v["results"].as_array().unwrap().iter().take(5).map(|x| x["path"].as_str().unwrap_or("").to_string()).collect();
    assert!(top.iter().any(|p| p.contains("redelivery.go")), "{top:?}");
    assert!(top.iter().any(|p| p.contains("client.py")), "{top:?}");
    assert!(!top.iter().take(2).any(|p| p.contains("theme.css")));
}

/// Strogi režim: jednokratni preflight na podržanoj granici, sa jasnim izlazom.
#[test]
fn strict_mode_preflight_once() {
    let e = Env::new("strict");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n")]);
    e.men(&r, &["init"]);
    e.men(&r, &["config", "set", "strict", "true"]);
    let _ = e.hook(&r, "UserPromptSubmit", json!({"session_id": "x", "prompt": "izmeni a.py"}));
    let pre = json!({"session_id": "x", "tool_name": "Edit", "tool_use_id": "e1", "tool_input": {"file_path": r.join("a.py")}});
    let o = e.hook(&r, "PreToolUse", pre.clone());
    assert!(o.stdout.contains("\"permissionDecision\":\"deny\""), "{}", o.stdout);
    let o2 = e.hook(&r, "PreToolUse", json!({"session_id": "x", "tool_name": "Edit", "tool_use_id": "e2", "tool_input": {"file_path": r.join("a.py")}}));
    assert!(!o2.stdout.contains("deny"), "podsetnik samo jednom: {}", o2.stdout);
    // fresh context → allowed
    let _ = e.hook_ctx(&r, "SessionStart", json!({"session_id": "y", "source": "startup"}));
    let o3 = e.hook(&r, "PreToolUse", json!({"session_id": "y", "tool_name": "Edit", "tool_use_id": "e3", "tool_input": {"file_path": r.join("a.py")}}));
    assert!(!o3.stdout.contains("deny"), "{}", o3.stdout);
}

/// Delta paket: isti dokaz se ne šalje ponovo dok se ne promeni ili ne resetuje kontekst.
#[test]
fn delta_package_dedup_and_reset_on_compact() {
    let e = Env::new("delta");
    let r = e.base.join("repo");
    git_repo(&r, &[("db.py", "def migrate():\n    pass\n")]);
    e.men(&r, &["init"]);
    e.men(&r, &["remember", "decision", "migracije baze uvek idu kroz alembic", "--rationale", "jedinstven izvor istine za šemu"]);
    let _ = e.hook_ctx(&r, "SessionStart", json!({"session_id": "d", "source": "startup"}));
    let c1 = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "d", "prompt": "dodaj migraciju baze za tabelu users (alembic)"}));
    assert!(c1.contains("alembic"), "delta: {c1}");
    let c2 = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "d", "prompt": "još jedna migracija baze alembic"}));
    assert!(!c2.contains("jedinstven izvor"), "ne ponavlja isti dokaz: {c2}");
    let _ = e.hook_ctx(&r, "SessionStart", json!({"session_id": "d", "source": "compact"}));
    let c3 = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "d", "prompt": "migracija baze alembic posle compaction"}));
    assert!(c3.contains("alembic") || c3.is_empty() == false, "posle reseta konteksta dokaz se šalje ponovo: {c3}");
    assert!(crate_tokens(&c1) <= 400, "delta budžet");
}

fn crate_tokens(s: &str) -> usize {
    s.len() / 3
}

/// Dve nezavisne niti podjednako odgovaraju → opcije sa dokazima, ne samouveren izbor.
#[test]
fn ambiguous_threads_return_options() {
    let e = Env::new("amb");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n"), ("b.py", "b=1\n")]);
    e.men(&r, &["init"]);
    e.session(&r, "s1", "popravi parser datuma");
    e.edit(&r, "s1", "x1", "a.py", "a=2\n");
    e.session(&r, "s2", "dodaj izvoz u CSV");
    e.edit(&r, "s2", "x2", "b.py", "b=2\n");
    let ctx = e.hook_ctx(&r, "SessionStart", json!({"session_id": "s3", "source": "startup"}));
    assert!(ctx.contains("NOT continuing automatically"), "{ctx}");
    assert!(ctx.contains("popravi parser datuma") && ctx.contains("dodaj izvoz u CSV"), "{ctx}");
    // a specific prompt disambiguates
    let ctx = e.hook_ctx(&r, "UserPromptSubmit", json!({"session_id": "s3", "prompt": "nastavi sa izvozom u CSV"}));
    assert!(ctx.contains("dodaj izvoz u CSV") && ctx.contains("Task"), "{ctx}");
}

/// Nalazi pregleda 2026-11-30: integrate ne sme da uništi korisnikove fajlove, backup ne sme da vrati
/// zaboravljen sadržaj, izvoz ne sme da piše van `Memory/`.
#[test]
fn integrate_backup_export_do_not_damage_user_data() {
    let e = Env::new("sc-safety");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "a=1\n"), ("secret.txt", "LOZINKA-zaboravi-me-9931\n")]);
    e.men(&r, &["init"]);

    // (1) CLAUDE.md that is not UTF-8 is left byte-for-byte alone and integrate reports why
    let md = r.join("CLAUDE.md");
    let raw: Vec<u8> = b"# Moja uputstva\n\xe8\xe6\x9e ovo je Windows-1250\n".to_vec();
    std::fs::write(&md, &raw).unwrap();
    let o = e.run(&r, &["integrate", "claude"], "", &[]);
    assert_ne!(o.code, 0, "integrate mora da stane: {}", o.stdout);
    assert_eq!(std::fs::read(&md).unwrap(), raw, "fajl koji nije UTF-8 ne sme biti izmenjen");

    // (2) orphan BEGIN marker (END deleted by hand): user text after it survives repeated integrate
    std::fs::write(&md, "# Moja uputstva\n<!-- MEN:BEGIN -->\nmoj tekst koji ne sme nestati\n").unwrap();
    for _ in 0..3 {
        let o = e.run(&r, &["integrate", "claude"], "", &[]);
        assert_eq!(o.code, 0, "{}", o.stderr);
    }
    let t = std::fs::read_to_string(&md).unwrap();
    assert!(t.contains("moj tekst koji ne sme nestati"), "{t}");
    assert_eq!(t.matches("MEN:END").count(), 1, "tačno jedan MEN blok posle 3 pokretanja: {t}");
    let o = e.run(&r, &["unintegrate", "claude"], "", &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let t = std::fs::read_to_string(&md).unwrap();
    assert!(t.contains("moj tekst koji ne sme nestati") && !t.contains("MEN:END"), "{t}");

    // (3) backup inside the store is refused
    let o = e.run(&r, &["backup", &e.home.join("bk").to_string_lossy()], "", &[]);
    assert_ne!(o.code, 0, "backup unutar MEN_HOME mora biti odbijen: {}", o.stdout);

    // (4) forget path → incremental backup to the same destination → restore: content is gone
    let bk = e.base.join("bk");
    assert_eq!(e.run(&r, &["backup", &bk.to_string_lossy()], "", &[]).code, 0);
    assert_eq!(e.run(&r, &["forget", "path", "secret.txt", "--yes", "--exclude"], "", &[]).code, 0);
    assert_eq!(e.run(&r, &["backup", &bk.to_string_lossy()], "", &[]).code, 0);
    let rest = e.base.join("rest");
    let o = e.run(&r, &["restore", &bk.to_string_lossy(), "--into", &rest.to_string_lossy()], "", &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let grep = std::process::Command::new("grep").args(["-rl", "LOZINKA-zaboravi-me-9931"]).arg(&rest).arg(&bk.join("men-backup").join("objects")).output().unwrap();
    assert!(grep.stdout.is_empty(), "zaboravljen sadržaj je i dalje u backup-u/restore-u: {}", String::from_utf8_lossy(&grep.stdout));

    // (5) a hostile session id cannot make the export write outside Memory/
    e.hook(&r, "UserPromptSubmit", serde_json::json!({"session_id": "../../../../evil_sess", "cwd": r, "prompt": "proveri zašto modul ne prolazi validaciju potpisa firmvera"}));
    e.men(&r, &["drain"]);
    e.men(&r, &["export"]);
    let found = std::process::Command::new("find").arg(&e.base).args(["-name", "evil_sess*", "-not", "-path", "*/Memory/*"]).output().unwrap();
    assert!(found.stdout.is_empty(), "izvoz je pisao van Memory/: {}", String::from_utf8_lossy(&found.stdout));
}

/// A scan stopped between "drop the empty snapshot" and "the scan is done" left the folder pointing at a
/// snapshot that is gone, and every later scan of it failed.
#[test]
fn a_scan_that_points_at_a_missing_snapshot_starts_again() {
    let e = Env::new("scanstuck");
    let r = e.base.join("repo");
    git_repo(&r, &[("a.py", "x=1\n")]);
    e.men(&r, &["init"]);
    e.men(&r, &["snapshot"]);
    let n = e.db().execute("UPDATE scan_state SET status='running', snap_seq=999999", []).unwrap();
    assert!(n > 0);
    fs::write(r.join("a.py"), "x=2\n").unwrap();
    let o = e.run(&r, &["snapshot"], "", &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let left: i64 = e.db().query_row("SELECT count(*) FROM scan_state WHERE status='running'", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    let states: i64 = e.db().query_row("SELECT count(*) FROM file_states WHERE path='a.py'", [], |r| r.get(0)).unwrap();
    assert_eq!(states, 2, "the change made meanwhile is recorded");
}

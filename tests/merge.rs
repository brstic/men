//! A trial store that briefly served as the default: `men init --home` no longer takes over the
//! default store, and `men import-store` brings everything recorded in the trial store back.
mod common;
use common::*;
use serde_json::json;
use std::fs;

const SECRET: &str = "Trial-Db-Pass-7731!";

#[test]
fn init_home_keeps_the_default_and_import_store_brings_a_trial_store_back() {
    let e = Env::new("merge");
    let cfg = e.base.join("config");
    let pointer = cfg.join("men").join("home");
    fs::create_dir_all(pointer.parent().unwrap()).unwrap();
    fs::write(&pointer, format!("{}\n", e.home.display())).unwrap();

    // the main store knows the project "shop"
    let shop = e.base.join("shop");
    git_repo(&shop, &[("app.py", "print(1)\n")]);
    e.men(&shop, &["init", "--name", "shop", "--no-integrate"]);
    e.session(&shop, "m1", "dodaj login stranicu");

    // a trial store made with --home must not take over the default of every session
    let trial = e.base.join("trial-store");
    let o = e.run(&shop, &["init", "--home", trial.to_str().unwrap(), "--no-integrate"], "", &[("XDG_CONFIG_HOME", cfg.to_str().unwrap())]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(o.stderr.contains("for this command only"), "{}", o.stderr);
    assert_eq!(fs::read_to_string(&pointer).unwrap().trim(), e.home.to_str().unwrap(), "the default store stays");
    // …nor from Claude's shell with --make-default
    let o = e.run(&shop, &["init", "--home", trial.to_str().unwrap(), "--make-default", "--no-integrate"], "", &[("XDG_CONFIG_HOME", cfg.to_str().unwrap()), ("CLAUDECODE", "1")]);
    assert_eq!(fs::read_to_string(&pointer).unwrap().trim(), e.home.to_str().unwrap(), "{}", o.stderr);

    // work recorded in the trial store: the same project and a new one, a memory, a secret
    let t = Env { base: e.base.clone(), home: trial.clone(), now_ms: None, extra: vec![] };
    let stit = e.base.join("stit");
    git_repo(&stit, &[("main.rs", "fn main() {}\n")]);
    t.men(&stit, &["init", "--name", "stit", "--no-integrate"]);
    t.session(&shop, "t1", "napravi checkout korak u shop-u");
    t.session(&stit, "t2", &format!("baza za stit: password = {SECRET}"));
    t.men(&shop, &["remember", "decision", "Plaćanje ide preko Stripe Checkout-a, ne preko Elements"]);
    assert_eq!(t.bash(&stit, "t2", "b1", "echo build ok"), 0);
    let tv = t.men_json(&stit, &["vault", "find", "stit"]);
    let old_ref = tv["entries"][0]["id"].as_str().expect("trial vault entry").to_string();

    // bring it back
    let v = e.men_json(&shop, &["import-store", trial.to_str().unwrap()]);
    assert_eq!(v["projects_matched"], 1, "{v}");
    assert_eq!(v["projects_added"], json!(["stit"]), "{v}");
    assert_eq!(v["vault_added"], 1, "{v}");
    let db = e.db();
    let shops: i64 = db.query_row("SELECT COUNT(*) FROM projects WHERE name='shop'", [], |r| r.get(0)).unwrap();
    assert_eq!(shops, 1, "the same project is not duplicated");
    let wts: i64 = db.query_row("SELECT COUNT(*) FROM worktrees WHERE root=?", [shop.to_str().unwrap()], |r| r.get(0)).unwrap();
    assert_eq!(wts, 1);
    let prompt_pid: String = db.query_row("SELECT project_id FROM events WHERE kind='user_prompt' AND summary LIKE '%checkout korak%'", [], |r| r.get(0)).unwrap();
    let shop_pid: String = db.query_row("SELECT id FROM projects WHERE name='shop'", [], |r| r.get(0)).unwrap();
    assert_eq!(prompt_pid, shop_pid, "trial events land in our project");
    // searchable and resumable here
    let s = e.men_json(&shop, &["search", "Stripe Checkout"]);
    assert!(s.to_string().contains("Elements"), "{s}");
    // the secret: in our vault, the text refers to our entry, the value readable by the user
    let f = e.men_json(&stit, &["vault", "find", "stit"]);
    let new_ref = f["entries"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(e.men(&stit, &["vault", "get", &new_ref]).trim(), SECRET);
    let ev: String = db.query_row("SELECT summary FROM events WHERE kind='user_prompt' AND summary LIKE '%baza za stit%'", [], |r| r.get(0)).unwrap();
    assert!(ev.contains(&new_ref) && (new_ref == old_ref || !ev.contains(&old_ref)) && !ev.contains(SECRET), "{ev}");

    // idempotent
    let before: i64 = db.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
    let v2 = e.men_json(&shop, &["import-store", trial.to_str().unwrap()]);
    let after: i64 = db.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after, "{v2}");
    assert_eq!(v2["vault_added"], 0);
}

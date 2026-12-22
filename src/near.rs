//! A copy of what the judge needs, on the user's own disk. When the disk that holds the store stops
//! answering (an external one does, for seconds at a time), a prompt still gets the decisions that matter
//! instead of silence. Written only by background processes; read only by the hooks' watchdog, which never
//! touches the store's disk.
use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ident::Ident;
use crate::store::Store;
use crate::util::{now_ms, sha256_hex};

/// `~/.config/men/near/<store>/`
fn dir(home: &Path) -> Option<PathBuf> {
    if std::env::var("MEN_NEAR").is_ok_and(|v| v == "0") {
        return None;
    }
    let user = std::env::var_os("HOME")?;
    Some(Path::new(&user).join(".config/men/near").join(&sha256_hex(home.to_string_lossy().as_bytes())[..16]))
}

pub fn exists(home: &Path) -> bool {
    dir(home).is_some_and(|d| d.exists())
}

fn tag(p: &Path) -> String {
    sha256_hex(p.to_string_lossy().as_bytes())[..16].to_string()
}

fn put(p: &Path, b: &[u8]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    crate::judge::write(p, b)
}

/// Bring the copy of one project up to date; cheap when nothing changed.
pub fn mirror(st: &Store, id: &Ident) -> Result<bool> {
    let Some(d) = dir(&st.home) else { return Ok(false) };
    let main = d.join(format!("p-{}.json", tag(&id.loc.root)));
    let on = crate::judge::enabled(st);
    let sig: String = st.conn.query_row(
        "SELECT COUNT(*)||':'||COALESCE(MAX(rid),0)||':'||COALESCE(MAX(superseded_ms),0)||':'||COALESCE(SUM(status='active' AND tombstoned=0),0) FROM memories WHERE project_id=? OR project_id IS NULL",
        [&id.project_id],
        |r| r.get(0),
    )?;
    let sig = format!("{sig}:{on}:{}:{}:{}", crate::judge::model(st), crate::judge::daily_limit(st), crate::trial::percent(st));
    // the first line alone says whether anything is to be done
    if std::fs::read_to_string(d.join(format!("p-{}.sig", tag(&id.loc.root)))).is_ok_and(|s| s == sig) && main.exists() {
        return Ok(false);
    }
    let (files, recs, news) = crate::judge::list(st, &id.project_id, false)?;
    let mut names = vec![];
    for (k, f) in files.iter().enumerate() {
        let n = format!("{}.{k}.txt", id.project_id);
        put(&d.join(&n), &std::fs::read(f)?)?;
        names.push(n);
    }
    let mut q = st.conn.prepare("SELECT key, kind, title, body, COALESCE(rationale,''), alternatives, created_ms FROM memories WHERE id=? AND tombstoned=0")?;
    let text: Vec<String> = recs.iter().map(|r| q.query_row(params![r.id], |r| crate::judge::brief(r, "")).unwrap_or_default()).collect();
    let v = json!({"files": names, "news": news, "text": text, "on": on, "model": crate::judge::model(st), "limit": crate::judge::daily_limit(st), "held": crate::trial::percent(st)});
    put(&main, v.to_string().as_bytes())?;
    put(&d.join(format!("p-{}.sig", tag(&id.loc.root))), sig.as_bytes())?;
    // what sessions said is only needed while they last
    for f in std::fs::read_dir(&d)?.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("s-")) {
        if f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 2 * 86_400) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    Ok(true)
}

/// Forgotten content must not stay in a copy: the next background run writes a new one.
pub fn drop_all(home: &Path) {
    let _ = std::fs::remove_dir_all(home.join("judge"));
    if let Some(d) = dir(home) {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// The last messages of a session, newest first (kept by the judge's process).
pub fn said(home: &Path, sid: &str, last: &[String]) {
    if let Some(d) = dir(home).filter(|_| !sid.is_empty()) {
        let last: Vec<String> = last.iter().take(3).map(|s| crate::util::trunc(s, 600)).collect();
        let _ = put(&d.join(format!("s-{}.json", tag(Path::new(sid)))), crate::policy::redact(&json!(last).to_string(), "near").0.as_bytes());
    }
}

struct Copy {
    dir: PathBuf,
    v: Value,
    before: Vec<String>,
}

fn open(home: &Path, cwd: &Path, sid: &str) -> Option<Copy> {
    let dir = dir(home)?;
    let v = cwd.ancestors().find_map(|a| std::fs::read(dir.join(format!("p-{}.json", tag(a)))).ok())?;
    let v: Value = serde_json::from_slice(&v).ok().filter(|v: &Value| v["on"] == true)?;
    let before = std::fs::read(dir.join(format!("s-{}.json", tag(Path::new(sid))))).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    Some(Copy { dir, v, before })
}

impl Copy {
    /// Numbers and reasons, asked without the store; `until`: the moment (ms) the hook must answer by.
    fn ask(&self, about: &str, question: &str, until: i64) -> Result<Value> {
        let left = until - now_ms();
        anyhow::ensure!(left > 1500, "no time left");
        let day = crate::util::local_minute(now_ms())[..10].to_string();
        let f = self.dir.join("calls");
        let n: i64 = std::fs::read_to_string(&f).ok().and_then(|s| s.strip_prefix(&format!("{day} ")).and_then(|n| n.parse().ok())).unwrap_or(0);
        anyhow::ensure!(n < self.v["limit"].as_i64().unwrap_or(0), "the daily limit is reached");
        put(&f, format!("{day} {}", n + 1).as_bytes())?;
        let files: Vec<PathBuf> = self.v["files"].as_array().context("files")?.iter().filter_map(|x| x.as_str()).map(|x| self.dir.join(x)).collect();
        let ask = crate::judge::question(&self.before, about, self.v["news"].as_str().unwrap_or(""));
        crate::judge::ask_parts(self.v["model"].as_str().unwrap_or("sonnet"), &files, &ask, question, Duration::from_millis(left as u64))
    }
    fn text(&self, n: &Value) -> Option<&str> {
        self.v["text"].get(n.as_u64()?.checked_sub(1)? as usize)?.as_str().filter(|t| !t.is_empty())
    }
}

/// The records a prompt needs, when the store does not answer.
pub fn prompt(home: &Path, cwd: &Path, sid: &str, prompt: &str, until: i64) -> Option<String> {
    let c = open(home, cwd, sid)?;
    let r = c.ask(&crate::judge::about_prompt(prompt), crate::judge::ASK_PROMPT, until).ok()?;
    if crate::trial::held_back(c.v["held"].as_i64().unwrap_or(0), &format!("{sid}:{}", sha256_hex(prompt.as_bytes()))) {
        return None;
    }
    let l: Vec<&str> = r["needed"].as_array()?.iter().filter_map(|n| c.text(n)).take(crate::judge::MAX_PICKS).collect();
    let mut before = vec![prompt.to_string()];
    before.extend(c.before.iter().cloned());
    said(home, sid, &before);
    (!l.is_empty()).then(|| crate::judge::heading("for this request", &l.join("\n")))
}

/// An objection to a command whose effect leaves this computer; the same command is stopped once.
pub fn action(home: &Path, cwd: &Path, sid: &str, cmd: &str, until: i64) -> Option<String> {
    if !crate::judge::outward(cmd) {
        return None;
    }
    let c = open(home, cwd, sid)?;
    let mark = c.dir.join(format!("s-act-{}", &sha256_hex(format!("{sid}\n{cmd}").as_bytes())[..24]));
    if mark.exists() {
        return None;
    }
    let r = c.ask(&crate::judge::about_action(cmd, ""), crate::judge::ASK_ACTION, until).ok()?;
    let l: Vec<String> = r["against"].as_array()?.iter().filter_map(|x| Some(format!("{}\n   here: {}", c.text(&x["n"])?, crate::util::one_line(x["why"].as_str()?, 300)))).take(3).collect();
    if l.is_empty() || put(&mark, b"").is_err() {
        return None;
    }
    Some(crate::judge::heading_against("this command seems to go against what was decided here", &l.join("\n")))
}

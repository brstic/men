//! A copy of what the judge needs, on the user's own disk. When the disk that holds the store stops
//! answering (an external one does, for seconds at a time), a prompt still gets the decisions that matter
//! instead of silence. The question goes out from here at once, before the store is opened; the store only
//! records what was shown. Written by background processes and when a record is added.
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

/// Where the lists and the jobs of the judge are kept: near when possible.
pub fn base(home: &Path) -> PathBuf {
    dir(home).unwrap_or_else(|| home.join("judge"))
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
    // folders point to their project; the copy itself is one per project
    let root = d.join(format!("r-{}", tag(&id.loc.root)));
    if std::fs::read_to_string(&root).map_or(true, |p| p != id.project_id) {
        put(&root, id.project_id.as_bytes())?;
    }
    let main = d.join(format!("{}.near.json", id.project_id));
    let mark = d.join(format!("{}.near.sig", id.project_id));
    let on = crate::judge::enabled(st);
    let sig: String = st.conn.query_row(
        "SELECT COUNT(*)||':'||COALESCE(MAX(rid),0)||':'||COALESCE(MAX(superseded_ms),0)||':'||COALESCE(SUM(status='active' AND tombstoned=0 AND (expires_ms IS NULL OR expires_ms>?2)),0)
           ||':'||COALESCE(SUM(penalty>0),0) FROM memories WHERE project_id=?1 OR project_id IS NULL",
        params![id.project_id, now_ms()],
        |r| r.get(0),
    )?;
    let sig = format!("{sig}:{on}:{}:{}:{}", crate::judge::model(st), crate::judge::daily_limit(st), crate::trial::percent(st));
    if std::fs::read_to_string(&mark).is_ok_and(|s| s == sig) && main.exists() {
        return Ok(false);
    }
    let (files, recs, news) = crate::judge::list(st, &id.project_id, false)?;
    let names: Vec<String> = files.iter().filter_map(|f| Some(f.file_name()?.to_string_lossy().into_owned())).collect();
    let mut q = st.conn.prepare(&format!("SELECT {}, penalty>0 AND project_id IS NOT NULL FROM memories WHERE id=? AND tombstoned=0", crate::judge::BRIEF))?;
    let (text, vain): (Vec<String>, Vec<bool>) = recs.iter().map(|r| q.query_row(params![r.id], |r| Ok((crate::judge::brief(r, "")?, r.get::<_, bool>(8)?))).unwrap_or_default()).unzip();
    let v = json!({"files": names, "news": news, "text": text, "vain": vain, "until": recs.iter().map(|r| r.until).collect::<Vec<_>>(), "ids": recs.iter().map(|r| &r.id).collect::<Vec<_>>(), "on": on, "model": crate::judge::model(st), "limit": crate::judge::daily_limit(st), "held": crate::trial::percent(st)});
    put(&main, v.to_string().as_bytes())?;
    put(&mark, sig.as_bytes())?;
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

/// What a session has said and been shown, newest first.
fn session(d: &Path, sid: &str) -> (PathBuf, Value) {
    let p = d.join(format!("s-{}.json", tag(Path::new(sid))));
    let v = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({"before": [], "shown": {}}));
    (p, v)
}

/// One more message of the conversation (the user's or the agent's).
pub fn heard(home: &Path, sid: &str, text: &str) {
    let Some(d) = dir(home).filter(|d| d.exists() && !sid.is_empty() && !text.trim().is_empty()) else { return };
    let (p, mut v) = session(&d, sid);
    let mut b = vec![json!(crate::util::trunc(&crate::policy::redact(text, "near").0, 2000))];
    b.extend(v["before"].as_array().cloned().unwrap_or_default());
    b.truncate(3);
    v["before"] = json!(b);
    let _ = put(&p, v.to_string().as_bytes());
}

/// A context that starts anew (compaction, /clear) has seen nothing yet.
pub fn anew(home: &Path, sid: &str) {
    if let Some((p, mut v)) = dir(home).map(|d| session(&d, sid)).filter(|x| x.0.exists()) {
        v["shown"] = json!({});
        let _ = put(&p, v.to_string().as_bytes());
    }
}

fn objected(d: &Path, sid: &str, cmd: &str) -> PathBuf {
    d.join(format!("s-act-{}", &sha256_hex(format!("{sid}\n{}", crate::util::one_line(cmd, 4000)).as_bytes())[..24]))
}

/// This command was already objected to in this session: the agent decided to go on.
pub fn was_objected(home: &Path, sid: &str, cmd: &str) -> bool {
    dir(home).is_some_and(|d| objected(&d, sid, cmd).exists())
}

pub struct Copy {
    dir: PathBuf,
    sid: String,
    v: Value,
}

pub fn open(home: &Path, cwd: &Path, sid: &str) -> Option<Copy> {
    let quiet = std::env::var("MEN_NO_BACKGROUND").is_ok() && std::env::var("MEN_JUDGE").is_err();
    let dir = dir(home).filter(|d| !quiet && !sid.is_empty() && d.exists())?;
    let project = cwd.ancestors().find_map(|a| std::fs::read_to_string(dir.join(format!("r-{}", tag(a)))).ok())?;
    let v = std::fs::read(dir.join(format!("{project}.near.json"))).ok()?;
    let v: Value = serde_json::from_slice(&v).ok().filter(|v: &Value| v["on"] == true)?;
    Some(Copy { dir, sid: sid.into(), v })
}

/// The question goes out before the store is even opened. True: a job was started.
pub fn early(home: &Path, event: &str, inp: &Value) -> bool {
    let s = |k: &str| inp[k].as_str().unwrap_or("").to_string();
    let (sid, cwd) = (s("session_id"), PathBuf::from(s("cwd")));
    let (name, v) = match event {
        "UserPromptSubmit" => {
            let p = s("prompt");
            if p.trim().is_empty() || crate::util::is_synthetic_prompt(&p) || p.trim_start().to_lowercase().starts_with("men ") {
                return false;
            }
            (format!("pr-{}", now_ms()), json!({"kind": "prompt", "prompt": crate::policy::redact(&p, "prompt").0}))
        }
        "PreToolUse" => {
            let c = inp["tool_input"]["command"].as_str().unwrap_or("");
            if inp["tool_name"] != "Bash" || !crate::judge::outward(c) || was_objected(home, &sid, c) || std::env::var("MEN_JUDGE_WAIT_MS").is_ok_and(|v| v == "0") {
                return false;
            }
            (format!("act-{}", s("tool_use_id")), json!({"kind": "action", "prompt": crate::policy::redact(c, "command").0, "mark": objected(&dir(home).unwrap_or_default(), &sid, c)}))
        }
        _ => return false,
    };
    if open(home, &cwd, &sid).is_none() {
        return false;
    }
    let mut v = v;
    v["near"] = json!(true);
    crate::judge::open_job(home, &cwd, &sid, &name, v)
}

impl Copy {
    /// What was said before this message, newest first.
    pub fn before(&self) -> Vec<String> {
        session(&self.dir, &self.sid).1["before"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
    }

    pub fn has_reminder(&self) -> bool {
        self.v["ids"].as_array().into_iter().flatten().any(|i| i.as_str().is_some_and(crate::judge::is_reminder))
    }

    /// Numbers and reasons, asked without the store.
    pub fn ask(&self, about: &str, question: &str) -> Result<Value> {
        let day = crate::util::local_minute(now_ms())[..10].to_string();
        let f = self.dir.join("calls");
        let n: i64 = std::fs::read_to_string(&f).ok().and_then(|s| s.strip_prefix(&format!("{day} ")).and_then(|n| n.parse().ok())).unwrap_or(0);
        anyhow::ensure!(n < self.v["limit"].as_i64().unwrap_or(0), "the daily limit is reached");
        put(&f, format!("{day} {}", n + 1).as_bytes())?;
        let files: Vec<PathBuf> = self.v["files"].as_array().context("files")?.iter().filter_map(|x| x.as_str()).map(|x| self.dir.join(x)).collect();
        let ask = crate::judge::question(&self.before(), about, self.v["news"].as_str().unwrap_or(""));
        crate::judge::ask_parts(self.v["model"].as_str().unwrap_or("sonnet"), &files, &ask, question, Duration::from_secs(40))
    }

    pub fn id(&self, n: &Value) -> Option<String> {
        let n = n.as_u64()?.checked_sub(1)? as usize;
        if self.v["until"][n].as_i64().is_some_and(|e| e <= now_ms()) {
            return None; // it held until yesterday
        }
        self.v["ids"].get(n)?.as_str().filter(|t| !t.is_empty()).map(String::from)
    }

    fn text(&self, id: &str) -> Option<&str> {
        let n = self.v["ids"].as_array()?.iter().position(|x| x == id)?;
        self.v["text"].get(n)?.as_str().filter(|t| !t.is_empty())
    }

    /// The chosen records as text, without those this context already has.
    pub fn deliver(&self, prompt: &str, before: &[String], ids: &[String]) -> String {
        if crate::trial::held_back(self.v["held"].as_i64().unwrap_or(0), &format!("{}:{}", self.sid, sha256_hex(prompt.as_bytes()))) {
            return String::new();
        }
        let seen = session(&self.dir, &self.sid).1["shown"].clone();
        let said = format!("{prompt}\n{}", before.join("\n"));
        let vain = |i: &String| self.v["ids"].as_array().and_then(|a| a.iter().position(|x| x == i)).is_some_and(|n| self.v["vain"][n] == true);
        let l: Vec<(bool, String)> = ids
            .iter()
            .filter(|i| seen[key(i)] != json!(i))
            .filter_map(|i| self.text(i).filter(|t| !vain(i) || crate::judge::named(&said, t)).map(|t| (crate::judge::is_reminder(i), t.to_string())))
            .collect();
        crate::judge::both("for this request", &l)
    }

    pub fn shown(&self, ids: &[String]) {
        let (p, mut v) = session(&self.dir, &self.sid);
        for i in ids {
            v["shown"][key(i)] = json!(i);
        }
        let _ = put(&p, v.to_string().as_bytes());
    }

    pub fn object(&self, a: &[(String, String)]) -> String {
        let l: Vec<String> = a.iter().filter_map(|(i, why)| Some(format!("{}\n   here: {why}", self.text(i)?))).collect();
        if l.is_empty() { String::new() } else { crate::judge::heading_against(crate::judge::AGAINST_COMMAND, &l.join("\n")) }
    }
}

fn key(id: &str) -> &str {
    id.split(".v").next().unwrap_or(id)
}

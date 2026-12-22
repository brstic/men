//! Vault: secrets MEN sees are kept, encrypted, so they can be found again later.
//!
//! Every value the redaction rules catch (in prompts, commands, tool output, memories, files) and every
//! value from a sensitive file (`.env`, `.npmrc`, key files…) is stored here instead of being thrown
//! away. The rest of MEN keeps only a reference: `[REDACTED:<rule> V-…]`.
//!
//! - Storage: `$MEN_HOME/vault.db`, a separate SQLite file (no lock contention with `men.db`; not part
//!   of hub sync). Each value is sealed with ChaCha20-Poly1305 (random nonce, the entry id as AAD).
//! - Key: 32 random bytes in the macOS Keychain (service `men-vault`, one account per store), so a copy
//!   of the disk or of a backup does not reveal the values. Elsewhere (or `MEN_VAULT_KEYSTORE=file`)
//!   `$MEN_HOME/vault.key` (0600). `MEN_VAULT_KEYSTORE=off` disables the vault.
//! - Lookup by a keyed fingerprint (HMAC-SHA256): the same value seen twice is one entry, and the
//!   fingerprint reveals nothing without the key.
//! - Reading a value: the user always; the model (MCP / agent shell) only when the user's own latest
//!   prompt asks for credentials (`reveal=prompt`, default), or per the user's setting
//!   (`always` / `never`). Every read is logged.
//! - A value Claude read in a session is replaced by its reference wherever it appears again in that
//!   session's captured text, even where no rule would catch it (e.g. Claude repeating it in an answer).
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::util::now_ms;

const SERVICE: &str = "men-vault";
/// Largest sensitive file whose contents are taken into the vault.
pub const MAX_FILE: u64 = 64 * 1024;

// ---------------------------------------------------------------- context

/// Where captured values come from (set by the hook / CLI / MCP / scan that is running).
#[derive(Clone, Default)]
pub struct VCtx {
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub root: Option<String>,
    pub session: Option<String>,
    pub source: String,
}

static CTX: Mutex<Option<VCtx>> = Mutex::new(None);
/// (id, value) pairs replaced on sight: values revealed in this session.
static KNOWN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// The resident process serves hooks of many sessions at once: each of its threads has its own context
/// and its own revealed values, so nothing crosses from one session to another.
struct Local {
    ctx: Option<VCtx>,
    known: Vec<(String, String)>,
}
thread_local! {
    static LOCAL: std::cell::RefCell<Option<Local>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` with a vault context of its own (none at first); the one before it comes back after.
pub fn isolated<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(Option<Local>);
    impl Drop for Reset {
        fn drop(&mut self) {
            LOCAL.with(|l| *l.borrow_mut() = self.0.take());
        }
    }
    let _r = Reset(LOCAL.with(|l| l.borrow_mut().replace(Local { ctx: None, known: vec![] })));
    f()
}

fn ctx_mut<T>(f: impl FnOnce(&mut Option<VCtx>) -> T) -> T {
    LOCAL.with(|l| match l.borrow_mut().as_mut() {
        Some(x) => f(&mut x.ctx),
        None => f(&mut CTX.lock().unwrap()),
    })
}

fn known_mut<T>(f: impl FnOnce(&mut Vec<(String, String)>) -> T) -> T {
    LOCAL.with(|l| match l.borrow_mut().as_mut() {
        Some(x) => f(&mut x.known),
        None => f(&mut KNOWN.lock().unwrap()),
    })
}

/// Turn capture on for this process. Without a context, redaction only masks (old behaviour).
pub fn set_context(c: VCtx) {
    if keystore() == "off" {
        return;
    }
    let session = c.session.clone();
    ctx_mut(|x| *x = Some(c));
    load_known(session.as_deref());
}

pub fn set_source(source: &str) {
    ctx_mut(|x| {
        if let Some(c) = x {
            c.source = source.to_string();
        }
    });
}

/// Context for an identified worktree (looks up the project's name).
pub fn enter(st: &crate::store::Store, id: &crate::ident::Ident, session: Option<&str>, source: &str) {
    let name: Option<String> = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&id.project_id], |r| r.get(0)).ok();
    set_context(context_from(id, name, session, source));
}

pub fn context_from(id: &crate::ident::Ident, project_name: Option<String>, session: Option<&str>, source: &str) -> VCtx {
    VCtx { project_id: Some(id.project_id.clone()), project_name, root: Some(id.loc.root.to_string_lossy().to_string()), session: session.map(|s| s.to_string()), source: source.to_string() }
}

pub fn capturing() -> bool {
    ctx_mut(|x| x.is_some())
}

// ---------------------------------------------------------------- key

fn keystore() -> String {
    std::env::var("MEN_VAULT_KEYSTORE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| if cfg!(target_os = "macos") { "keychain".into() } else { "file".into() })
}

fn home() -> PathBuf {
    crate::store::home()
}

/// Keychain account of this vault: its own random id (kept in vault.db), so a vault restored from a
/// backup into another directory still finds its key on this computer.
fn account(_home: &Path) -> String {
    match open() {
        Ok(c) => format!("vault-{}", vault_id(&c)),
        Err(_) => String::new(),
    }
}

fn vault_id(c: &Connection) -> String {
    if let Ok(v) = c.query_row("SELECT v FROM settings WHERE k='vault_id'", [], |r| r.get::<_, String>(0)) {
        return v;
    }
    let id = format!("{:016x}", crate::util::rand_u64());
    let _ = c.execute("INSERT OR IGNORE INTO settings(k,v) VALUES('vault_id',?)", [&id]);
    c.query_row("SELECT v FROM settings WHERE k='vault_id'", [], |r| r.get::<_, String>(0)).unwrap_or(id)
}

fn keychain_get(acct: &str) -> Option<String> {
    let o = std::process::Command::new("/usr/bin/security").args(["find-generic-password", "-s", SERVICE, "-a", acct, "-w"]).output().ok()?;
    if !o.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn keychain_put(acct: &str, hex_key: &str) -> Result<()> {
    use std::io::Write;
    // `security -i` reads the command from stdin: the key never appears in a process argument list
    let mut ch = std::process::Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("starting /usr/bin/security")?;
    ch.stdin.take().unwrap().write_all(format!("add-generic-password -U -s {SERVICE} -a {acct} -l \"MEN vault\" -j \"MEN vault key (men vault)\" -w {hex_key}\n").as_bytes())?;
    let o = ch.wait_with_output()?;
    if !o.status.success() {
        bail!("Keychain: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

static KEY: Mutex<Option<(PathBuf, [u8; 32])>> = Mutex::new(None);

fn parse_key(s: &str) -> Option<[u8; 32]> {
    let b = hex::decode(s.trim()).ok()?;
    b.try_into().ok()
}

/// The vault key of the current store; `create` makes one when none exists yet.
pub fn key(create: bool) -> Option<[u8; 32]> {
    let h = home();
    if let Some((p, k)) = KEY.lock().unwrap().as_ref() {
        if *p == h {
            return Some(*k);
        }
    }
    let ks = keystore();
    let found = match ks.as_str() {
        "off" => return None,
        "file" => std::fs::read_to_string(h.join("vault.key")).ok().and_then(|s| parse_key(&s)),
        _ => {
            let a = account(&h);
            if a.is_empty() {
                return None;
            }
            keychain_get(&a).and_then(|s| parse_key(&s))
        }
    };
    let k = match found {
        Some(k) => k,
        None if create => {
            if !crate::store::Store::exists(&h) {
                return None;
            }
            let mut k = [0u8; 32];
            getrandom::fill(&mut k).ok()?;
            let hx = hex::encode(k);
            let ok = if ks == "file" { write_key_file(&h.join("vault.key"), &hx).is_ok() } else { keychain_put(&account(&h), &hx).is_ok() };
            if !ok {
                return None;
            }
            // re-read: another process may have created its key at the same moment; the stored one wins
            let again = if ks == "file" { std::fs::read_to_string(h.join("vault.key")).ok().and_then(|s| parse_key(&s)) } else { keychain_get(&account(&h)).and_then(|s| parse_key(&s)) };
            again?
        }
        None => return None,
    };
    *KEY.lock().unwrap() = Some((h, k));
    Some(k)
}

fn write_key_file(p: &Path, hx: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // create_new: a concurrent creator keeps its key, we read it back
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p) {
        Ok(mut f) => {
            f.write_all(hx.as_bytes())?;
            f.sync_all()?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Hex key for the user's own safekeeping (restore on another computer). Caller checks it is the user.
pub fn export_key() -> Result<String> {
    key(false).map(hex::encode).ok_or_else(|| anyhow!("the vault has no key yet (nothing was stored)"))
}

pub fn import_key(hx: &str) -> Result<()> {
    let k = parse_key(hx).ok_or_else(|| anyhow!("a vault key is 64 hex characters"))?;
    let h = home();
    if key(false).is_some() {
        bail!("this store already has a vault key; refusing to replace it");
    }
    if keystore() == "file" {
        write_key_file(&h.join("vault.key"), &hex::encode(k))?;
    } else {
        keychain_put(&account(&h), &hex::encode(k))?;
    }
    *KEY.lock().unwrap() = Some((h, k));
    Ok(())
}

/// Take the entries of another store's vault (e.g. a trial store that briefly served as the default)
/// into this one: decrypted with that vault's key, sealed again with ours. Returns old id → our id
/// (references `[REDACTED:… V-old]` in text taken over from that store are rewritten with it) and the
/// number of new entries. `project_map`: that store's project ids → ours.
pub fn import_from(other: &Path, project_map: &std::collections::HashMap<String, String>) -> Result<(std::collections::HashMap<String, String>, usize)> {
    let mut map = std::collections::HashMap::new();
    let p = other.join("vault.db");
    if !p.exists() {
        return Ok((map, 0));
    }
    let oc = Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let oid: Option<String> = oc.query_row("SELECT v FROM settings WHERE k='vault_id'", [], |r| r.get(0)).optional()?;
    let okey = match keystore().as_str() {
        "file" => std::fs::read_to_string(other.join("vault.key")).ok().and_then(|s| parse_key(&s)),
        "off" => None,
        _ => oid.as_deref().and_then(|id| keychain_get(&format!("vault-{id}"))).and_then(|s| parse_key(&s)),
    };
    let Some(okey) = okey else { bail!("the other store's vault key is not available on this computer") };
    let Some(k) = key(true) else { bail!("this store's vault is not available") };
    let c = open()?;
    type Row = (String, String, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Vec<u8>, Vec<u8>, i64, i64, i64, Option<String>);
    let rows: Vec<Row> = oc
        .prepare("SELECT id, name, kind, project_id, project_name, root, source, context, hint, note, nonce, ct, created_ms, last_seen_ms, seen, session FROM secrets ORDER BY created_ms")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?, r.get(15)?)))?
        .flatten()
        .collect();
    let mut added = vec![];
    for (oid, name, kind, pid, pname, root, source, context, hint, note, nonce, ct, created, last, seen, session) in rows {
        let Ok(v) = open_sealed(&okey, &oid, &nonce, &ct) else { continue };
        let fp = fingerprint(&k, &v);
        let id = id_for(&fp);
        let pid = pid.map(|p| project_map.get(&p).cloned().unwrap_or(p));
        let existing: Option<String> = c.query_row("SELECT id FROM secrets WHERE fp=?", [&fp], |r| r.get(0)).optional()?;
        match existing {
            Some(e) => {
                c.execute("UPDATE secrets SET last_seen_ms=MAX(last_seen_ms,?), seen=seen+?, note=COALESCE(note,?) WHERE id=?", params![last, seen, note, e])?;
                map.insert(oid, e);
            }
            None => {
                let (n, ct) = seal(&k, &id, &v)?;
                let context = context.map(|x| x.replace(&oid, &id));
                c.execute(
                    "INSERT INTO secrets(id,fp,name,kind,project_id,project_name,root,source,context,hint,note,nonce,ct,created_ms,last_seen_ms,seen,session) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![id, fp, name, kind, pid, pname, root, source, context, hint, note, n, ct, created, last, seen, session],
                )?;
                // a newer value under the same name replaces the older one (as on capture)
                if kind != "manual" && kind != "key_file" && name != kind {
                    c.execute("UPDATE secrets SET replaced_by=?1 WHERE id<>?1 AND replaced_by IS NULL AND name=?2 AND project_id IS ?3 AND kind=?4 AND created_ms<?5", params![id, name, pid, kind, created])?;
                }
                added.push(id.clone());
                map.insert(oid, id);
            }
        }
    }
    if !added.is_empty() {
        let _ = retitle(&c, &k, Some(&added));
    }
    Ok((map, added.len()))
}

// ---------------------------------------------------------------- crypto

fn hmac(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut a = Sha256::new();
    a.update(ipad);
    a.update(msg);
    let inner = a.finalize();
    let mut b = Sha256::new();
    b.update(opad);
    b.update(inner);
    let mut out = [0u8; 32];
    out.copy_from_slice(&b.finalize());
    out
}

fn fingerprint(key: &[u8; 32], value: &str) -> String {
    hex::encode(hmac(key, value.as_bytes()))
}

fn id_for(fp: &str) -> String {
    format!("V-{}", &fp[..10])
}

fn seal(key: &[u8; 32], id: &str, value: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let c = chacha20poly1305::ChaCha20Poly1305::new(key.into());
    let mut n = [0u8; 12];
    getrandom::fill(&mut n).map_err(|e| anyhow!("random: {e}"))?;
    let ct = c.encrypt((&n).into(), Payload { msg: value.as_bytes(), aad: id.as_bytes() }).map_err(|_| anyhow!("encryption failed"))?;
    Ok((n.to_vec(), ct))
}

fn open_sealed(key: &[u8; 32], id: &str, nonce: &[u8], ct: &[u8]) -> Result<String> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let c = chacha20poly1305::ChaCha20Poly1305::new(key.into());
    if nonce.len() != 12 {
        bail!("damaged entry {id}");
    }
    let n: [u8; 12] = nonce.try_into().unwrap();
    let pt = c.decrypt((&n).into(), Payload { msg: ct, aad: id.as_bytes() }).map_err(|_| anyhow!("{id} cannot be decrypted with this store's key (key from another computer?)"))?;
    Ok(String::from_utf8_lossy(&pt).to_string())
}

// ---------------------------------------------------------------- database

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS secrets(
  id TEXT PRIMARY KEY, fp TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL, kind TEXT NOT NULL,
  project_id TEXT, project_name TEXT, root TEXT, also_in TEXT,
  source TEXT, context TEXT, hint TEXT, note TEXT,
  nonce BLOB NOT NULL, ct BLOB NOT NULL,
  created_ms INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 1,
  revealed INTEGER NOT NULL DEFAULT 0, last_revealed_ms INTEGER,
  replaced_by TEXT, session TEXT);
CREATE INDEX IF NOT EXISTS secrets_name ON secrets(project_id, name);
CREATE TABLE IF NOT EXISTS reveals(ts_ms INTEGER NOT NULL, id TEXT NOT NULL, who TEXT NOT NULL, session TEXT, how TEXT);
CREATE INDEX IF NOT EXISTS reveals_ts ON reveals(ts_ms);
CREATE TABLE IF NOT EXISTS settings(k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS prompts(session TEXT PRIMARY KEY, cwd TEXT, asks INTEGER NOT NULL, ts_ms INTEGER NOT NULL);
";

pub fn db_path() -> PathBuf {
    home().join("vault.db")
}

pub fn open() -> Result<Connection> {
    let h = home();
    if !crate::store::Store::exists(&h) {
        bail!("no MEN store at {}", h.display());
    }
    let c = Connection::open(h.join("vault.db"))?;
    c.busy_timeout(std::time::Duration::from_millis(3000))?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
    c.execute_batch(SCHEMA)?;
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < 1 {
        // 1: descriptive titles
        let has: bool = c.prepare("SELECT 1 FROM pragma_table_info('secrets') WHERE name='title'")?.exists([])?;
        if !has {
            c.execute_batch("ALTER TABLE secrets ADD COLUMN title TEXT;")?;
        }
        c.execute_batch("PRAGMA user_version=1;")?;
    }
    Ok(c)
}

fn open_existing() -> Option<Connection> {
    if !db_path().exists() {
        return None;
    }
    open().ok()
}

pub fn setting(c: &Connection, k: &str, default: &str) -> String {
    c.query_row("SELECT v FROM settings WHERE k=?", [k], |r| r.get(0)).unwrap_or_else(|_| default.to_string())
}

pub fn set_setting(k: &str, v: &str) -> Result<()> {
    open()?.execute("INSERT OR REPLACE INTO settings(k,v) VALUES(?,?)", params![k, v])?;
    Ok(())
}

// ---------------------------------------------------------------- capture

/// One value caught by a redaction rule.
pub struct Hit {
    pub rule: String,
    pub value: String,
    pub name: String,
    pub field: String,
}

/// Reference for a value about to be masked (creates the key on first use). None = vault inactive.
pub fn reference(value: &str) -> Option<String> {
    if !capturing() || value.trim().len() < 3 {
        return None;
    }
    let k = key(true)?;
    Some(id_for(&fingerprint(&k, value)))
}

fn hint(rule: &str, value: &str) -> String {
    let known = ["sk-ant-", "sk-proj-", "sk-", "ghp_", "gho_", "ghs_", "ghu_", "github_pat_", "xoxb-", "xoxp-", "AKIA", "ASIA", "AIza", "sk_live_", "rk_live_", "npm_", "eyJ", "-----BEGIN"];
    let pre = known.iter().find(|p| value.starts_with(**p)).map(|p| format!("{p}…")).unwrap_or_default();
    let n = value.chars().count();
    let _ = rule;
    if pre.is_empty() { format!("{n} chars") } else { format!("{pre} {n} chars") }
}

fn fold(s: &str) -> String {
    s.to_lowercase().replace('š', "s").replace('đ', "dj").replace(['č', 'ć'], "c").replace('ž', "z")
}

/// Is a value caught by a broad rule (`password = …`, "the password is …") really a secret? Masking
/// stays broad; only plausible values enter the vault, so it does not fill with code fragments
/// (`secret = get_option(…)`, `password: string`, `token = self.token`).
pub fn plausible(rule: &str, value: &str) -> bool {
    plausible_after(rule, value, "")
}

/// `before`: the text in front of the value (a C++ `Class::member` is not `name: value`).
pub fn plausible_after(rule: &str, value: &str, before: &str) -> bool {
    let v = value.trim();
    // MEN's own note of what it redacted ("secrets:private_key_blockx1,assignment_secretx2")
    static OWN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if OWN.get_or_init(|| regex::Regex::new(r"^[a-z_]+x\d+(,[a-z_]+x\d+)*$").unwrap()).is_match(v) {
        return false;
    }
    let formatted = matches!(rule, "env" | "key_file" | "manual") || !(rule.starts_with("assignment") || rule.starts_with("cli_") || rule.starts_with("mysql") || matches!(rule, "env_token" | "prose_secret" | "bearer_token" | "url_credentials"));
    if formatted {
        // values from settings files: booleans and empty markers are settings, not secrets
        return !(rule == "env" && ["true", "false", "yes", "no", "on", "off", "null", "none"].contains(&v.to_lowercase().as_str()));
    }
    if before.trim_end().ends_with("::") || v.starts_with(':') {
        return false;
    }
    // a variable or an expression in a command / assignment is not the secret itself
    if v.chars().count() < 4 || v.chars().any(|c| "(){}[]<>\\`|".contains(c)) || v.contains("::") || v.contains("->") || v.contains("\":") || v.starts_with(['$', '%', '#', '&', '*']) {
        return false;
    }
    if rule.starts_with("cli_") || rule.starts_with("mysql") || rule == "url_credentials" {
        return true;
    }
    let lower = v.to_lowercase();
    const WORDS: &[&str] = &[
        "true", "false", "null", "none", "nil", "undefined", "required", "optional", "string", "password", "passwd", "secret", "token", "changeme", "example", "placeholder",
        "your_password", "yourpassword", "redacted", "hidden", "default", "empty", "unknown", "secret_key", "api_key", "env", "environ",
    ];
    if WORDS.contains(&lower.trim_matches(['.', ',', ';', ':']).to_string().as_str()) || v.chars().all(|c| c == v.chars().next().unwrap()) {
        return false;
    }
    static CODEY: std::sync::OnceLock<[regex::Regex; 3]> = std::sync::OnceLock::new();
    let re = CODEY.get_or_init(|| {
        [
            regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)+\.?$").unwrap(), // os.environ, self.password, config.db.pass
            regex::Regex::new(r"^[a-z][a-z_\-]*$").unwrap(),                                     // a plain word / snake_case name
            regex::Regex::new(r"^[A-Z][A-Z0-9]*(_[A-Z0-9]+)+$").unwrap(),                         // a CONSTANT_NAME reference
        ]
    });
    if re[0].is_match(v) || (re[1].is_match(v) && v.len() < 24) || re[2].is_match(v) {
        return false;
    }
    // camelCase identifiers without a digit or symbol (passwordField, getSecret) are code, not secrets
    let has_digit_or_symbol = v.chars().any(|c| c.is_ascii_digit() || "!@#%^&*+=?~_-./:".contains(c));
    has_digit_or_symbol || v.chars().count() >= 16
}

/// Store captured values. `text` is the already-masked text (context lines come from it).
pub fn store_hits(hits: Vec<(String, Hit)>, text: &str) {
    if hits.is_empty() {
        return;
    }
    let Some(ctx) = ctx_mut(|x| x.clone()) else { return };
    let Some(k) = key(true) else { return };
    let Ok(mut c) = open() else { return };
    let Ok(tx) = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else { return };
    let now = now_ms();
    let mut fresh: Vec<String> = vec![];
    for (id, h) in hits {
        if !plausible(&h.rule, &h.value) {
            continue;
        }
        let fp = fingerprint(&k, &h.value);
        let line = text.find(&id).map(|i| {
            let a = text[..i].rfind('\n').map(|x| x + 1).unwrap_or(0);
            let b = text[i..].find('\n').map(|x| i + x).unwrap_or(text.len());
            let (a, b) = (a.max(i.saturating_sub(160)), b.min(i + 120));
            let a = (0..=a).rev().find(|x| text.is_char_boundary(*x)).unwrap_or(0);
            let b = (b..=text.len()).find(|x| text.is_char_boundary(*x)).unwrap_or(text.len());
            text[a..b].trim().to_string()
        });
        let source = if h.field.is_empty() || h.field == ctx.source { ctx.source.clone() } else { format!("{} · {}", ctx.source, h.field) };
        let exists: Option<(Option<String>, String)> = tx.query_row("SELECT project_id, name FROM secrets WHERE fp=?", [&fp], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
        match exists {
            Some((pid, name)) => {
                let _ = tx.execute("UPDATE secrets SET last_seen_ms=?, seen=seen+1 WHERE fp=?", params![now, fp]);
                // an older import knew only "a memory"; now the note's title is known
                if source.starts_with("import · memory ") {
                    let _ = tx.execute("UPDATE secrets SET source=? WHERE fp=? AND source='import · memory'", params![source, fp]);
                }
                // a better name than the rule's own (DB_PASSWORD instead of assignment_secret)
                if name == h.rule && h.name != h.rule {
                    let _ = tx.execute("UPDATE secrets SET name=? WHERE fp=?", params![h.name, fp]);
                }
                if pid.is_some() && pid != ctx.project_id {
                    if let Some(pn) = ctx.project_name.as_ref().or(ctx.project_id.as_ref()) {
                        let _ = tx.execute(
                            "UPDATE secrets SET also_in = CASE WHEN also_in IS NULL THEN ?2 WHEN instr(also_in, ?2) THEN also_in ELSE also_in || ', ' || ?2 END WHERE fp=?1",
                            params![fp, pn],
                        );
                    }
                }
            }
            None => {
                let Ok((nonce, ct)) = seal(&k, &id, &h.value) else { continue };
                let r = tx.execute(
                    "INSERT OR IGNORE INTO secrets(id,fp,name,kind,project_id,project_name,root,source,context,hint,nonce,ct,created_ms,last_seen_ms,session)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![id, fp, h.name, h.rule, ctx.project_id, ctx.project_name, ctx.root, source, line, hint(&h.rule, &h.value), nonce, ct, now, now, ctx.session],
                );
                let inserted = r.map(|n| n > 0).unwrap_or(false);
                if inserted {
                    fresh.push(id.clone());
                }
                // a named value that changed (DB_PASSWORD rotated): the older one is kept as history
                if inserted && h.name != h.rule {
                    let _ = tx.execute(
                        "UPDATE secrets SET replaced_by=?1 WHERE id<>?1 AND replaced_by IS NULL AND name=?2 AND project_id IS ?3 AND kind=?4",
                        params![id, h.name, ctx.project_id, h.rule],
                    );
                }
            }
        }
    }
    if tx.commit().is_ok() && !fresh.is_empty() {
        let _ = retitle(&c, &k, Some(&fresh));
    }
}

/// Name for a caught value: the variable / user@host / phrase in front of it, or the rule name.
pub fn name_for(rule: &str, before: &str, after: &str) -> String {
    // a literal "\n" inside a quoted command (printf 'A=1\nB=2') is a line break, not part of the name
    let b = before.replace("\\n", " ").replace("\\t", " ");
    let b = b.trim_end();
    let name = match rule {
        "url_credentials" => {
            let scheme_user = b.trim_end_matches(':');
            let user = scheme_user.rsplit("://").next().unwrap_or("").to_string();
            let host: String = after.trim_start_matches('@').chars().take_while(|c| !matches!(c, '/' | ' ' | '\n' | '"' | '\'' | '?')).collect();
            format!("{user}@{host}")
        }
        "cli_user_password" => b.trim_end_matches(':').rsplit([' ', '"', '\'']).next().unwrap_or("").to_string(),
        "mysql_password_flag" => "mysql -p".into(),
        "cli_password_flag" => "--password".into(),
        "authorization_header" | "bearer_token" => "Authorization".into(),
        "prose_secret" => {
            let w = b.trim_end_matches(['"', '\'', '`']).trim_end();
            let w = ["is", "was", "je", "glasi", "=", ":"].iter().fold(w.to_string(), |acc, s| acc.strip_suffix(s).map(|x| x.trim_end().to_string()).unwrap_or(acc));
            w.chars().rev().take(60).collect::<String>().chars().rev().collect::<String>().trim().to_string()
        }
        _ if rule.starts_with("assignment") || rule == "env_token" => {
            let w = b.trim_end_matches(['"', '\'', ' ', '=', ':']);
            let w = w.trim_end_matches(['"', '\'']);
            w.rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))).next().unwrap_or("").to_string()
        }
        _ => String::new(),
    };
    let name = name.trim().to_string();
    if name.is_empty() || name.len() > 80 { rule.to_string() } else { name }
}

// ---------------------------------------------------------------- titles

/// Version of the title rules; entries are re-titled once when it changes.
const TITLES_V: &str = "2";

/// Compute descriptive titles (`vault_title::describe`) for the given entries, or for all. Uses the
/// PEM header of key files and identifier-like neighbours (DB_HOST, DB_DATABASE…) from the same file;
/// never the value itself. Entries with a user-set title (`manual`) are left alone.
pub fn retitle(c: &Connection, k: &[u8; 32], ids: Option<&[String]>) -> Result<usize> {
    type Row = (String, String, String, Option<String>, Option<String>, Option<String>, Vec<u8>, Vec<u8>);
    let rows: Vec<Row> = c
        .prepare("SELECT id, name, kind, project_id, source, context, nonce, ct FROM secrets WHERE kind<>'manual'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
        .flatten()
        .collect();
    // identifier-like values per (project, file): DB_HOST=127.0.0.1, DB_DATABASE=shop
    let mut by_file: std::collections::HashMap<(Option<String>, String), Vec<(String, String)>> = Default::default();
    for (id, name, kind, pid, src, _, nonce, ct) in &rows {
        if kind == "env" && crate::vault_title::is_identifier_name(name) {
            if let Ok(v) = open_sealed(k, id, nonce, ct) {
                if crate::vault_title::identifier_like(&v) {
                    by_file.entry((pid.clone(), src.clone().unwrap_or_default())).or_default().push((name.clone(), v));
                }
            }
        }
    }
    let mut n = 0;
    for (id, name, kind, pid, src, ctx, nonce, ct) in &rows {
        if ids.is_some_and(|w| !w.contains(id)) {
            continue;
        }
        let (src, ctx) = (src.clone().unwrap_or_default(), ctx.clone().unwrap_or_default());
        let header = if kind == "key_file" {
            open_sealed(k, id, nonce, ct).ok().and_then(|v| v.lines().next().filter(|l| l.starts_with("-----BEGIN") && l.len() < 80).map(|l| l.to_string()))
        } else {
            None
        };
        let mut sib = crate::vault_title::siblings_in(&ctx);
        if let Some(f) = by_file.get(&(pid.clone(), src.clone())) {
            sib.extend(f.iter().cloned());
        }
        let t = crate::vault_title::describe(&crate::vault_title::Desc { name, kind, source: &src, context: &ctx, pem_header: header.as_deref(), siblings: &sib });
        n += c.execute("UPDATE secrets SET title=? WHERE id=? AND title IS NOT ?1", params![t, id])?;
    }
    Ok(n)
}

/// Re-title every entry once after the title rules change (first read by the user or the model).
fn ensure_titles(c: &Connection) {
    if setting(c, "titles_v", "") == TITLES_V {
        return;
    }
    if let Some(k) = key(false) {
        if retitle(c, &k, None).is_ok() {
            let _ = c.execute("INSERT OR REPLACE INTO settings(k,v) VALUES('titles_v',?)", [TITLES_V]);
        }
    }
}

// ---------------------------------------------------------------- known values

/// Values Claude read in THIS session are masked wherever they show up again (its answer, a later
/// command). Sessions without a read pay one read-only lookup, no Keychain access.
fn load_known(session: Option<&str>) {
    let Some(session) = session.filter(|s| !s.is_empty()) else { return };
    let p = db_path();
    if !p.exists() {
        return;
    }
    let Ok(c) = Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX) else { return };
    let ids: Vec<String> = c
        .prepare("SELECT DISTINCT id FROM reveals WHERE session=?1 LIMIT 200")
        .and_then(|mut q| q.query_map(params![session], |r| r.get(0))?.collect())
        .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let Some(k) = key(false) else { return };
    let mut known = vec![];
    for id in ids {
        if let Ok((n, ct)) = c.query_row("SELECT nonce, ct FROM secrets WHERE id=?", [&id], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))) {
            if let Ok(v) = open_sealed(&k, &id, &n, &ct) {
                if v.chars().count() >= 6 {
                    known.push((id, v));
                }
            }
        }
    }
    known.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    known_mut(|k| *k = known);
}

/// Replace values read from the vault recently with their reference. Returns the number replaced.
pub fn mask_known(text: &mut String) -> usize {
    let known = known_mut(|k| k.clone());
    let mut n = 0;
    for (id, v) in known.iter() {
        if text.contains(v.as_str()) {
            n += text.matches(v.as_str()).count();
            *text = text.replace(v.as_str(), &format!("[REDACTED:vault {id}]"));
        }
    }
    n
}

// ---------------------------------------------------------------- sensitive files

fn is_key_file(rel: &str, text: &str) -> bool {
    let base = rel.rsplit('/').next().unwrap_or(rel).to_lowercase();
    text.contains("-----BEGIN") || base.starts_with("id_rsa") || base.starts_with("id_ed25519") || base.starts_with("id_ecdsa") || base.ends_with(".pem") || base.ends_with(".key")
}

/// Values from a sensitive file (`.env`, `.npmrc`, `.pgpass`, key files…) → entries named after
/// their variable, with the file as the source. Returns how many values were taken.
pub fn ingest_file(rel: &str, data: &[u8]) -> usize {
    if !capturing() || data.len() as u64 > MAX_FILE || crate::policy::is_binary(data) {
        return 0;
    }
    let Ok(text) = std::str::from_utf8(data) else { return 0 };
    let prev = ctx_mut(|x| x.as_ref().map(|c| c.source.clone())).unwrap_or_default();
    set_source(&format!("file {rel}"));
    let mut hits: Vec<(String, Hit)> = vec![];
    let mut masked = String::new();
    if is_key_file(rel, text) {
        if let Some(id) = reference(text.trim()) {
            let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
            masked = format!("{name}: [REDACTED:key_file {id}]");
            hits.push((id, Hit { rule: "key_file".into(), value: text.trim().to_string(), name, field: String::new() }));
        }
    } else {
        // dotenv / ini / yaml-ish `NAME = value`, `NAME: value`, `export NAME="value"`; other lines go
        // through the regular rules (URLs with passwords, tokens)
        let re = regex::Regex::new(r#"^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_.\-]*)\s*[=:]\s*(.*?)\s*$"#).unwrap();
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') || t.starts_with('[') {
                continue;
            }
            if let Some(c) = re.captures(t) {
                let name = c[1].to_string();
                let mut v = c[2].to_string();
                if let Some(i) = v.find(" #").filter(|_| !v.starts_with('"') && !v.starts_with('\'')) {
                    v.truncate(i);
                }
                let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
                if v.is_empty() || v.len() > 4096 || v.chars().count() < 3 {
                    continue;
                }
                if !plausible("env", &v) {
                    continue;
                }
                if let Some(id) = reference(&v) {
                    masked.push_str(&format!("{name}=[REDACTED:env {id}]\n"));
                    hits.push((id, Hit { rule: "env".into(), value: v, name, field: String::new() }));
                }
                continue;
            }
            let (m, reds) = crate::policy::redact(line, rel);
            if !reds.is_empty() {
                masked.push_str(&m);
                masked.push('\n');
            }
        }
    }
    let n = hits.len();
    store_hits(hits, &masked);
    set_source(&prev);
    n
}

// ---------------------------------------------------------------- reading

fn row_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>("id")?, "name": r.get::<_, String>("name")?, "kind": r.get::<_, String>("kind")?,
        "title": match r.get::<_, Option<String>>("title").ok().flatten() {
            Some(t) if !t.is_empty() => t,
            _ => {
                let (name, kind) = (r.get::<_, String>("name")?, r.get::<_, String>("kind")?);
                let (source, context) = (r.get::<_, Option<String>>("source")?.unwrap_or_default(), r.get::<_, Option<String>>("context")?.unwrap_or_default());
                let sib = crate::vault_title::siblings_in(&context);
                crate::vault_title::describe(&crate::vault_title::Desc { name: &name, kind: &kind, source: &source, context: &context, pem_header: None, siblings: &sib })
            }
        },
        "project": r.get::<_, Option<String>>("project_name")?.or(r.get::<_, Option<String>>("project_id")?),
        "project_id": r.get::<_, Option<String>>("project_id")?, "also_in": r.get::<_, Option<String>>("also_in")?,
        "source": r.get::<_, Option<String>>("source")?, "context": r.get::<_, Option<String>>("context")?,
        "hint": r.get::<_, Option<String>>("hint")?, "note": r.get::<_, Option<String>>("note")?,
        "first_seen": crate::util::iso(r.get::<_, i64>("created_ms")?), "last_seen": crate::util::iso(r.get::<_, i64>("last_seen_ms")?),
        "seen": r.get::<_, i64>("seen")?, "revealed": r.get::<_, i64>("revealed")?,
        "current": r.get::<_, Option<String>>("replaced_by")?.is_none(), "replaced_by": r.get::<_, Option<String>>("replaced_by")?,
    }))
}

const STOP: &[&str] = &[
    "koja", "koji", "koje", "je", "su", "za", "na", "od", "u", "i", "a", "mi", "daj", "reci", "kako", "gde", "sta", "šta", "what", "is", "the", "for", "of", "to", "my", "me", "give",
    "show", "which", "our", "nam", "nas", "moj", "moja", "moje", "tvoj", "da", "li", "se", "ono", "onaj", "ona", "that", "this", "find", "nadji", "nađi", "pronadji", "pronađi", "trebam",
    "treba", "imam", "imamo", "bila", "bio", "bilo", "smo", "sam", "sa", "with", "and", "or", "ili",
];

/// Words that only say "a credential" — they widen the search instead of narrowing it.
pub fn credential_word(w: &str) -> bool {
    let w = fold(w);
    ["sifr", "lozink", "passw", "pass", "pwd", "token", "kljuc", "key", "tajn", "secret", "kredencijal", "credential", "vault", "login", "auth", "pristup", "api"]
        .iter()
        .any(|p| w.starts_with(p))
}

/// Which sort of credential a word / an entry is about: 1 password, 2 token, 3 key.
fn cred_class(text: &str) -> u8 {
    let t = fold(text);
    if ["sifr", "lozink", "passw", "pwd", "pass ", "passwd", "mysql_password", "cli_password", "cli_user_password", "url_credentials", "-p"].iter().any(|p| t.contains(p)) {
        1
    } else if t.contains("token") || t.contains("bearer") || t.contains("jwt") {
        2
    } else if ["key", "kljuc", "secret", "api"].iter().any(|p| t.contains(p)) {
        3
    } else {
        0
    }
}

pub fn asks_for_credentials(prompt: &str) -> bool {
    prompt.split(|c: char| !c.is_alphanumeric()).any(|w| !w.is_empty() && credential_word(w)) || fold(prompt).contains(".env")
}

/// Search entries by name, project, source and context. Values are never part of the result.
pub fn find(query: &str, project_id: Option<&str>, include_old: bool, limit: usize) -> Result<Vec<Value>> {
    let Some(c) = open_existing() else { return Ok(vec![]) };
    let words: Vec<String> = query
        .split(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '@')))
        .map(fold)
        .filter(|w| w.len() >= 2 && !STOP.contains(&w.as_str()) && !credential_word(w))
        .collect();
    let want = query.split(|ch: char| !ch.is_alphanumeric()).filter(|w| credential_word(w)).map(|w| cred_class(&format!("{w} "))).find(|c| *c > 0).unwrap_or(0);
    ensure_titles(&c);
    let mut q = c.prepare("SELECT * FROM secrets ORDER BY last_seen_ms DESC LIMIT 5000")?;
    let rows: Vec<Value> = q.query_map([], row_json)?.flatten().collect();
    let mut scored: Vec<(f64, Value)> = vec![];
    for v in rows {
        if !include_old && v["current"] == false {
            continue;
        }
        let f = |k: &str| fold(v[k].as_str().unwrap_or(""));
        let (name, proj, ctx, src, note, kind, also) = (format!("{} {}", f("name"), f("title")), f("project"), f("context"), f("source"), f("note"), f("kind"), f("also_in"));
        let mut s = 0.0;
        let mut matched = 0;
        for w in &words {
            let mut hit = 0.0;
            if name.contains(w.as_str()) {
                hit += 3.0;
            }
            if note.contains(w.as_str()) {
                hit += 2.0;
            }
            if proj.contains(w.as_str()) || also.contains(w.as_str()) {
                hit += 2.0;
            }
            if src.contains(w.as_str()) || ctx.contains(w.as_str()) {
                hit += 1.0;
            }
            if kind.contains(w.as_str()) {
                hit += 0.5;
            }
            // "baza" / "db" / "database" / "mysql" / "postgres" are the same thing
            if hit == 0.0 && ["baza", "baze", "bazu", "db", "database", "mysql", "postgres", "sql"].contains(&w.as_str()) && ["db_", "database", "mysql", "postgres", "pg", "sql"].iter().any(|d| name.contains(d) || ctx.contains(d)) {
                hit += 1.5;
            }
            if hit > 0.0 {
                matched += 1;
            }
            s += hit;
        }
        if !words.is_empty() && matched == 0 {
            continue;
        }
        if project_id.is_some() && v["project_id"].as_str() == project_id {
            s += 1.0;
        }
        if v["current"] == true {
            s += 0.5;
        }
        if want > 0 && cred_class(&format!("{name} {kind}")) == want {
            s += 1.0;
        }
        scored.push((s, v));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(scored.into_iter().take(limit).map(|(_, v)| v).collect())
}

/// (id, title, value) of entries that are secrets in themselves: not the addresses, names and switches that
/// came along from an `.env` file, nor a value that is an ordinary word.
pub fn secret_values() -> Result<Vec<(String, String, String)>> {
    let Some(c) = open_existing() else { return Ok(vec![]) };
    let Some(k) = key(false) else { bail!("the vault key is not available") };
    let secret_name = regex::Regex::new(r"(?i)pass|pwd|secret|token|key|salt|credential|auth|lozink|sifr|šifr|private|dsn")?;
    let mut q = c.prepare("SELECT id, COALESCE(title,name), name, kind, nonce, ct FROM secrets")?;
    let rows: Vec<(String, String, String, String, Vec<u8>, Vec<u8>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut out = vec![];
    for (id, title, name, kind, n, ct) in rows {
        let Ok(v) = open_sealed(&k, &id, &n, &ct) else { continue };
        let v = v.trim().to_string();
        let mixed = v.chars().any(|c| c.is_ascii_digit()) && v.chars().any(|c| c.is_alphabetic());
        let plain = v.starts_with('/') || v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ':') || (v.contains("://") && !v.contains('@'));
        if v.len() < 8 || plain || (kind == "env" && !secret_name.is_match(&name)) || (!mixed && kind != "manual" && kind != "key_file") {
            continue;
        }
        out.push((id, title, v));
    }
    Ok(out)
}

pub fn list(project_id: Option<&str>, include_old: bool, limit: usize) -> Result<Vec<Value>> {
    let Some(c) = open_existing() else { return Ok(vec![]) };
    ensure_titles(&c);
    let mut q = c.prepare("SELECT * FROM secrets WHERE (?1 IS NULL OR project_id=?1) AND (?2 OR replaced_by IS NULL) ORDER BY project_name, name, last_seen_ms DESC LIMIT ?3")?;
    let v: Vec<Value> = q.query_map(params![project_id, include_old, limit as i64], row_json)?.flatten().collect();
    Ok(v)
}

pub fn stats() -> Value {
    let Some(c) = open_existing() else { return json!({"entries": 0, "current": 0, "projects": 0, "reveals_24h": 0, "keystore": keystore(), "reveal": "prompt"}) };
    let n = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    json!({
        "entries": n("SELECT COUNT(*) FROM secrets"), "current": n("SELECT COUNT(*) FROM secrets WHERE replaced_by IS NULL"),
        "projects": n("SELECT COUNT(DISTINCT project_id) FROM secrets"),
        "reveals_24h": c.query_row("SELECT COUNT(*) FROM reveals WHERE ts_ms>=?", [now_ms() - 86_400_000], |r| r.get::<_, i64>(0)).unwrap_or(0),
        "keystore": keystore(), "reveal": setting(&c, "reveal", "prompt"),
    })
}

/// May `who` read values now? The user always. The model per the `reveal` setting: `prompt` (default)
/// = only when the user's own latest prompt in this session (or, without a session, in this worktree
/// in the last 30 minutes) asks for credentials.
/// Outside MEN-tracked projects nothing is journaled, so the hook notes here only whether the user's
/// latest prompt in a session asked for a credential (no prompt text). Kept for a day.
pub fn note_prompt(session: Option<&str>, cwd: &str, asks: bool) {
    if keystore() == "off" {
        return;
    }
    let Ok(c) = open() else { return };
    let now = now_ms();
    let s = session.map(|s| s.to_string()).unwrap_or_else(|| format!("cwd:{cwd}"));
    let _ = c.execute("INSERT OR REPLACE INTO prompts(session,cwd,asks,ts_ms) VALUES(?,?,?,?)", params![s, cwd, asks as i64, now]);
    let _ = c.execute("DELETE FROM prompts WHERE ts_ms<?", [now - 86_400_000]);
}

/// Did the hooks see this session (outside tracked projects)? Verifies an unconfirmed session id.
pub fn prompt_seen(session: &str) -> bool {
    open_existing().and_then(|c| c.query_row("SELECT 1 FROM prompts WHERE session=?", [session], |_| Ok(())).optional().ok().flatten()).is_some()
}

/// May `who` read values now? See `may_reveal_at`; `cwd` is used outside tracked projects.
pub fn may_reveal(who: &str, men: Option<&Connection>, session: Option<&str>, worktree: Option<&str>, cwd: Option<&str>) -> std::result::Result<(), String> {
    may_reveal_at(who, men, session, worktree, cwd)
}

fn may_reveal_at(who: &str, men: Option<&Connection>, session: Option<&str>, worktree: Option<&str>, cwd: Option<&str>) -> std::result::Result<(), String> {
    if who == "user" {
        return Ok(());
    }
    let mode = open_existing().map(|c| setting(&c, "reveal", "prompt")).unwrap_or_else(|| "prompt".into());
    match mode.as_str() {
        "always" => return Ok(()),
        "never" => return Err("VAULT_LOCKED: the user has set the vault so that Claude cannot read values (men vault reveal never). Tell the user the entry ID; they can read it themselves with `men vault get <id> --copy` or in the MEN web interface.".into()),
        _ => {}
    }
    let cut = now_ms() - 30 * 60_000;
    let journaled: Option<bool> = men.and_then(|men| {
        match session {
            Some(s) => men.query_row("SELECT summary FROM events WHERE kind='user_prompt' AND session_id=? ORDER BY seq DESC LIMIT 1", [s], |r| r.get::<_, String>(0)).optional().ok().flatten(),
            None => worktree.and_then(|w| {
                men.query_row("SELECT summary FROM events WHERE kind='user_prompt' AND worktree_id=? AND observed_ms>=? ORDER BY seq DESC LIMIT 1", params![w, cut], |r| r.get::<_, String>(0)).optional().ok().flatten()
            }),
        }
        .map(|p| asks_for_credentials(&p))
    });
    // outside tracked projects: what the hook noted for this session (or this folder, last 30 min)
    let last = journaled.or_else(|| {
        let c = open_existing()?;
        match session {
            Some(s) => c.query_row("SELECT asks FROM prompts WHERE session=?", [s], |r| r.get::<_, i64>(0)).optional().ok().flatten(),
            None => cwd.and_then(|d| c.query_row("SELECT asks FROM prompts WHERE cwd=? AND ts_ms>=? ORDER BY ts_ms DESC LIMIT 1", params![d, cut], |r| r.get::<_, i64>(0)).optional().ok().flatten()),
        }
        .map(|a| a != 0)
    });
    match last {
        Some(true) => Ok(()),
        Some(false) => Err("VAULT_NEEDS_USER_REQUEST: values are given to Claude only when the user's own current message asks for a password/key/token. The latest message does not, so nothing was revealed. If the user needs it, ask them to say so (e.g. \"daj mi šifru za …\"), or they can read it with `men vault get <id> --copy`.".into()),
        None => Err("VAULT_NEEDS_USER_REQUEST: no user message from this session was found, so nothing was revealed. The user can read the value with `men vault get <id> --copy` or in the MEN web interface.".into()),
    }
}

/// Decrypt one entry and log the read. Caller has checked `may_reveal`.
pub fn reveal(id: &str, who: &str, session: Option<&str>, how: &str) -> Result<(Value, String)> {
    let c = open()?;
    let k = key(false).ok_or_else(|| anyhow!("the vault key is not available (Keychain locked or key missing)"))?;
    let id = id.trim();
    let row = c
        .query_row("SELECT * FROM secrets WHERE id=? OR id=?", params![id, format!("V-{}", id.trim_start_matches("V-"))], |r| {
            Ok((row_json(r)?, r.get::<_, String>("id")?, r.get::<_, Vec<u8>>("nonce")?, r.get::<_, Vec<u8>>("ct")?))
        })
        .optional()?
        .ok_or_else(|| anyhow!("NOT_FOUND: no vault entry {id}"))?;
    let (meta, rid, n, ct) = row;
    let v = open_sealed(&k, &rid, &n, &ct)?;
    let now = now_ms();
    c.execute("INSERT INTO reveals(ts_ms,id,who,session,how) VALUES(?,?,?,?,?)", params![now, rid, who, session, how])?;
    c.execute("UPDATE secrets SET revealed=revealed+1, last_revealed_ms=? WHERE id=?", params![now, rid])?;
    if v.chars().count() >= 6 {
        known_mut(|k| k.push((rid.clone(), v.clone())));
    }
    Ok((meta, v))
}

/// Store a value given explicitly (user in the terminal / UI, or Claude via MCP).
pub fn put(name: &str, value: &str, note: Option<&str>, ctx: VCtx) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || value.is_empty() {
        bail!("name and value are required");
    }
    let k = key(true).ok_or_else(|| anyhow!("the vault key could not be created (Keychain unavailable?)"))?;
    let c = open()?;
    let fp = fingerprint(&k, value);
    let id = id_for(&fp);
    let now = now_ms();
    let (nonce, ct) = seal(&k, &id, value)?;
    let n = c.execute(
        "INSERT OR IGNORE INTO secrets(id,fp,name,kind,project_id,project_name,root,source,hint,note,nonce,ct,created_ms,last_seen_ms,session) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![id, fp, name, "manual", ctx.project_id, ctx.project_name, ctx.root, ctx.source, hint("manual", value), note, nonce, ct, now, now, ctx.session],
    )?;
    if n == 0 {
        c.execute("UPDATE secrets SET name=?, note=COALESCE(?, note), last_seen_ms=? WHERE id=?", params![name, note, now, id])?;
    } else {
        c.execute("UPDATE secrets SET replaced_by=?1 WHERE id<>?1 AND replaced_by IS NULL AND name=?2 AND project_id IS ?3", params![id, name, ctx.project_id])?;
    }
    Ok(id)
}

pub fn set_note(id: &str, note: &str) -> Result<bool> {
    Ok(open()?.execute("UPDATE secrets SET note=? WHERE id=?", params![note, id])? > 0)
}

pub fn remove(id: &str) -> Result<bool> {
    let c = open()?;
    c.execute_batch("PRAGMA secure_delete=ON;")?;
    let n = c.execute("DELETE FROM secrets WHERE id=?", [id])?;
    c.execute("UPDATE secrets SET replaced_by=NULL WHERE replaced_by=?", [id])?;
    let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(n > 0)
}

/// `men forget text …`: the value leaves the vault too.
pub fn remove_value(value: &str) -> Result<usize> {
    let Some(k) = key(false) else { return Ok(0) };
    let Some(c) = open_existing() else { return Ok(0) };
    let fp = fingerprint(&k, value);
    let id: Option<String> = c.query_row("SELECT id FROM secrets WHERE fp=?", [&fp], |r| r.get(0)).optional()?;
    match id {
        Some(id) => Ok(remove(&id)? as usize),
        None => Ok(0),
    }
}

pub fn reveals(limit: usize) -> Result<Vec<Value>> {
    let Some(c) = open_existing() else { return Ok(vec![]) };
    let mut q = c.prepare("SELECT r.ts_ms, r.id, r.who, r.how, COALESCE(s.title, s.name), s.project_name FROM reveals r LEFT JOIN secrets s ON s.id=r.id ORDER BY r.ts_ms DESC LIMIT ?")?;
    let v: Vec<Value> = q
        .query_map([limit as i64], |r| {
            Ok(json!({"at": crate::util::iso(r.get::<_, i64>(0)?), "id": r.get::<_, String>(1)?, "who": r.get::<_, String>(2)?, "how": r.get::<_, Option<String>>(3)?,
                "name": r.get::<_, Option<String>>(4)?, "project": r.get::<_, Option<String>>(5)?}))
        })?
        .flatten()
        .collect();
    Ok(v)
}

/// One line per entry for context injection (no values).
pub fn line(v: &Value) -> String {
    let (title, name) = (v["title"].as_str().unwrap_or(""), v["name"].as_str().unwrap_or(""));
    let mut s = if title.is_empty() || title == name { format!("{} {name}", v["id"].as_str().unwrap_or("")) } else { format!("{} {title} ({name})", v["id"].as_str().unwrap_or("")) };
    if let Some(p) = v["project"].as_str() {
        s.push_str(&format!(" · {p}"));
    }
    if let Some(src) = v["source"].as_str() {
        s.push_str(&format!(" · {}", crate::util::trunc(src, 60)));
    }
    if let Some(n) = v["note"].as_str() {
        s.push_str(&format!(" · {}", crate::util::trunc(n, 80)));
    } else if let Some(c) = v["context"].as_str() {
        s.push_str(&format!(" · “{}”", crate::util::trunc(c, 90)));
    }
    if v["current"] == false {
        s.push_str(" · older value");
    }
    s.push_str(&format!(" · {}", &v["last_seen"].as_str().unwrap_or("")[..10.min(v["last_seen"].as_str().unwrap_or("").len())]));
    s
}

/// Take values already in the store into the vault: sensitive files of every known worktree (their
/// contents were never stored) and text the current rules catch in events, memories and current file
/// versions (stored before those rules existed). Nothing is deleted from the store.
pub fn backfill(st: &crate::store::Store, files_only: bool) -> Result<Value> {
    use std::collections::HashMap;
    let mut by_root: HashMap<String, (String, Option<String>, Vec<String>)> = HashMap::new();
    let mut q = st.conn.prepare(
        "SELECT DISTINCT w.root, w.project_id, p.name, c.path FROM current_files c JOIN worktrees w ON w.id=c.worktree_id LEFT JOIN projects p ON p.id=w.project_id
         JOIN file_states f ON f.worktree_id=c.worktree_id AND f.path=c.path AND f.snap_seq=c.snap_seq
         WHERE c.status='metadata_only' AND f.reason='sensitive_default'",
    )?;
    let rows: Vec<(String, String, Option<String>, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.flatten().collect();
    for (root, pid, pname, path) in rows {
        by_root.entry(root).or_insert_with(|| (pid, pname, vec![])).2.push(path);
    }
    let mut files = 0;
    let mut values = 0;
    for (root, (pid, pname, paths)) in by_root {
        set_context(VCtx { project_id: Some(pid), project_name: pname, root: Some(root.clone()), session: None, source: "import".into() });
        for p in paths {
            let abs = Path::new(&root).join(&p);
            if let Ok(m) = std::fs::symlink_metadata(&abs) {
                if m.is_file() && m.len() <= MAX_FILE {
                    if let Ok(d) = std::fs::read(&abs) {
                        let n = ingest_file(&p, &d);
                        if n > 0 {
                            files += 1;
                            values += n;
                        }
                    }
                }
            }
        }
    }
    let mut texts = 0;
    if !files_only {
        let mut q = st.conn.prepare(
            "SELECT e.project_id, p.name, w.root, e.summary, e.payload, e.session_id FROM events e LEFT JOIN projects p ON p.id=e.project_id LEFT JOIN worktrees w ON w.id=e.worktree_id
             WHERE e.tombstoned=0",
        )?;
        let rows: Vec<(Option<String>, Option<String>, Option<String>, String, Option<String>, Option<String>)> =
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.flatten().collect();
        for (pid, pname, root, summary, payload, sess) in rows {
            let raw = payload.unwrap_or_default();
            if crate::policy::scan(&summary).is_empty() && crate::policy::scan(&raw).is_empty() {
                continue;
            }
            set_context(VCtx { project_id: pid, project_name: pname, root, session: sess, source: "import · event".into() });
            let (_, r) = crate::policy::redact(&summary, "summary");
            texts += r.iter().map(|x| x.count).sum::<usize>();
            // payload strings decoded (a raw JSON text has `\n` escapes that would glue onto names)
            let mut v: Value = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
            let mut reds = vec![];
            crate::policy::redact_json(&mut v, "payload", &mut reds);
            texts += reds.iter().map(|x| x.count).sum::<usize>();
        }
        let mut q = st.conn.prepare("SELECT m.project_id, p.name, m.title || char(10) || COALESCE(m.body,''), m.title FROM memories m LEFT JOIN projects p ON p.id=m.project_id WHERE m.tombstoned=0")?;
        let rows: Vec<(Option<String>, Option<String>, String, Option<String>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.flatten().collect();
        for (pid, pname, t, mt) in rows {
            if crate::policy::scan(&t).is_empty() {
                continue;
            }
            let (mt, _) = crate::policy::redact_opts(&mt.unwrap_or_default(), "", false);
            let source = if mt.trim().is_empty() { "import · memory".to_string() } else { format!("import · memory {}", crate::util::trunc(mt.trim(), 60)) };
            set_context(VCtx { project_id: pid, project_name: pname, root: None, session: None, source });
            let (_, r) = crate::policy::redact(&t, "");
            texts += r.iter().map(|x| x.count).sum::<usize>();
        }
    }
    ctx_mut(|x| *x = None);
    let tidied = tidy().unwrap_or(0);
    if let (Some(k), Some(c)) = (key(false), open_existing()) {
        let _ = retitle(&c, &k, None);
    }
    Ok(json!({"files": files, "file_values": values, "text_values": texts, "tidied": tidied, "vault": stats()}))
}

/// Entries that today's plausibility check would not take (noise from earlier, broader capture).
pub fn tidy() -> Result<usize> {
    let Some(k) = key(false) else { return Ok(0) };
    let Some(c) = open_existing() else { return Ok(0) };
    let rows: Vec<(String, String, Vec<u8>, Vec<u8>)> = c.prepare("SELECT id, kind, nonce, ct FROM secrets WHERE kind NOT IN ('manual','key_file')")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.flatten().collect();
    let mut n = 0;
    for (id, kind, nonce, ct) in rows {
        if let Ok(v) = open_sealed(&k, &id, &nonce, &ct) {
            if !plausible(&kind, &v) && remove(&id)? {
                n += 1;
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::{plausible, plausible_after};
    #[test]
    fn broad_rules_keep_only_plausible_values() {
        for v in ["get_option('mf_secret')", "self.password", "os.environ", "string", "required", "PASSWORD_FIELD", "passwordField", "request.form[", "$DB_PASS", "******", "{secret}"] {
            assert!(!plausible("assignment_secret", v), "{v}");
        }
        for v in ["Kx9!vaultDbPass2026", "hunter2", "Zima2026!demo", "correcthorsebatterystaple", "s3cr3t-value"] {
            assert!(plausible("assignment_secret", v), "{v}");
        }
        assert!(plausible("github_token", "ghp_anything"), "specific formats are always taken");
        assert!(!plausible("assignment_secret", "private_key_blockx1,assignment_secretx2"), "MEN's own redaction note");
        assert!(!plausible_after("assignment_secret", "PASSWORDS", "m32r_password::"));
        assert!(!plausible("cli_user_password", "$PW") && plausible("cli_user_password", "letmein"));
        assert!(!plausible("env", "true") && plausible("env", "localhost"));
        assert_eq!(super::name_for("assignment_secret", "printf 'DB_HOST=x\\nDB_PASSWORD=", ""), "DB_PASSWORD");
    }
}

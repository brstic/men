//! Inclusion policy and secret redaction. Applied before anything is persisted
//! (journal, spool, objects, FTS, exports, backups all receive only policy output).
use globset::{GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub metadata_only: Vec<String>,
    pub max_file_bytes: u64,
    pub export_dir: String,
    pub strict: bool,
    pub resume_budget: usize,
    pub delta_budget: usize,
    pub trigram: bool,
    pub follow_symlinks_outside: bool,
    pub share_with: Vec<String>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        ProjectConfig {
            include: vec![],
            exclude: vec![],
            metadata_only: vec![],
            max_file_bytes: 8 * 1024 * 1024,
            export_dir: "Memory".into(),
            strict: false,
            resume_budget: 1200,
            delta_budget: 250,
            trigram: true,
            follow_symlinks_outside: false,
            share_with: vec![],
        }
    }
}

impl ProjectConfig {
    /// DB config merged with optional `<root>/.men.json` (repo file wins; user-editable).
    pub fn load(db_json: &str, root: &Path) -> ProjectConfig {
        let mut base: serde_json::Value = serde_json::from_str(db_json).unwrap_or(serde_json::json!({}));
        if let Ok(s) = std::fs::read_to_string(root.join(".men.json")) {
            if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(&s) {
                if let serde_json::Value::Object(b) = &mut base {
                    for (k, v) in o {
                        b.insert(k, v);
                    }
                }
            }
        }
        serde_json::from_value(base).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Class {
    Include,
    MetadataOnly(&'static str),
    Exclude(&'static str),
}

const ALWAYS_EXCLUDE: &[&str] = &[".git", ".git/**", "**/.git", "**/.git/**", ".men-id", "**/.DS_Store", ".men-tmp*"];
const SENSITIVE: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/.env*",
    "**/*.env",
    "**/env.production",
    "**/env.local",
    "**/env.development",
    "**/env.staging",
    "**/.npmrc",
    "**/.yarnrc.yml",
    "**/kubeconfig",
    "**/.kube/**",
    "**/.docker/config.json",
    "**/.git-credentials",
    "**/.pgpass",
    "**/.my.cnf",
    "**/.htpasswd",
    "**/*.tfstate",
    "**/*.tfstate.backup",
    "**/service-account*.json",
    "**/service_account*.json",
    "**/secret.yml",
    "**/secret.yaml",
    "**/secret.json",
    "**/secret.toml",
    "**/secrets.toml",
    "**/secrets.ini",
    "**/secrets.env",
    "**/*.pem",
    "**/*.key",
    "**/*.p12",
    "**/*.pfx",
    "**/*.jks",
    "**/*.keystore",
    "**/id_rsa*",
    "**/id_ecdsa*",
    "**/id_ed25519*",
    "**/*.kdbx",
    "**/.netrc",
    "**/.pypirc",
    "**/credentials",
    "**/credentials.json",
    "**/credentials.*",
    "**/secrets.yml",
    "**/secrets.yaml",
    "**/secrets.json",
    "**/*.tfvars",
    "**/.aws/**",
    "**/.ssh/**",
    "**/.gnupg/**",
];
const SENSITIVE_ALLOW: &[&str] = &["**/.env.example", "**/.env.sample", "**/.env.template", "**/.env.dist"];

pub struct Policy {
    always: GlobSet,
    sensitive: GlobSet,
    sensitive_allow: GlobSet,
    user_exclude: GlobSet,
    user_meta: GlobSet,
    user_include: GlobSet,
    pub export_dir: String,
    pub max_file_bytes: u64,
    pub follow_symlinks_outside: bool,
}

fn set(pats: &[String]) -> GlobSet {
    let mut b = GlobSetBuilder::new();
    for p in pats {
        if let Ok(g) = globset::GlobBuilder::new(p).case_insensitive(true).build() {
            b.add(g);
        }
        if !p.contains('/') && !p.starts_with("**") {
            if let Ok(g) = globset::GlobBuilder::new(&format!("**/{p}")).case_insensitive(true).build() {
                b.add(g);
            }
        }
    }
    b.build().unwrap_or_else(|_| GlobSetBuilder::new().build().unwrap())
}

fn sset(p: &[&str]) -> GlobSet {
    set(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

impl Policy {
    pub fn new(cfg: &ProjectConfig) -> Policy {
        let mut ex = cfg.exclude.clone();
        let ed = cfg.export_dir.trim_matches('/').to_string();
        if !ed.is_empty() {
            ex.push(ed.clone());
            ex.push(format!("{ed}/**"));
        }
        Policy {
            always: sset(ALWAYS_EXCLUDE),
            sensitive: sset(SENSITIVE),
            sensitive_allow: sset(SENSITIVE_ALLOW),
            user_exclude: set(&ex),
            user_meta: set(&cfg.metadata_only),
            user_include: set(&cfg.include),
            export_dir: ed,
            max_file_bytes: cfg.max_file_bytes,
            follow_symlinks_outside: cfg.follow_symlinks_outside,
        }
    }

    /// Classify a repo-relative path (forward slashes).
    pub fn classify(&self, rel: &str) -> Class {
        if self.always.is_match(rel) {
            return Class::Exclude("men_internal_or_vcs");
        }
        if self.user_exclude.is_match(rel) {
            if rel == self.export_dir || rel.starts_with(&format!("{}/", self.export_dir)) {
                return Class::Exclude("men_export_dir");
            }
            return Class::Exclude("user_exclude");
        }
        if self.sensitive.is_match(rel) && !self.sensitive_allow.is_match(rel) && !self.user_include.is_match(rel) {
            return Class::MetadataOnly("sensitive_default");
        }
        if self.user_meta.is_match(rel) {
            return Class::MetadataOnly("user_metadata_only");
        }
        Class::Include
    }
}

pub struct Rule {
    pub name: &'static str,
    pub re: Regex,
    pub group: usize,
}

fn rules() -> &'static Vec<Rule> {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| {
        let mk = |name, re: &str, group| Rule { name, re: Regex::new(re).unwrap(), group };
        vec![
            mk("private_key_block", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?(-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)", 0),
            mk("men_test_secret", r"MEN_TEST_SECRET_[A-Za-z0-9_]+", 0),
            mk("aws_access_key", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b", 0),
            mk("github_token", r"\b(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})\b", 0),
            mk("anthropic_key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}", 0),
            mk("openai_key", r"\bsk-(proj-)?[A-Za-z0-9_\-]{32,}", 0),
            mk("slack_token", r"\bxox[abposr]-[A-Za-z0-9\-]{10,}", 0),
            mk("google_api_key", r"\bAIza[0-9A-Za-z_\-]{35}\b", 0),
            mk("stripe_key", r"\b[sr]k_live_[0-9a-zA-Z]{20,}\b", 0),
            mk("jwt", r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", 0),
            mk("npm_token", r"\bnpm_[A-Za-z0-9]{30,}", 0),
            // password may itself contain '@': take everything up to the last '@' of the authority
            mk("url_credentials", r"[a-zA-Z][a-zA-Z0-9+.\-]*://[^\s:/@]+:([^\s/]{3,})@", 1),
            mk("authorization_header", r#"(?i)\bauthorization\b["']?\s*[:=]\s*["']?(?:bearer|basic|token)\s+([A-Za-z0-9._~+/=\-]{8,})"#, 1),
            mk("bearer_token", r"(?i)\bbearer\s+([A-Za-z0-9._~+/=\-]{20,})", 1),
            mk("cli_user_password", r#"(?:\s-u|--user)\s+["']?[^\s:"']+:([^\s"']{3,})"#, 1),
            mk("cli_password_flag", r#"--password[=\s]+["']?([^\s"']{3,})"#, 1),
            mk("mysql_password_flag", r"\bmysql(?:dump|admin)?\b[^\n|;&]*?\s-p([^\s]{3,})", 1),
            // quoted values may contain spaces
            mk("assignment_secret_quoted", r#"(?i)[A-Za-z0-9_\-]*(password|passwd|secret|api[_-]?key|token|passphrase)[A-Za-z0-9_\-]*\s*[:=]\s*"([^"\n]{6,})""#, 2),
            mk("assignment_secret_quoted", r#"(?i)[A-Za-z0-9_\-]*(password|passwd|secret|api[_-]?key|token|passphrase)[A-Za-z0-9_\-]*\s*[:=]\s*'([^'\n]{6,})'"#, 2),
            // env-style names (DB_PASSWORD, AWS_SECRET_ACCESS_KEY, STRIPE_API_KEY): `_` is a word character,
            // so no \b around the keyword
            mk(
                "assignment_secret",
                r#"(?i)[A-Za-z0-9_\-]*(password|passwd|pwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|authtoken|client[_-]?secret|passphrase)[A-Za-z0-9_\-]*["']?\s*[:=]\s*["']?([^\s"',;]{6,})"#,
                2,
            ),
            mk("env_token", r#"\b[A-Z0-9_]*TOKEN[A-Z0-9_]*\s*=\s*["']?([^\s"',;]{8,})"#, 1),
            // secrets in prose: "the password for the staging admin is Winter2026!demo", "lozinka za bazu je x9#…".
            // The value must look like a secret (a digit or a symbol in it), so "the password is hashed" stays.
            mk(
                "prose_secret",
                r#"(?i)\b(?:password|passwd|passphrase|pass ?code|api ?key|secret|token|lozink[aeiu]|šifr[aeiu]|sifr[aeiu])\b(?:\s+(?:for|of|to|on|za|od|na)\s+[^\n,.;:]{1,40}?)?\s+(?:is|was|=|:|je|glasi)\s+["'`]?([^\s"'`,;]{3,}[0-9!@#$%^&*+=?_\-][^\s"'`,;]*|[0-9!@#$%^&*+=?_\-][^\s"'`,;]{5,})"#,
                1,
            ),
            // handed over without "is": "here is the token, remember it 9f3c…", "evo ti lozinka za ftp pX7…" (see `handed`)
            // a login pasted as it is: a line with ftp/ssh, then "user password" (see `login_password`)
            mk("login_paste", r#"(?is)\b(?:s?ftp|ssh|cpanel|ssh2)\b.{0,400}?\s[\w.\-@]{3,}\s+([A-Za-z0-9+=_.\-]*[~!#$%^&*?@][A-Za-z0-9~!#$%^&*?@+=_.\-]{4,})(?:\s|$)"#, 1),
            mk("handed_secret", r#"(?i)\b(?:token|lozink|šifr|sifr|password|passwd|api ?key|secret|credential|kredencijal|ključ|kljuc)\w*\b(?:[\s:*"'`(=]{1,8}|[^\n]{0,80}?[\s:"'`(])([A-Za-z0-9_\-+=!@#$%^&*~.]{12,})"#, 1),
        ]
    })
}

/// Is this word, on the same line as "token" / "lozinka", the secret itself? Only what looks random: letters
/// and digits mixed several times, not a hash named as one, a path, a version, a domain or a name in code.
fn handed(value: &str, before: &str) -> bool {
    let v = value.trim_end_matches(['.', ',', '!', '?']);
    let (mut turns, mut last) = (0, 0);
    for c in v.chars() {
        let k = if c.is_ascii_digit() { 1 } else if c.is_ascii_lowercase() { 2 } else if c.is_ascii_uppercase() { 3 } else { 4 };
        turns += (last != 0 && k != last) as usize;
        last = k;
    }
    let b = before.to_lowercase();
    // right after the word, or with words that hand it over; "… token … <some id>" in a text is not enough
    let gap = b.trim_start_matches(|c: char| c.is_alphanumeric() || c == ' ' && b.starts_with("api ")).trim_matches([' ', ':', '*', '"', '\'', '`', '(', '=', '\t']);
    let handing = ["evo", "zapamti", "sačuvaj", "sacuvaj", "remember", "uzmi", "ovo je", "this is", "use this"].iter().any(|w| b.contains(w))
        // "the password for ftp …": close by; further on the line it is about something else
        || (b.chars().count() <= 40 && [" za ", " for ", "here", "save", "store"].iter().any(|w| b.contains(w)));
    // the ID of a key ("ključ 9f3c11aa…, SHA-512 ok") is public
    let key_id = v.len() <= 16 && v.bytes().all(|c| c.is_ascii_hexdigit()) && ["ključ", "kljuc"].iter().any(|w| b.starts_with(w)) && !b.contains("zapamti") && !b.contains("evo");
    let file = v.rsplit_once('.').is_some_and(|(_, e)| ["md", "rs", "py", "js", "ts", "php", "json", "toml", "yaml", "yml", "txt", "html", "css", "ttf", "png", "pdf", "sh", "bin", "hex", "zip"].contains(&e));
    let odd = v.contains('=') || v.contains("..") || (v.contains('@') && v.contains('.')) || v.starts_with(['$', '-', '.', '~']) || v.get(4..5) == Some("-") && v[..4].bytes().all(|c| c.is_ascii_digit())
        || v.split_once('-').is_some_and(|(a, _)| a.len() <= 3 && a.chars().all(|c| c.is_ascii_uppercase()));
    if odd || key_id || file || !(gap.is_empty() || handing) {
        return false;
    }
    let named = ["commit", "sha", "hash", "md5", "checksum", "uuid", "session", "sesij", " id", "branch", "grana"].iter().any(|w| b.contains(w));
    let words = v.split(['-', '_', '.']).filter(|w| w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphabetic())).count();
    let v4 = v.len() == 36 && v.matches('-').count() == 4;
    v.len() >= 12 && v.chars().any(|c| c.is_ascii_digit()) && v.chars().any(|c| c.is_ascii_alphabetic()) && turns >= 5 && words < 2 && !named && !v4 && !v.contains("](")
}

/// A password as generators make them: small and capital letters, digits and a sign; not an address or a path.
fn login_password(v: &str) -> bool {
    let has = |f: fn(&char) -> bool| v.chars().any(|c| f(&c));
    let mail = v.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.'));
    (8..=64).contains(&v.len()) && !mail && has(char::is_ascii_lowercase) && has(char::is_ascii_uppercase) && has(char::is_ascii_digit) && !v.starts_with(['$', '-', '&', '#']) && !v.contains("&&")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Redaction {
    pub rule: String,
    pub count: usize,
    pub field: String,
}

/// Redact secrets in text. Returns (clean text, redactions). Values are never echoed.
/// While a vault context is set (hooks, scans, MCP, CLI) each value goes into the vault and the
/// placeholder carries its reference: `[REDACTED:<rule> V-…]`.
pub fn redact(text: &str, field: &str) -> (String, Vec<Redaction>) {
    redact_opts(text, field, true)
}

/// What the rules would catch, without storing anything (audits, checks).
pub fn scan(text: &str) -> Vec<Redaction> {
    redact_opts(text, "", false).1
}

pub fn redact_opts(text: &str, field: &str, capture: bool) -> (String, Vec<Redaction>) {
    let cap = capture && crate::vault::capturing();
    let mut out = text.to_string();
    let mut reds: Vec<Redaction> = vec![];
    if cap {
        let n = crate::vault::mask_known(&mut out);
        if n > 0 {
            reds.push(Redaction { rule: "vault".into(), count: n, field: field.into() });
        }
    }
    let mut hits: Vec<(String, crate::vault::Hit)> = vec![];
    for r in rules() {
        let mut count = 0;
        let mut res = String::with_capacity(out.len());
        let mut last = 0;
        for caps in r.re.captures_iter(&out) {
            let m = match caps.get(r.group) {
                Some(m) => m,
                None => continue,
            };
            // Don't re-redact our own placeholders.
            if m.as_str().starts_with("[REDACTED") {
                continue;
            }
            if r.name == "handed_secret" && !handed(m.as_str(), &out[caps.get(0).unwrap().start()..m.start()]) {
                continue;
            }
            if r.name == "login_paste" && !login_password(m.as_str()) {
                continue;
            }
            res.push_str(&out[last..m.start()]);
            match if cap && crate::vault::plausible_after(r.name, m.as_str(), &out[caps.get(0).unwrap().start()..m.start()]) { crate::vault::reference(m.as_str()) } else { None } {
                Some(id) => {
                    let m0 = caps.get(0).unwrap();
                    let after: String = out[m.end()..].chars().take(80).collect();
                    let name = crate::vault::name_for(r.name, &out[m0.start()..m.start()], &after);
                    res.push_str(&format!("[REDACTED:{} {id}]", r.name));
                    hits.push((id, crate::vault::Hit { rule: r.name.into(), value: m.as_str().to_string(), name, field: field.into() }));
                }
                None => res.push_str(&format!("[REDACTED:{}]", r.name)),
            }
            last = m.end();
            count += 1;
        }
        if count > 0 {
            res.push_str(&out[last..]);
            out = res;
            reds.push(Redaction { rule: r.name.into(), count, field: field.into() });
        }
    }
    if cap {
        crate::vault::store_hits(hits, &out);
    }
    (out, reds)
}

/// Redact every string inside a JSON value, recursively.
pub fn redact_json(v: &mut serde_json::Value, path: &str, reds: &mut Vec<Redaction>) {
    match v {
        serde_json::Value::String(s) => {
            let (c, r) = redact(s, path);
            if !r.is_empty() {
                *s = c;
                reds.extend(r);
            }
        }
        serde_json::Value::Array(a) => {
            for (i, x) in a.iter_mut().enumerate() {
                redact_json(x, &format!("{path}[{i}]"), reds);
            }
        }
        serde_json::Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                redact_json(x, &format!("{path}.{k}"), reds);
            }
        }
        _ => {}
    }
}

pub fn is_binary(data: &[u8]) -> bool {
    let n = data.len().min(8192);
    data[..n].contains(&0) || (n > 0 && std::str::from_utf8(&data[..n]).is_err() && looks_nontext(&data[..n]))
}

fn looks_nontext(d: &[u8]) -> bool {
    let bad = d.iter().filter(|&&b| b < 9 || (b > 13 && b < 32)).count();
    bad * 20 > d.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redacts_secrets_in_prose() {
        for t in ["the password for the staging admin is Winter2026!demo, don't write it", "lozinka za bazu je x9#Lq2zz", "my API key is abc123def456"] {
            let (c, r) = redact(t, "x");
            assert!(!r.is_empty() && c.contains("[REDACTED:prose_secret]"), "{t} -> {c}");
        }
        for t in ["the password is hashed with bcrypt", "the token is refreshed early", "lozinka je obavezna"] {
            assert!(redact(t, "x").1.is_empty(), "{t}");
        }
    }
    #[test]
    fn redacts_a_secret_that_is_just_handed_over() {
        for t in ["evo ti token, i zapamti ga u men 7c1f9e2b8a4d6035c9b1e7f2a8d40b63", "here is the api key for the relay k3J9-xQ27vLm81", "lozinka za ftp Tr4v8nik9Q!x", "token:\t9fA3kLm2Qz77"] {
            let (c, r) = redact(t, "x");
            assert!(!r.is_empty() && c.contains("[REDACTED"), "{t} -> {c}");
        }
        let (c, r) = redact("skini ih odavde:\n ftp.example.com\n/home/u1/public_html\n\n u1.deploy ~Qx#7Lm2Vt9k \nhvala", "x");
        assert!(r.len() == 1 && !c.contains("7Lm2") && c.contains("u1.deploy") && c.contains("hvala"), "{c}");
        for t in ["ssh root@10.0.0.5 and write to Ana.Maric2@example.com today", "scp over ssh: cp $HOME/A1b2#x file", "ftp upload of build #A12bcdef done, see PR"] {
            assert!(redact(t, "x").1.is_empty(), "{t} -> {}", redact(t, "x").0);
        }
        for t in [
            "the token check was added in commit 7c1f9e2b8a4d6035c9b1e7f2a8d40b63", "tokens are counted by est_tokens_v2_fast()", "secret rotation: see docs/2026-12-01-plan.md",
            "javni ključ, ID 4fa90b7cd2e81f36. Privatni deo", "build 2026-12-01 22:10, ključ 4fa90b7cd2e81f36, SHA-512 u redu", "'app_size': 0, 'key_id': '4fa90b7cd2e81f36'}",
            "moved the token check; copied for the release: tok3n-K8s-r3Port.md", "The secret store was cleaned up in this change and is now used for Q3-2026B-Kx9Lm",
            "the password field moved to user-settings-panel-2", "api key page: https://example.com/a1b2c3d4e5f6", "token budget 120000 for claude-opus-4-20250514", "šifra narudžbine je u mejlu",
        ] {
            assert!(redact(t, "x").1.is_empty(), "{t} -> {}", redact(t, "x").0);
        }
    }
    #[test]
    fn redacts_marker_and_keys() {
        let (c, r) = redact("token MEN_TEST_SECRET_abc123 and password = \"hunter2hunter2\"", "x");
        assert!(!c.contains("abc123"));
        assert!(!c.contains("hunter2hunter2"));
        assert_eq!(r.len(), 2);
    }
    #[test]
    fn classify() {
        let p = Policy::new(&ProjectConfig::default());
        assert_eq!(p.classify(".env"), Class::MetadataOnly("sensitive_default"));
        assert_eq!(p.classify("app/.env.example"), Class::Include);
        assert_eq!(p.classify("Memory/INDEX.md"), Class::Exclude("men_export_dir"));
        assert_eq!(p.classify("src/main.rs"), Class::Include);
        assert_eq!(p.classify("keys/server.pem"), Class::MetadataOnly("sensitive_default"));
    }
}

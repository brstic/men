//! Descriptive titles for vault entries: "PostgreSQL password · app@127.0.0.1/shop" instead of
//! `DB_PASSWORD`, "Caddy local CA root key" instead of `root.key`, "Bearer token · api.acme.com"
//! instead of `Authorization`.
//!
//! Built only from what is not secret: the variable / file name, the file path, the PEM header line,
//! the masked context line and identifier-like neighbours (HOST, PORT, DATABASE, USER, CONNECTION…)
//! from the same file or line. Never from the value itself.
use regex::Regex;
use std::sync::OnceLock;

/// Everything a title may be built from.
#[derive(Default)]
pub struct Desc<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub source: &'a str,
    pub context: &'a str,
    /// First line of a PEM value (`-----BEGIN EC PRIVATE KEY-----`), when known.
    pub pem_header: Option<&'a str>,
    /// Identifier-like variables next to this one (same file, or the same captured line).
    pub siblings: &'a [(String, String)],
}

/// Words that name a service / product, as they should be written.
const SERVICES: &[(&str, &str)] = &[
    ("aws", "AWS"), ("gcp", "GCP"), ("gcloud", "Google Cloud"), ("google", "Google"), ("gsc", "Google Search Console"), ("ga4", "Google Analytics"),
    ("gh", "GitHub"), ("github", "GitHub"), ("gitlab", "GitLab"), ("bitbucket", "Bitbucket"), ("openai", "OpenAI"), ("anthropic", "Anthropic"),
    ("claude", "Claude"), ("elevenlabs", "ElevenLabs"), ("stripe", "Stripe"), ("paypal", "PayPal"), ("twilio", "Twilio"), ("sendgrid", "SendGrid"),
    ("mailgun", "Mailgun"), ("postmark", "Postmark"), ("resend", "Resend"), ("smtp", "SMTP"), ("imap", "IMAP"), ("mail", "Mail"), ("redis", "Redis"),
    ("db", "Database"), ("database", "Database"), ("pg", "PostgreSQL"), ("postgres", "PostgreSQL"), ("postgresql", "PostgreSQL"), ("pgsql", "PostgreSQL"),
    ("mysql", "MySQL"), ("mariadb", "MariaDB"), ("mongo", "MongoDB"), ("mongodb", "MongoDB"), ("jwt", "JWT"), ("slack", "Slack"), ("discord", "Discord"),
    ("telegram", "Telegram"), ("sentry", "Sentry"), ("cloudflare", "Cloudflare"), ("cf", "Cloudflare"), ("firebase", "Firebase"), ("supabase", "Supabase"),
    ("vercel", "Vercel"), ("netlify", "Netlify"), ("heroku", "Heroku"), ("azure", "Azure"), ("s3", "S3"), ("npm", "npm"), ("docker", "Docker"),
    ("pusher", "Pusher"), ("algolia", "Algolia"), ("mapbox", "Mapbox"), ("ssh", "SSH"), ("sftp", "SFTP"), ("ftp", "FTP"), ("api", "API"), ("oauth", "OAuth"),
    ("wp", "WordPress"), ("wordpress", "WordPress"), ("woo", "WooCommerce"), ("shopify", "Shopify"), ("facebook", "Facebook"), ("fb", "Facebook"),
    ("meta", "Meta"), ("apple", "Apple"), ("hf", "Hugging Face"), ("huggingface", "Hugging Face"), ("replicate", "Replicate"), ("groq", "Groq"),
    ("mistral", "Mistral"), ("gemini", "Gemini"), ("deepseek", "DeepSeek"), ("pinecone", "Pinecone"), ("notion", "Notion"), ("linear", "Linear"),
    ("jira", "Jira"), ("atlassian", "Atlassian"), ("figma", "Figma"), ("cloudpanel", "CloudPanel"), ("caddy", "Caddy"), ("nginx", "nginx"),
    ("fw", "Firmware"), ("firmware", "Firmware"), ("tls", "TLS"), ("ssl", "SSL"), ("ca", "CA"), ("vpn", "VPN"), ("wifi", "Wi-Fi"), ("ldap", "LDAP"),
    ("sso", "SSO"), ("saml", "SAML"), ("oidc", "OIDC"), ("mfa", "MFA"), ("otp", "OTP"), ("totp", "TOTP"), ("hmac", "HMAC"), ("url", "URL"), ("uri", "URI"),
    ("dsn", "DSN"), ("id", "ID"), ("app", "App"), ("admin", "admin"),
];

/// Environment words: pulled out of a name into a qualifier ("· dev").
const ENVS: &[(&str, &str)] = &[
    ("dev", "dev"), ("develop", "dev"), ("development", "dev"), ("prod", "production"), ("production", "production"), ("live", "live"),
    ("staging", "staging"), ("stage", "staging"), ("test", "test"), ("testing", "test"), ("sandbox", "sandbox"), ("local", "local"), ("qa", "QA"),
];

/// Algorithms named in key file names / PEM headers.
const ALGOS: &[(&str, &str)] = &[("ed25519", "Ed25519"), ("rsa", "RSA"), ("ecdsa", "ECDSA"), ("ec", "EC"), ("dsa", "DSA"), ("p256", "P-256"), ("x25519", "X25519"), ("secp256k1", "secp256k1")];

/// Credential words at the end of a name, as they should read ("secret access key").
const CRED: &[(&str, &str)] = &[
    ("password", "password"), ("passwd", "password"), ("pass", "password"), ("pwd", "password"), ("pw", "password"), ("passphrase", "passphrase"),
    ("secret", "secret"), ("token", "token"), ("key", "key"), ("apikey", "API key"), ("pat", "personal access token"), ("pin", "PIN"),
];

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// The title for an entry. Never empty; at most ~100 characters.
pub fn describe(d: &Desc) -> String {
    // "file caddy/x.key", "file scan (reconcile) · .env.example", "import · event · summary"
    let path = if d.source.starts_with("file scan") {
        d.source.rsplit(" · ").next().filter(|s| s.contains('/') || s.contains('.'))
    } else {
        d.source.strip_prefix("file ").map(|p| p.split(" · ").next().unwrap_or(p))
    };
    let mut quals: Vec<String> = vec![];
    let main = match d.kind {
        "key_file" => key_file(d, path.unwrap_or(d.name), &mut quals),
        "url_credentials" => url_password(d, &mut quals),
        "authorization_header" | "bearer_token" => {
            if let Some(h) = host_in(d.context) {
                quals.push(h);
            }
            if d.kind == "authorization_header" && d.context.to_lowercase().contains("basic ") { "Basic auth credentials".into() } else { "Bearer token".into() }
        }
        "cli_user_password" => {
            let who = d.name.to_string();
            let tool = tool_in(d.context);
            if let Some(h) = host_in(d.context) {
                quals.push(if who.is_empty() || who == d.kind { h } else { format!("{who}@{h}") });
            } else if !who.is_empty() && who != d.kind {
                quals.push(who);
            }
            match tool {
                Some(t) => format!("{t} password"),
                None => "Password".into(),
            }
        }
        "mysql_password_flag" => {
            let user = flag_value(d.context, &["-u", "--user"]);
            let host = flag_value(d.context, &["-h", "--host"]);
            match (user, host) {
                (Some(u), Some(h)) => quals.push(format!("{u}@{h}")),
                (Some(u), None) => quals.push(format!("user {u}")),
                (None, Some(h)) => quals.push(h),
                _ => {}
            }
            "MySQL password".into()
        }
        "cli_password_flag" => match tool_in(d.context) {
            Some(t) => format!("{t} password"),
            None => "Password (--password)".into(),
        },
        "manual" => cap(d.name),
        "prose_secret" => {
            let n = strip_articles(d.name);
            if generic(&n) { from_place(d, &n, &mut quals) } else { cap(&n) }
        }
        k if is_specific_rule(k) => {
            // a specific format (ghp_…, AKIA…): the variable it was assigned to says more
            let var = var_before_ref(d.context);
            let base = rule_title(k);
            match var {
                Some(v) if !v.eq_ignore_ascii_case(k) => {
                    let t = variable(&v, d, &mut quals);
                    if t.to_lowercase().contains(&base.to_lowercase()) || base.is_empty() { t } else { format!("{base} ({v})") }
                }
                _ => base,
            }
        }
        _ => {
            // a named variable (env, assignment, env_token) — or, failing that, the rule's own name
            if d.name == d.kind || generic(d.name) {
                match var_before_ref(d.context).filter(|v| !generic(v)) {
                    Some(v) => variable(&v, d, &mut quals),
                    None => from_place(d, d.name, &mut quals),
                }
            } else {
                variable(d.name, d, &mut quals)
            }
        }
    };
    if let Some(p) = path {
        if let Some(q) = file_qualifier(p) {
            if !quals.contains(&q) {
                quals.push(q);
            }
        }
    }
    if let Some(pl) = place(d) {
        if !quals.contains(&pl) {
            quals.push(pl);
        }
    }
    let mut out = cap(main.trim());
    for q in quals.iter().filter(|q| !q.is_empty()) {
        if out.to_lowercase().contains(&q.to_lowercase()) {
            continue;
        }
        out.push_str(" · ");
        out.push_str(q);
    }
    trunc(&out, 100)
}

// ---------------------------------------------------------------- names

/// Words of an identifier: `DB_PASSWORD` → db, password; `stripeSecretKey` → stripe, secret, key.
fn words(name: &str) -> Vec<String> {
    let mut out = vec![];
    for part in name.split(|c: char| !c.is_alphanumeric()) {
        let mut cur = String::new();
        let chars: Vec<char> = part.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            let boundary = i > 0 && c.is_uppercase() && (chars[i - 1].is_lowercase() || chars.get(i + 1).is_some_and(|n| n.is_lowercase()) && chars[i - 1].is_uppercase());
            if boundary && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur.push(c);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

fn lookup(table: &[(&str, &'static str)], w: &str) -> Option<&'static str> {
    let l = w.to_lowercase();
    table.iter().find(|(k, _)| *k == l).map(|(_, v)| *v)
}

/// One word as it should read in a title.
fn word(w: &str) -> String {
    if let Some(s) = lookup(SERVICES, w) {
        return s.to_string();
    }
    if let Some(s) = lookup(ALGOS, w) {
        return s.to_string();
    }
    if let Some(s) = lookup(CRED, w) {
        return s.to_string();
    }
    // short all-caps words are acronyms (MFA, SMS); others read in lower case
    if w.len() <= 4 && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) && w.chars().any(|c| c.is_ascii_alphabetic()) && w.len() >= 2 {
        let l = w.to_lowercase();
        if ["user", "pass", "host", "port", "name", "file", "path", "site", "key", "url", "auth", "code"].contains(&l.as_str()) {
            return l;
        }
        return w.to_string();
    }
    w.to_lowercase()
}

/// A variable name → "ElevenLabs API key", with environment words moved to the qualifiers and
/// identifier neighbours (host, database, user) added.
fn variable(name: &str, d: &Desc, quals: &mut Vec<String>) -> String {
    let ws = words(name);
    let lower: Vec<String> = ws.iter().map(|w| w.to_lowercase()).collect();
    let mut parts: Vec<String> = vec![];
    let mut i = 0;
    while i < ws.len() {
        let l = &lower[i];
        if let Some(e) = lookup(ENVS, l) {
            if !quals.iter().any(|q| q == e) {
                quals.push(e.to_string());
            }
            i += 1;
            continue;
        }
        // two-word credential phrases read better joined
        let next = lower.get(i + 1).map(|s| s.as_str());
        let joined = match (l.as_str(), next) {
            ("api", Some("key")) => Some("API key"),
            ("access", Some("key")) => Some("access key"),
            ("secret", Some("key")) => Some("secret key"),
            ("private", Some("key")) => Some("private key"),
            ("public", Some("key")) => Some("public key"),
            ("client", Some("id")) => Some("client ID"),
            ("client", Some("secret")) => Some("client secret"),
            ("app", Some("key")) => Some("app key"),
            ("key", Some("id")) => Some("key ID"),
            ("user", Some("name")) => Some("username"),
            ("pass", Some("word")) => Some("password"),
            _ => None,
        };
        if let Some(j) = joined {
            parts.push(j.into());
            i += 2;
            continue;
        }
        parts.push(word(&ws[i]));
        i += 1;
    }
    if parts.is_empty() {
        return cap(name);
    }
    // a name made only of a credential word ("password", "token") says nothing on its own
    let mut main = parts.join(" ");
    // path-valued settings (GSC_KEY_FILE): say it is a path
    if matches!(lower.last().map(|s| s.as_str()), Some("file" | "path" | "dir")) && d.kind == "env" {
        main.push_str(" (path)");
    }
    // the database engine, from DB_CONNECTION / a postgres:// URL / the context
    let prefix: String = {
        let cut = lower.iter().rposition(|w| lookup(CRED, w).is_some() || matches!(w.as_str(), "host" | "user" | "username" | "port" | "name")).unwrap_or(lower.len());
        ws[..cut].iter().map(|w| w.to_uppercase()).collect::<Vec<_>>().join("_")
    };
    let sib = |suffixes: &[&str]| -> Option<String> {
        d.siblings.iter().find_map(|(k, v)| {
            let ku = k.to_uppercase();
            let rest = if prefix.is_empty() { Some(ku.as_str()) } else { ku.strip_prefix(&format!("{prefix}_")) };
            rest.filter(|r| suffixes.contains(r)).map(|_| v.clone()).filter(|v| identifier_like(v))
        })
    };
    if main.starts_with("Database") {
        let engine = sib(&["CONNECTION", "DRIVER", "ENGINE", "TYPE"])
            .and_then(|e| lookup(SERVICES, &e.to_lowercase()).map(|s| s.to_string()).or(match e.to_lowercase().as_str() {
                "sqlsrv" | "mssql" => Some("SQL Server".into()),
                "sqlite" => Some("SQLite".into()),
                _ => None,
            }))
            .or_else(|| engine_in(d.context));
        if let Some(e) = engine.filter(|e| e != "Database") {
            main = main.replacen("Database", &e, 1);
        }
    }
    let is_cred = lower.iter().any(|w| lookup(CRED, w).is_some());
    if is_cred {
        let user = sib(&["USER", "USERNAME", "LOGIN"]);
        let host = sib(&["HOST", "SERVER", "HOSTNAME", "ADDR", "ADDRESS"]);
        let db = sib(&["DATABASE", "NAME", "DB", "DBNAME", "SCHEMA"]);
        let mut at = match (user, host) {
            (Some(u), Some(h)) => format!("{u}@{h}"),
            (None, Some(h)) => h,
            (Some(u), None) => format!("user {u}"),
            _ => String::new(),
        };
        if let Some(db) = db {
            if at.is_empty() { at = format!("database {db}") } else { at = format!("{at}/{db}") }
        }
        if !at.is_empty() {
            quals.push(at);
        }
    }
    main
}

/// "token", "password", "secret", "Secrets", "Authorization" — names that say only "a credential".
fn generic(n: &str) -> bool {
    let l = n.trim().to_lowercase();
    l.is_empty()
        || ["token", "tokens", "password", "passwords", "pass", "pwd", "secret", "secrets", "key", "keys", "api key", "apikey", "authorization", "auth", "credentials", "credential", "lozinka", "sifra", "šifra", "kljuc", "ključ"]
            .contains(&l.as_str())
}

fn strip_articles(n: &str) -> String {
    let mut s = n.trim().to_string();
    for a in ["the ", "my ", "our ", "a ", "an ", "your ", "moja ", "moj ", "naša ", "nasa "] {
        if s.to_lowercase().starts_with(a) {
            s = s[a.len()..].to_string();
        }
    }
    s
}

/// Where a value was seen, when not in a file: "from a command", "from note “Auth design”".
fn place(d: &Desc) -> Option<String> {
    let src = d.source;
    if src.starts_with("file") || matches!(d.kind, "key_file" | "manual") || src.starts_with("men vault") {
        return None;
    }
    let tool = src.split(" · ").next().unwrap_or("");
    Some(if let Some(i) = src.find("memory") {
        match src[i + 6..].trim() {
            "" => "from a saved note".into(),
            t => format!("from note “{}”", trunc(t, 50)),
        }
    } else if src.starts_with("user prompt") {
        "from your message".into()
    } else if src.starts_with("Claude answer") {
        "from Claude's answer".into()
    } else if src.starts_with("saved by Claude") {
        "saved by Claude".into()
    } else if src.starts_with("import · event") {
        "from session history".into()
    } else if src.contains(" · call") {
        if tool == "Bash" { "from a command".into() } else { format!("from {tool} input") }
    } else if src.contains(" · output") {
        if tool == "Bash" { "from command output".into() } else { format!("from {tool} output") }
    } else {
        return None;
    })
}

/// A generic name: say which service / host it belongs to, from the context.
fn from_place(d: &Desc, n: &str, quals: &mut Vec<String>) -> String {
    let base = if n == d.kind { rule_title(d.kind) } else { cap(n) };
    if let Some(s) = service_in(d.context) {
        return format!("{s} {}", base.to_lowercase());
    }
    if let Some(h) = host_in(d.context) {
        quals.push(h);
        return base;
    }
    base
}

/// Title of a specific-format rule.
fn rule_title(rule: &str) -> String {
    match rule {
        "aws_access_key" => "AWS access key ID",
        "github_token" => "GitHub token",
        "anthropic_key" => "Anthropic API key",
        "openai_key" => "OpenAI API key",
        "slack_token" => "Slack token",
        "google_api_key" => "Google API key",
        "stripe_key" => "Stripe live key",
        "jwt" => "JWT",
        "npm_token" => "npm token",
        "private_key_block" => "Private key",
        "men_test_secret" => "MEN test secret",
        "env_token" => "Token",
        "prose_secret" => "Secret",
        "url_credentials" => "Password in a URL",
        "bearer_token" | "authorization_header" => "Bearer token",
        "cli_user_password" | "cli_password_flag" | "mysql_password_flag" => "Password",
        r if r.starts_with("assignment") => "Secret",
        r => return cap(&r.replace('_', " ")),
    }
    .to_string()
}

fn is_specific_rule(k: &str) -> bool {
    matches!(k, "aws_access_key" | "github_token" | "anthropic_key" | "openai_key" | "slack_token" | "google_api_key" | "stripe_key" | "jwt" | "npm_token" | "private_key_block" | "men_test_secret")
}

// ---------------------------------------------------------------- key files

fn key_file(d: &Desc, path: &str, quals: &mut Vec<String>) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let base = segs.last().copied().unwrap_or(d.name);
    let lpath = path.to_lowercase();
    let header = d.pem_header.unwrap_or("").to_uppercase();
    let stem = base.trim_end_matches(".pem").trim_end_matches(".key").trim_end_matches(".pub").trim_end_matches(".crt");
    let lstem = stem.to_lowercase();
    let public = header.contains("PUBLIC KEY") || base.ends_with(".pub") || words(stem).iter().any(|w| matches!(w.to_lowercase().as_str(), "public" | "pub"));
    let private = header.contains("PRIVATE KEY") || words(stem).iter().any(|w| matches!(w.to_lowercase().as_str(), "private" | "priv"));
    let cert = header.contains("CERTIFICATE") || base.ends_with(".crt");
    let mut algo = ALGOS.iter().find(|(k, _)| header.split(' ').any(|w| w.eq_ignore_ascii_case(k))).map(|(_, v)| *v);
    if header.contains("OPENSSH") && algo.is_none() {
        algo = Some("OpenSSH");
    }
    for w in words(stem) {
        if let Some(a) = lookup(ALGOS, &w) {
            algo = Some(a);
        }
    }
    let vis = if cert { "" } else if public { "public" } else if private || !header.is_empty() { "private" } else { "" };
    let caddy = lpath.contains("caddy");
    let pre = if caddy { "Caddy " } else { "" };
    // Caddy / ACME layouts: pki/authorities/<ca>/{root,intermediate}.key, certificates/<issuer>/<domain>/<domain>.key
    if let Some(i) = segs.iter().position(|s| *s == "authorities") {
        let ca = segs.get(i + 1).copied().unwrap_or("");
        let which = match lstem.as_str() {
            "root" => "root",
            "intermediate" => "intermediate",
            _ => stem,
        };
        let ca = if ca == "local" { "local CA".to_string() } else { format!("CA {ca}") };
        return format!("{pre}{ca} {which} key");
    }
    if segs.contains(&"certificates") || stem.contains('.') && stem.rsplit('.').next().is_some_and(|t| t.len() >= 2 && t.len() <= 10 && t.chars().all(|c| c.is_ascii_alphabetic())) {
        quals.push(stem.to_string());
        if let Some(i) = segs.iter().position(|s| *s == "certificates") {
            if segs.get(i + 1) == Some(&"local") {
                quals.push("local CA".into());
            }
        }
        return format!("{pre}TLS {}", if cert { "certificate" } else if vis.is_empty() { "key" } else { "private key" });
    }
    // SSH: id_rsa, id_ed25519, ~/.ssh/…
    if lstem.starts_with("id_") || lpath.contains(".ssh/") {
        let a = algo.map(|a| format!(" ({a})")).unwrap_or_default();
        return format!("SSH {} key{a}", if public { "public" } else { "private" });
    }
    // purpose from the file name, without the words that went elsewhere
    let mut purpose: Vec<String> = vec![];
    for w in words(stem) {
        let l = w.to_lowercase();
        if let Some(e) = lookup(ENVS, &l) {
            if !quals.iter().any(|q| q == e) {
                quals.push(e.into());
            }
            continue;
        }
        if lookup(ALGOS, &l).is_some() || matches!(l.as_str(), "public" | "pub" | "private" | "priv" | "key" | "keys" | "pem") {
            continue;
        }
        purpose.push(word(&w));
    }
    // an environment directory (keys/dev/…, prod/…)
    for s in &segs[..segs.len().saturating_sub(1)] {
        if let Some(e) = lookup(ENVS, s) {
            if !quals.iter().any(|q| q == e) {
                quals.push(e.into());
            }
        }
    }
    // a trailing number names one of several keys: "Support log key 1"
    let num = purpose.last().filter(|w| w.chars().all(|c| c.is_ascii_digit())).cloned();
    if num.is_some() {
        purpose.pop();
    }
    let signing = matches!(algo, Some("Ed25519" | "ECDSA" | "DSA" | "secp256k1"));
    let mut kind = if cert { "certificate".to_string() } else if signing { "signing key".to_string() } else { "key".to_string() };
    if let Some(n) = num {
        kind = format!("{kind} {n}");
    }
    let mut extra: Vec<&str> = vec![];
    if !vis.is_empty() {
        extra.push(vis);
    }
    if let Some(a) = algo {
        extra.push(a);
    }
    let extra = if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) };
    let purpose = purpose.join(" ");
    if purpose.is_empty() {
        return format!("{pre}{}{extra}", cap(&kind));
    }
    format!("{pre}{purpose} {kind}{extra}")
}

// ---------------------------------------------------------------- context

fn url_password(d: &Desc, quals: &mut Vec<String>) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let scheme = re(&R, r"([a-zA-Z][a-zA-Z0-9+.\-]*)://").captures(d.context).map(|c| c[1].to_lowercase());
    if d.name.contains('@') && d.name != d.kind {
        quals.push(d.name.to_string());
    }
    let svc = scheme.as_deref().map(|s| s.split('+').next().unwrap_or(s).to_string()).and_then(|s| match s.as_str() {
        "postgres" | "postgresql" => Some("PostgreSQL"),
        "mysql" | "mariadb" => Some("MySQL"),
        "mongodb" => Some("MongoDB"),
        "redis" | "rediss" => Some("Redis"),
        "amqp" | "amqps" => Some("RabbitMQ"),
        "ftp" | "ftps" => Some("FTP"),
        "sftp" | "ssh" => Some("SSH"),
        "smtp" | "smtps" => Some("SMTP"),
        "http" | "https" => Some("Site"),
        _ => None,
    });
    match svc {
        Some(s) => format!("{s} password"),
        None => "Password in a connection URL".into(),
    }
}

/// `NAME=[REDACTED:rule V-…]` / `"NAME": "[REDACTED…"` → NAME.
fn var_before_ref(ctx: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"([A-Za-z_][A-Za-z0-9_]{2,})["']?\s*[:=]\s*["']?\[REDACTED:"#).captures(ctx).map(|c| c[1].to_string())
}

/// A host from a URL or an `@host` in the context.
fn host_in(ctx: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    if let Some(c) = re(&R, r#"https?://(?:[^@/\s"'`]+@)?([A-Za-z0-9.\-]+\.[A-Za-z]{2,}|localhost|\d{1,3}(?:\.\d{1,3}){3})(?::\d+)?"#).captures(ctx) {
        return Some(c[1].to_string());
    }
    // a template URL in code: `${doorUrl}/api/me` → doorUrl
    re(&T, r"\$\{([A-Za-z_][A-Za-z0-9_]*(?:Url|URL|Host|HOST|Base|BASE)[A-Za-z0-9_]*)\}(/[A-Za-z0-9_/\-]*)?").captures(ctx).map(|c| format!("{}{}", &c[1], c.get(2).map(|m| m.as_str()).unwrap_or("")))
}

/// The command a password was given to (`docker login --password …` → Docker).
fn tool_in(ctx: &str) -> Option<String> {
    let first = ctx.split_whitespace().find(|w| !w.starts_with('$') && !w.contains('=') && *w != "sudo")?;
    let w = first.rsplit('/').next().unwrap_or(first).trim_matches(|c: char| !c.is_alphanumeric());
    if w.is_empty() {
        return None;
    }
    Some(lookup(SERVICES, w).map(|s| s.to_string()).unwrap_or_else(|| w.to_string()))
}

fn flag_value(ctx: &str, flags: &[&str]) -> Option<String> {
    let toks: Vec<&str> = ctx.split_whitespace().collect();
    for (i, t) in toks.iter().enumerate() {
        for f in flags {
            if t == f {
                return toks.get(i + 1).map(|v| v.trim_matches(|c| c == '"' || c == '\'').to_string()).filter(|v| identifier_like(v));
            }
            if f.len() == 2 {
                if let Some(v) = t.strip_prefix(f).filter(|v| !v.is_empty() && !v.starts_with('-')) {
                    return Some(v.to_string()).filter(|v| identifier_like(v));
                }
            }
        }
    }
    None
}

fn engine_in(ctx: &str) -> Option<String> {
    let l = ctx.to_lowercase();
    for (k, v) in [("pgsql", "PostgreSQL"), ("postgres", "PostgreSQL"), ("mysql", "MySQL"), ("mariadb", "MariaDB"), ("mongodb", "MongoDB"), ("sqlsrv", "SQL Server")] {
        if l.contains(k) {
            return Some(v.into());
        }
    }
    None
}

/// The first service word in the context (stripe, github, cloudflare…), not counting generic ones.
fn service_in(ctx: &str) -> Option<String> {
    for w in ctx.split(|c: char| !c.is_alphanumeric()) {
        let l = w.to_lowercase();
        if l.len() < 3 || ["api", "url", "uri", "app", "dsn", "admin", "key", "mail", "meta", "linear", "db", "database", "id", "ca", "tls", "ssl", "hmac", "jwt", "mfa", "otp", "fw"].contains(&l.as_str()) {
            continue;
        }
        if let Some(s) = lookup(SERVICES, &l) {
            return Some(s.to_string());
        }
    }
    None
}

/// Values that only name something (a host, a database, a user) — safe to show in a title.
pub fn identifier_like(v: &str) -> bool {
    let n = v.chars().count();
    (1..=64).contains(&n) && v.chars().all(|c| c.is_ascii_alphanumeric() || "._-@:/".contains(c)) && !v.starts_with("[REDACTED")
}

/// Identifier-like neighbours from a context line: `DB_HOST=127.0.0.1 DB_DATABASE=shop`.
pub fn siblings_in(ctx: &str) -> Vec<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"\b([A-Z][A-Z0-9_]*)=["']?([^\s"'\[]+)"#).captures_iter(ctx).map(|c| (c[1].to_string(), c[2].to_string())).filter(|(k, v)| is_identifier_name(k) && identifier_like(v)).collect()
}

/// Variable names whose values only name something (shown in titles).
pub fn is_identifier_name(k: &str) -> bool {
    let u = k.to_uppercase();
    let last = u.rsplit('_').next().unwrap_or(&u);
    matches!(last, "HOST" | "HOSTNAME" | "SERVER" | "ADDR" | "ADDRESS" | "PORT" | "DATABASE" | "DB" | "DBNAME" | "SCHEMA" | "USER" | "USERNAME" | "LOGIN" | "CONNECTION" | "DRIVER" | "ENGINE" | "SITE" | "DOMAIN" | "REGION" | "BUCKET")
        || u.ends_with("_NAME") && (u.starts_with("DB") || u.contains("DATABASE"))
}

/// `.env.example` → "example file", `.env.production` → "production", a test file → "test fixture".
fn file_qualifier(path: &str) -> Option<String> {
    let base = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let lp = path.to_lowercase();
    if base.contains(".example") || base.contains(".sample") || base.contains(".dist") || base.contains(".template") {
        return Some("example file".into());
    }
    if lp.contains("/tests/") || lp.starts_with("tests/") || lp.contains("/test/") || base.contains(".test.") || base.contains(".spec.") || base.starts_with("test_") {
        return Some("test fixture".into());
    }
    if let Some(rest) = base.strip_prefix(".env.") {
        if let Some(e) = lookup(ENVS, rest) {
            return Some(e.into());
        }
    }
    None
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(name: &str, kind: &str, source: &str, context: &str) -> String {
        describe(&Desc { name, kind, source, context, ..Default::default() })
    }
    #[test]
    fn env_names_read_as_services() {
        assert_eq!(t("ELEVENLABS_API_KEY", "env", "file .env", ""), "ElevenLabs API key");
        assert_eq!(t("AWS_SECRET_ACCESS_KEY", "assignment_secret", "file scan (reconcile) · .env.example", ""), "AWS secret access key · example file");
        assert_eq!(t("MFA_DEV_TOKEN_KEY", "env_token", "import · memory Adapter auth", ""), "MFA token key · dev · from note “Adapter auth”");
        assert_eq!(t("MFA_DEV_TOKEN_KEY", "env_token", "import · event · summary", ""), "MFA token key · dev · from session history");
        assert_eq!(t("GSC_KEY_FILE", "env", "file .env", ""), "Google Search Console key file (path)");
        assert_eq!(t("stripeSecretKey", "assignment_secret", "Edit · call", ""), "Stripe secret key · from Edit input");
        let sib = vec![("DB_CONNECTION".to_string(), "pgsql".to_string()), ("DB_HOST".into(), "127.0.0.1".into()), ("DB_DATABASE".into(), "shop".into()), ("DB_USERNAME".into(), "app".into())];
        assert_eq!(describe(&Desc { name: "DB_PASSWORD", kind: "env", source: "file .env", siblings: &sib, ..Default::default() }), "PostgreSQL password · app@127.0.0.1/shop");
        let ctx = "DB_CONNECTION=pgsql DB_HOST=127.0.0.1 DB_DATABASE=events_dev DB_PASSWORD=[REDACTED:assignment_secret V-1]";
        assert_eq!(describe(&Desc { name: "DB_PASSWORD", kind: "assignment_secret", source: "Bash · output", context: ctx, siblings: &siblings_in(ctx), ..Default::default() }), "PostgreSQL password · 127.0.0.1/events_dev · from command output");
    }
    #[test]
    fn key_files_say_what_they_are() {
        let k = |p: &str, h: Option<&str>| describe(&Desc { name: p.rsplit('/').next().unwrap(), kind: "key_file", source: &format!("file {p}"), pem_header: h, ..Default::default() });
        assert_eq!(k("caddy/data/caddy/pki/authorities/local/root.key", Some("-----BEGIN EC PRIVATE KEY-----")), "Caddy local CA root key");
        assert_eq!(k("caddy/data/caddy/certificates/local/1p.localhost/1p.localhost.key", None), "Caddy TLS key · 1p.localhost · local CA");
        assert_eq!(k("firmware/keys/prod/fw_prod_ed25519.pem", Some("-----BEGIN PRIVATE KEY-----")), "Firmware signing key (private, Ed25519) · production");
        assert_eq!(k("keys/support_log_dev_public.pem", Some("-----BEGIN PUBLIC KEY-----")), "Support log key (public) · dev");
        assert_eq!(k("firmware/keys/dev/sim_adapter.key", None), "Sim adapter key · dev");
        assert_eq!(k("keys/support_log_key_1_public.pem", None), "Support log key 1 (public)");
        assert_eq!(k("home/.ssh/id_ed25519", Some("-----BEGIN OPENSSH PRIVATE KEY-----")), "SSH private key (Ed25519)");
    }
    #[test]
    fn generic_names_get_a_place() {
        assert_eq!(t("Authorization", "authorization_header", "import · event · summary", r#"curl -H "Authorization: Bearer [REDACTED:authorization_header V-1]" https://api.acme.com/v1/me"#), "Bearer token · api.acme.com · from session history");
        assert_eq!(t("Authorization", "bearer_token", "file scan (bash_reconcile) · tests/e2e/12-members.test.ts", "fetch(`${doorUrl}/api/me`, { headers: { authorization: `Bearer [REDACTED:bearer_token V-1]"), "Bearer token · doorUrl/api/me · test fixture");
        assert_eq!(t("aws_access_key", "aws_access_key", "file scan · tests/e2e/x.test.ts", "'AWS_ACCESS_KEY_ID=[REDACTED:aws_access_key V-1]\\n"), "AWS access key ID · test fixture");
        assert_eq!(t("token", "prose_secret", "import · memory Firmware auth design", "the token is [REDACTED:prose_secret V-1]"), "Token · from note “Firmware auth design”");
        assert_eq!(t("root@db.acme.io", "url_credentials", "Bash · call", "psql postgres://root:[REDACTED:url_credentials V-1]@db.acme.io/app"), "PostgreSQL password · root@db.acme.io · from a command");
        assert_eq!(t("mysql -p", "mysql_password_flag", "Bash · call", "mysql -u shop -h 10.0.0.5 -p[REDACTED:mysql_password_flag V-1]"), "MySQL password · shop@10.0.0.5 · from a command");
        assert_eq!(t("the staging db password", "prose_secret", "user prompt", ""), "Staging db password · from your message");
        assert!(!t("DB_PASSWORD", "env", "file .env", "").is_empty());
    }
}

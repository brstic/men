//! Entities: the people, organizations, servers, devices, accounts and sites the work keeps coming
//! back to. Deterministic extraction (e-mail, "Name (mail)", IPv4, `ssh alias`, `alias (user@ip)`,
//! domains) runs over the journal and memories; LLM consolidation adds typed entities with summaries.
//! Each entity keeps its mentions (event/memory IDs), so "everything about X" is one lookup.
use anyhow::Result;
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::sync::OnceLock;

use crate::store::Store;
use crate::util::{new_id, now_ms};

pub const TYPES: &[&str] = &["person", "organization", "server", "device", "account", "site", "product", "place", "service", "contact"];

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub typ: String,
    pub name: String,
    pub attrs: Value,
}

pub fn norm(s: &str) -> String {
    s.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

const COMMON_DOMAINS: &[&str] = &[
    "github.com", "google.com", "anthropic.com", "claude.ai", "claude.com", "apple.com", "npmjs.com", "npmjs.org", "huggingface.co", "example.com",
    "example.org", "example.net", "localhost.com", "w3.org", "schema.org", "microsoft.com", "githubusercontent.com", "gstatic.com", "googleapis.com",
    "cloudflare.com", "stackoverflow.com", "wikipedia.org", "youtube.com", "mozilla.org", "python.org", "rust-lang.org", "crates.io", "docs.rs",
    "pypi.org", "golang.org", "nodejs.org", "readthedocs.io", "sentry.io", "jsdelivr.net", "unpkg.com", "fonts.googleapis.com", "instagram.com",
    "facebook.com", "twitter.com", "x.com", "linkedin.com", "icloud.com", "gmail.com", "outlook.com", "hotmail.com", "yahoo.com",
];

const NOISE_MAIL: &[&str] = &["noreply", "no-reply", "donotreply", "example", "test@", "user@", "e@example"];

/// Extract entity candidates from free text (prompts, Claude's answers, memories, commands).
pub fn extract(text: &str) -> Vec<Found> {
    static MAIL: OnceLock<Regex> = OnceLock::new();
    static NAMED_MAIL: OnceLock<Regex> = OnceLock::new();
    static IP: OnceLock<Regex> = OnceLock::new();
    static SSH: OnceLock<Regex> = OnceLock::new();
    static ALIAS_IP: OnceLock<Regex> = OnceLock::new();
    static DOMAIN: OnceLock<Regex> = OnceLock::new();
    let mut out: Vec<Found> = vec![];
    let mut push = |f: Found| match out.iter_mut().find(|x| x.typ == f.typ && norm(&x.name) == norm(&f.name)) {
        Some(x) => {
            if let (Some(o), Some(n)) = (x.attrs.as_object_mut(), f.attrs.as_object()) {
                for (k, v) in n {
                    o.entry(k.clone()).or_insert(v.clone());
                }
            }
        }
        None => out.push(f),
    };
    let mail_re = re(&MAIL, r"(?i)\b[a-z0-9][a-z0-9._%+-]*@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b");
    let named = re(&NAMED_MAIL, r"\b([A-ZČĆŠĐŽ][a-zčćšđž]{2,}(?: [A-ZČĆŠĐŽ][a-zčćšđž]{2,})?)\s*[(<]\s*([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})");
    let mut named_mails: Vec<String> = vec![];
    for c in named.captures_iter(text) {
        let (name, mail) = (c[1].to_string(), c[2].to_lowercase());
        if NOISE_MAIL.iter().any(|n| mail.contains(n)) {
            continue;
        }
        named_mails.push(mail.clone());
        push(Found { typ: "person".into(), name, attrs: json!({"email": mail}) });
    }
    for m in mail_re.find_iter(text) {
        let mail = m.as_str().to_lowercase();
        if NOISE_MAIL.iter().any(|n| mail.contains(n)) || named_mails.contains(&mail) || mail.ends_with(".invalid") {
            continue;
        }
        push(Found { typ: "contact".into(), name: mail.clone(), attrs: json!({"email": mail}) });
    }
    // `buildbox (builder@192.168.1.136` / `winbuild (192.168.1.110`
    let alias_ip = re(&ALIAS_IP, r"\b([A-Za-z][A-Za-z0-9_-]{2,})\s*\(\s*(?:([A-Za-z0-9._-]+)@)?((?:\d{1,3}\.){3}\d{1,3})");
    let mut aliased_ips: Vec<String> = vec![];
    for c in alias_ip.captures_iter(text) {
        let ip = c[3].to_string();
        if !valid_ip(&ip) {
            continue;
        }
        if generic_host(&c[1]) {
            // "on the server (192.168.0.123)" / "na serveru (…)": the address is the thing, not the word before it
            continue;
        }
        aliased_ips.push(ip.clone());
        let mut a = json!({"ip": ip});
        if let Some(u) = c.get(2) {
            a["user"] = json!(u.as_str());
        }
        push(Found { typ: "server".into(), name: c[1].to_string(), attrs: a });
    }
    let ip_re = re(&IP, r"(?:^|[^\w.])((?:\d{1,3}\.){3}\d{1,3})(?:[^\w.]|$)");
    for c in ip_re.captures_iter(text) {
        let ip = c[1].to_string();
        if !valid_ip(&ip) || aliased_ips.contains(&ip) || ip.starts_with("127.") || ip.starts_with("0.") || ip == "255.255.255.255" {
            continue;
        }
        push(Found { typ: "server".into(), name: ip.clone(), attrs: json!({"ip": ip}) });
    }
    // ssh aliases from commands: `ssh buildbox '…'`, `ssh -p 2222 root@host`
    let ssh = re(&SSH, r"\bssh\s+(?:-[A-Za-z]+(?:\s+[^\s-][^\s]*)?\s+)*(?:([A-Za-z0-9._-]+)@)?([A-Za-z0-9][A-Za-z0-9._-]{1,})");
    for c in ssh.captures_iter(text) {
        let host = c[2].to_string();
        if generic_host(&host) || matches!(host.as_str(), "keygen" | "add" | "copy" | "agent") || host.len() < 3 {
            continue;
        }
        if host.chars().next().map(|ch| ch.is_ascii_digit()).unwrap_or(false) && !valid_ip(&host) {
            continue;
        }
        let mut a = json!({"ssh": true});
        if let Some(u) = c.get(1) {
            a["user"] = json!(u.as_str());
        }
        push(Found { typ: "server".into(), name: host, attrs: a });
    }
    let dom = re(
        &DOMAIN,
        r"(?i)(?:^|[^\w@.-])((?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:com|net|org|io|app|dev|rs|me|co|ai|de|eu|info|shop|store|cloud|tech|site|ba|hr|si|uk|us|online|tools|systems))\b",
    );
    for c in dom.captures_iter(text) {
        let d = c[1].to_lowercase();
        // `.rs` / `.app` / `.py`-like TLDs collide with file names (`notify.rs`, `Studio.app`): only as a URL
        let tld = d.rsplit('.').next().unwrap_or("");
        if matches!(tld, "rs" | "app" | "me" | "so" | "md" | "sh" | "pl" | "ts" | "js" | "cc" | "ai" | "io" | "dev" | "tools" | "systems") {
            let m = c.get(1).unwrap();
            let before = &text[..m.start()];
            let url = before.ends_with("://") || before.ends_with("www.") || before.to_lowercase().ends_with("://www.");
            let named_site = d.split('.').count() >= 2 && ["sajt ", "sajt je ", "site ", "site is ", "website ", "website is ", "domen ", "domain ", "domain is ", "docs at ", "hosted at "].iter().any(|p| before.ends_with(p));
            if !(url || named_site) && !(tld != "rs" && tld != "app" && d.split('.').count() >= 3) {
                continue;
            }
        }
        let d = d.strip_prefix("www.").unwrap_or(&d).to_string();
        let labels: Vec<&str> = d.split('.').collect();
        if COMMON_DOMAINS.iter().any(|x| d == *x || d.ends_with(&format!(".{x}"))) || labels.len() < 2 || labels[labels.len() - 2].len() < 2 {
            continue;
        }
        push(Found { typ: "site".into(), name: d, attrs: json!({}) });
    }
    out
}

/// Words that stand before an address or after `ssh` without naming a machine (Serbian and English).
fn generic_host(h: &str) -> bool {
    let h = h.to_lowercase();
    h.starts_with("server") || h.starts_with("host") || h.starts_with("mašin") || h.starts_with("masin") || h.starts_with("računar") || h.starts_with("racunar") || h.starts_with("computer")
        || matches!(h.as_str(), "localhost" | "root" | "ubuntu" | "user" | "admin" | "remote" | "box" | "machine" | "the" | "into" | "na" | "adresa" | "address" | "ip" | "ipv4" | "lan" | "wifi" | "router" | "gateway" | "port" | "via" | "from" | "with" | "and" | "or" | "this" | "that" | "its")
}

fn valid_ip(ip: &str) -> bool {
    let parts: Vec<&str> = ip.split('.').collect();
    // x.y.0.0 / x.y.z.0 are networks or version numbers (Chrome 142.0.0.0), not hosts
    parts.len() == 4 && parts[3] != "0" && parts[3] != "255" && parts.iter().all(|p| p.len() <= 3 && p.parse::<u16>().map(|n| n <= 255).unwrap_or(false) && !(p.len() > 1 && p.starts_with('0')))
}

/// Insert or merge an entity; returns its id.
pub fn upsert(st: &Store, typ: &str, name: &str, attrs: &Value, summary: Option<&str>, aliases: &[String], origin: &str, at_ms: i64) -> Result<String> {
    let n = norm(name);
    let typ = if TYPES.contains(&typ) { typ } else { "contact" };
    // an alias of an existing entity of the same type resolves to it
    let existing: Option<(String, String, String, String)> = st
        .conn
        .query_row("SELECT id, attrs, aliases, summary FROM entities WHERE type=?1 AND norm=?2", params![typ, n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?
        .or_else(|| {
            st.conn
                .query_row(
                    "SELECT e.id, e.attrs, e.aliases, e.summary FROM entities e, json_each(e.aliases) a WHERE e.type=?1 AND lower(a.value)=?2 LIMIT 1",
                    params![typ, n],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .ok()
                .flatten()
        });
    // a deterministic guess of another type (`server buildbox`) is the same thing a typed source now
    // names (`device buildbox`): retype it instead of keeping two cards
    let existing = match existing {
        Some(e) => Some(e),
        None if origin != "auto" => {
            let other: Option<(String, String, String, String)> = st
                .conn
                .query_row("SELECT id, attrs, aliases, summary FROM entities WHERE norm=?1 AND origin='auto' AND tombstoned=0 ORDER BY mentions DESC LIMIT 1", params![n], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            if let Some(o) = &other {
                st.conn.execute("UPDATE entities SET type=?2, origin=?3 WHERE id=?1", params![o.0, typ, origin])?;
            }
            other
        }
        // a deterministic guess about something a typed source already described (`device buildbox`)
        // is a new mention of that, not a second card
        None => st
            .conn
            .query_row("SELECT id, attrs, aliases, summary FROM entities WHERE norm=?1 AND origin<>'auto' AND tombstoned=0 ORDER BY mentions DESC LIMIT 1", params![n], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?,
    };
    match existing {
        Some((id, a0, al0, s0)) => {
            let mut a: Value = serde_json::from_str(&a0).unwrap_or(json!({}));
            if let (Some(o), Some(n)) = (a.as_object_mut(), attrs.as_object()) {
                for (k, v) in n {
                    o.insert(k.clone(), v.clone());
                }
            }
            let mut al: Vec<String> = serde_json::from_str(&al0).unwrap_or_default();
            for x in aliases {
                if !x.trim().is_empty() && norm(x) != n && !al.iter().any(|y| norm(y) == norm(x)) {
                    al.push(x.trim().to_string());
                }
            }
            let summary = match summary {
                Some(s) if !s.trim().is_empty() && (s0.is_empty() || origin != "auto") => s.to_string(),
                _ => s0,
            };
            st.conn.execute(
                "UPDATE entities SET attrs=?2, aliases=?3, summary=?4, last_seen_ms=MAX(last_seen_ms,?5), updated_ms=?6,
                   origin=CASE WHEN origin='auto' THEN ?7 ELSE origin END WHERE id=?1",
                params![id, a.to_string(), serde_json::to_string(&al)?, summary, at_ms, now_ms(), origin],
            )?;
            Ok(id)
        }
        None => {
            let id = new_id("ENT");
            st.conn.execute(
                "INSERT INTO entities(id,type,name,norm,aliases,summary,attrs,scope,created_ms,updated_ms,last_seen_ms,mentions,origin) VALUES(?,?,?,?,?,?,?,'personal',?,?,?,0,?)",
                params![id, typ, name.trim(), n, serde_json::to_string(aliases)?, summary.unwrap_or(""), attrs.to_string(), now_ms(), now_ms(), at_ms, origin],
            )?;
            Ok(id)
        }
    }
}

pub fn mention(st: &Store, entity: &str, rf: &str, ref_kind: &str, project: Option<&str>, at_ms: i64) -> Result<()> {
    let n = st.conn.execute("INSERT OR IGNORE INTO entity_mentions(entity_id, ref, ref_kind, project_id, at_ms) VALUES(?,?,?,?,?)", params![entity, rf, ref_kind, project, at_ms])?;
    if n > 0 {
        st.conn.execute("UPDATE entities SET mentions=mentions+1, last_seen_ms=MAX(last_seen_ms,?2) WHERE id=?1", params![entity, at_ms])?;
    }
    Ok(())
}

/// Incremental pass over new events and memories (cursors in `meta`). Returns entities touched.
pub fn scan(st: &mut Store, max: usize) -> Result<usize> {
    let ev_cur: i64 = st.meta_get("ent_seq")?.and_then(|v| v.parse().ok()).unwrap_or(0);
    let mem_cur: i64 = st.meta_get("ent_rid")?.and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut touched = 0usize;
    let rows: Vec<(i64, String, String, Option<String>, i64, Option<String>)> = {
        let mut s = st.conn.prepare(
            "SELECT seq, id, kind, project_id, observed_ms, CASE WHEN kind IN ('tool_ok','tool_fail') THEN json_extract(payload,'$.command') ELSE summary END
             FROM events WHERE seq>? AND tombstoned=0 AND kind IN ('user_prompt','assistant_message','tool_ok','tool_fail','checkpoint') ORDER BY seq LIMIT ?",
        )?;
        let v = s.query_map(params![ev_cur, max as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.flatten().collect();
        v
    };
    let tx_guard = st.conn.unchecked_transaction()?;
    let mut last = ev_cur;
    for (seq, id, kind, proj, ms, text) in &rows {
        last = *seq;
        let Some(t) = text else { continue };
        if kind == "user_prompt" && crate::util::is_synthetic_prompt(t) {
            continue;
        }
        for f in extract(t) {
            let eid = upsert(st, &f.typ, &f.name, &f.attrs, None, &[], "auto", *ms)?;
            mention(st, &eid, id, &format!("event:{kind}"), proj.as_deref(), *ms)?;
            touched += 1;
        }
    }
    let mrows: Vec<(i64, String, Option<String>, i64, String)> = {
        let mut s = st.conn.prepare("SELECT rid, id, project_id, created_ms, title || char(10) || body || char(10) || COALESCE(rationale,'') FROM memories WHERE rid>? AND tombstoned=0 ORDER BY rid LIMIT ?")?;
        let v = s.query_map(params![mem_cur, max as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.flatten().collect();
        v
    };
    let mut mlast = mem_cur;
    for (rid, id, proj, ms, text) in &mrows {
        mlast = *rid;
        for f in extract(text) {
            let eid = upsert(st, &f.typ, &f.name, &f.attrs, None, &[], "auto", *ms)?;
            mention(st, &eid, id, "memory", proj.as_deref(), *ms)?;
            touched += 1;
        }
        // LLM/user-named entities mentioned by name in a memory
        link_known_names(st, id, "memory", proj.as_deref(), *ms, text)?;
    }
    st.conn.execute("INSERT INTO meta(k,v) VALUES('ent_seq',?) ON CONFLICT(k) DO UPDATE SET v=excluded.v", [last.to_string()])?;
    st.conn.execute("INSERT INTO meta(k,v) VALUES('ent_rid',?) ON CONFLICT(k) DO UPDATE SET v=excluded.v", [mlast.to_string()])?;
    tx_guard.commit()?;
    Ok(touched)
}

/// Named entities (people, organizations, devices…) recorded by the LLM or the user are linked to
/// later text that names them, so their cards keep growing without another LLM call.
fn link_known_names(st: &Store, rf: &str, ref_kind: &str, proj: Option<&str>, ms: i64, text: &str) -> Result<()> {
    let lt = text.to_lowercase();
    for (eid, names) in known_names(st)? {
        if names.iter().any(|n| word_in(&lt, n)) {
            mention(st, &eid, rf, ref_kind, proj, ms)?;
        }
    }
    Ok(())
}

fn known_names(st: &Store) -> Result<Vec<(String, Vec<String>)>> {
    let mut s = st.conn.prepare_cached("SELECT id, name, aliases FROM entities WHERE tombstoned=0 AND origin<>'auto' AND length(name)>=3")?;
    let v = s
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
        .flatten()
        .map(|(id, n, a)| {
            let mut names = vec![n.to_lowercase()];
            names.extend(serde_json::from_str::<Vec<String>>(&a).unwrap_or_default().into_iter().map(|x| x.to_lowercase()).filter(|x| x.chars().count() >= 3));
            (id, names)
        })
        .collect();
    Ok(v)
}

/// `needle` occurs in `hay` as a whole word (both already lowercase).
pub fn word_in(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(p) = hay[from..].find(needle) {
        let s = from + p;
        let e = s + needle.len();
        let before = hay[..s].chars().last().map(|c| !c.is_alphanumeric()).unwrap_or(true);
        let after = hay[e..].chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true);
        if before && after {
            return true;
        }
        from = e;
    }
    false
}

/// A person's first name as written in a sentence, Serbian cases included ("Marko", "Marka", "Markov",
/// "Markovog", "Marku"; "Jelena", "Jelenin", "Jeleni"), never a longer unrelated word ("Markdown").
pub fn first_name_in(hay_lower: &str, first: &str) -> bool {
    let f = first.to_lowercase();
    if f.chars().count() < 3 {
        return false;
    }
    if word_in(hay_lower, &f) {
        return true;
    }
    let stem: String = if f.ends_with(['o', 'a', 'e']) { f.chars().take(f.chars().count() - 1).collect() } else { f.clone() };
    const ENDINGS: &[&str] = &["a", "u", "om", "e", "o", "ov", "ova", "ovo", "ovog", "ovom", "ovu", "ove", "ovi", "in", "ina", "ino", "inog", "inom", "inu", "ine", "ini", "i", "ama"];
    hay_lower.split(|c: char| !c.is_alphanumeric()).any(|w| w.strip_prefix(stem.as_str()).map(|rest| ENDINGS.contains(&rest)).unwrap_or(false))
}

/// Entities named in `text` (prompt trigger): known by name/alias, mentioned at least twice, recorded
/// deliberately or named in a memory. People also by their first name when only one person has it.
/// Most relevant first.
pub fn named_in(st: &Store, text: &str, limit: usize) -> Result<Vec<String>> {
    let lt = text.to_lowercase();
    let mut s = st.conn.prepare_cached(
        "SELECT id, name, aliases, type FROM entities e WHERE tombstoned=0 AND pinned>=0 AND length(name)>=3
           AND (mentions>=2 OR origin<>'auto' OR pinned=1 OR EXISTS(SELECT 1 FROM entity_mentions m WHERE m.entity_id=e.id AND m.ref_kind='memory'))
         ORDER BY pinned DESC, mentions DESC LIMIT 2000",
    )?;
    let rows: Vec<(String, String, String, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.flatten().collect();
    let first = |n: &str| n.split_whitespace().next().unwrap_or("").to_lowercase();
    let mut out = vec![];
    for r in &rows {
        let mut names = vec![r.1.to_lowercase()];
        names.extend(serde_json::from_str::<Vec<String>>(&r.2).unwrap_or_default().into_iter().map(|x| x.to_lowercase()));
        let by_name = names.iter().any(|n| n.chars().count() >= 3 && word_in(&lt, n));
        let by_first = !by_name
            && r.3 == "person"
            && r.1.split_whitespace().count() >= 2
            && first_name_in(&lt, &first(&r.1))
            && rows.iter().filter(|o| o.3 == "person" && first(&o.1) == first(&r.1)).count() == 1;
        if by_name || by_first {
            out.push(r.0.clone());
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

/// Everything known about one entity: identity, attributes, linked knowledge, where and when it came up.
pub fn card(st: &Store, id_or_name: &str) -> Result<Option<Value>> {
    let n = norm(id_or_name);
    let row: Option<(String, String, String, String, String, String, i64, i64, i64, String, i64)> = st
        .conn
        .query_row(
            "SELECT id, type, name, aliases, summary, attrs, created_ms, last_seen_ms, mentions, origin, pinned FROM entities
             WHERE tombstoned=0 AND (id=?1 OR norm=?2 OR EXISTS(SELECT 1 FROM json_each(aliases) a WHERE lower(a.value)=?2))
             ORDER BY (id=?1) DESC, mentions DESC LIMIT 1",
            params![id_or_name, n],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
        )
        .optional()?;
    // a person asked for by one part of the name ("Marko", "Petrović") when exactly one person has it
    let row = match row {
        Some(r) => Some(r),
        None if !n.contains(' ') && n.chars().count() >= 3 => {
            let ids: Vec<String> = st
                .conn
                .prepare("SELECT id, norm FROM entities WHERE tombstoned=0 AND type='person'")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .flatten()
                .filter(|(_, nm)| nm.split_whitespace().any(|w| w == n || first_name_in(&n, w)))
                .map(|x| x.0)
                .collect();
            if ids.len() == 1 {
                return card(st, &ids[0]);
            }
            None
        }
        None => None,
    };
    let Some((id, typ, name, aliases, summary, attrs, created, last, mentions, origin, pinned)) = row else { return Ok(None) };
    let mut mems = vec![];
    {
        let mut s = st.conn.prepare(
            "SELECT m.id, m.key, m.kind, m.title, m.status, m.created_ms, p.name, m.project_id FROM entity_mentions em JOIN memories m ON m.id=em.ref
             LEFT JOIN projects p ON p.id=m.project_id WHERE em.entity_id=? AND m.tombstoned=0 AND m.status IN ('active','proposed') ORDER BY m.created_ms DESC LIMIT 12",
        )?;
        for r in s.query_map([&id], |r| Ok(json!({"id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "title": r.get::<_, String>(3)?, "status": r.get::<_, String>(4)?, "created_ms": r.get::<_, i64>(5)?, "project": r.get::<_, Option<String>>(6)?, "project_id": r.get::<_, Option<String>>(7)?})))?.flatten() {
            mems.push(r);
        }
    }
    let mut recent = vec![];
    {
        let mut s = st.conn.prepare(
            "SELECT e.id, e.kind, substr(e.summary,1,240), e.observed_ms, p.name, e.project_id FROM entity_mentions em JOIN events e ON e.id=em.ref LEFT JOIN projects p ON p.id=e.project_id
             WHERE em.entity_id=? AND e.tombstoned=0 AND e.kind IN ('user_prompt','assistant_message','checkpoint') ORDER BY e.observed_ms DESC LIMIT 8",
        )?;
        for r in s.query_map([&id], |r| Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?, "at_ms": r.get::<_, i64>(3)?, "project": r.get::<_, Option<String>>(4)?, "project_id": r.get::<_, Option<String>>(5)?})))?.flatten() {
            recent.push(r);
        }
    }
    let projects: Vec<Value> = {
        let mut s = st.conn.prepare("SELECT p.id, p.name, COUNT(*) n, MAX(em.at_ms) FROM entity_mentions em JOIN projects p ON p.id=em.project_id WHERE em.entity_id=? GROUP BY p.id ORDER BY n DESC LIMIT 8")?;
        let v = s.query_map([&id], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "mentions": r.get::<_, i64>(2)?, "last_ms": r.get::<_, i64>(3)?})))?.flatten().collect();
        v
    };
    Ok(Some(json!({
        "id": id, "type": typ, "name": name, "aliases": serde_json::from_str::<Value>(&aliases).unwrap_or(json!([])),
        "summary": summary, "attrs": serde_json::from_str::<Value>(&attrs).unwrap_or(json!({})),
        "created_ms": created, "last_seen_ms": last, "mentions": mentions, "origin": origin, "pinned": pinned == 1,
        "memories": mems, "recent": recent, "projects": projects,
    })))
}

/// One line for context injection.
pub fn card_line(c: &Value) -> String {
    let mut parts: Vec<String> = vec![];
    if let Some(s) = c["summary"].as_str().filter(|s| !s.is_empty()) {
        parts.push(crate::util::one_line(s, 160));
    }
    if let Some(o) = c["attrs"].as_object() {
        let a: Vec<String> = o.iter().filter(|(k, _)| *k != "ssh").map(|(k, v)| format!("{k}: {}", v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string()))).take(4).collect();
        if !a.is_empty() {
            parts.push(a.join(", "));
        }
    }
    if let Some(m) = c["memories"].as_array().and_then(|m| m.first()) {
        parts.push(format!("related: {} “{}”", m["key"].as_str().unwrap_or(""), crate::util::one_line(m["title"].as_str().unwrap_or(""), 90)));
    }
    let last = c["last_seen_ms"].as_i64().map(crate::util::date_of).unwrap_or_default();
    format!(" - {} ({}) — {} [last seen: {last}, mentioned {}×]", c["name"].as_str().unwrap_or(""), c["type"].as_str().unwrap_or(""), parts.join(" · "), c["mentions"])
}

pub fn list(st: &Store, typ: Option<&str>, q: Option<&str>, limit: usize) -> Result<Vec<Value>> {
    let mut s = st.conn.prepare(
        "SELECT id, type, name, aliases, summary, attrs, mentions, last_seen_ms, origin, pinned FROM entities
         WHERE tombstoned=0 AND pinned>=0 AND (?1 IS NULL OR type=?1) AND (?2 IS NULL OR norm LIKE '%'||lower(?2)||'%' OR lower(summary) LIKE '%'||lower(?2)||'%' OR lower(aliases) LIKE '%'||lower(?2)||'%')
           AND (mentions>=2 OR origin<>'auto' OR pinned=1)
         ORDER BY pinned DESC, (origin<>'auto') DESC, mentions DESC, last_seen_ms DESC LIMIT ?3",
    )?;
    let v = s
        .query_map(params![typ, q, limit as i64], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "type": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?,
                "aliases": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(json!([])), "summary": r.get::<_, String>(4)?,
                "attrs": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(json!({})), "mentions": r.get::<_, i64>(6)?,
                "last_seen_ms": r.get::<_, i64>(7)?, "origin": r.get::<_, String>(8)?, "pinned": r.get::<_, i64>(9)? == 1}))
        })?
        .flatten()
        .collect();
    Ok(v)
}


/// Question words that name nothing (Serbian and English).
const STOP: &[&str] = &[
    "koji", "koja", "koje", "kako", "gde", "šta", "sta", "zašto", "zasto", "kada", "ima", "nam", "smo", "pravi", "radi", "the", "who", "what", "where", "which", "how",
    "why", "when", "does", "makes", "are", "our", "has", "have", "and", "for", "with",
];

/// Entities for a free-text question ("ko pravi kablove" / "who makes the cables", "laptop for the windows build"): words of the
/// question against name/summary/aliases/attrs, plus meaning (entity vectors) when available.
pub fn search(st: &Store, q: &str, limit: usize) -> Result<Vec<Value>> {
    let mut score: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
    let words: Vec<String> = q
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '.' && c != '@' && c != '-')
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(w))
        .map(|w| w.chars().take(5).collect())
        .collect();
    {
        let mut s = st.conn.prepare_cached(
            "SELECT id, lower(name), lower(name||' '||summary||' '||aliases||' '||attrs) FROM entities WHERE tombstoned=0 AND pinned>=0 AND (mentions>=2 OR origin<>'auto' OR pinned=1)",
        )?;
        for r in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?.flatten() {
            let mut sc = 0.0;
            for w in &words {
                if r.1.contains(w.as_str()) {
                    sc += 2.0;
                } else if r.2.contains(w.as_str()) {
                    sc += 1.0;
                }
            }
            if sc > 0.0 {
                score.insert(r.0, sc);
            }
        }
    }
    if let Some(v) = crate::embed::query_vec(&st.home, q, crate::embed::mode()) {
        for (rf, _k, cos) in crate::embed::nearest(st, &v, &[], &["entity"], 8).unwrap_or_default() {
            if cos >= 0.42 {
                *score.entry(rf).or_insert(0.0) += cos * 3.0;
            }
        }
    }
    let mut ids: Vec<(String, f32)> = score.into_iter().filter(|(_, s)| *s >= 1.0).collect();
    ids.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![];
    for (id, _) in ids.into_iter().take(limit) {
        if let Some(c) = card(st, &id)? {
            out.push(json!({"id": c["id"], "type": c["type"], "name": c["name"], "summary": c["summary"], "attrs": c["attrs"], "aliases": c["aliases"], "mentions": c["mentions"], "last_seen_ms": c["last_seen_ms"]}));
        }
    }
    Ok(out)
}

/// A deterministic guess (`server buildbox`) and a typed record of the same name (`device buildbox`)
/// found before the two learned of each other: fold the guess into the record.
pub fn merge_dupes(st: &Store) -> Result<usize> {
    let pairs: Vec<(String, String)> = st
        .conn
        .prepare("SELECT a.id, b.id FROM entities a JOIN entities b ON a.norm=b.norm AND a.id<>b.id WHERE a.origin='auto' AND b.origin<>'auto' AND a.tombstoned=0 AND b.tombstoned=0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();
    for (auto, keep) in &pairs {
        st.conn.execute("INSERT OR IGNORE INTO entity_mentions(entity_id, ref, ref_kind, project_id, at_ms) SELECT ?2, ref, ref_kind, project_id, at_ms FROM entity_mentions WHERE entity_id=?1", params![auto, keep])?;
        st.conn.execute("DELETE FROM entity_mentions WHERE entity_id=?1", params![auto])?;
        st.conn.execute(
            "UPDATE entities SET mentions=(SELECT COUNT(*) FROM entity_mentions WHERE entity_id=?1), last_seen_ms=MAX(last_seen_ms,(SELECT last_seen_ms FROM entities WHERE id=?2)),
               attrs=json_patch((SELECT attrs FROM entities WHERE id=?2), attrs) WHERE id=?1",
            params![keep, auto],
        )?;
        st.conn.execute("UPDATE entities SET tombstoned=1, norm='[merged]:'||id WHERE id=?1", params![auto])?;
        st.conn.execute("DELETE FROM vectors WHERE ref=?1", params![auto])?;
    }
    Ok(pairs.len())
}

#[cfg(test)]
mod first_name_tests {
    #[test]
    fn serbian_cases_but_not_other_words() {
        for t in ["what is marko's e-mail", "pitaj marka", "markov mejl", "javi marku", "sa markom"] {
            assert!(super::first_name_in(t, "Marko"), "{t}");
        }
        for t in ["markdown file", "the market", "markovic"] {
            assert!(!super::first_name_in(t, "Marko"), "{t}");
        }
        assert!(super::first_name_in("jelenin broj", "Jelena"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_people_servers_sites() {
        let f = extract("Gloria (sales@pcbfab-demo.com) i Molly <molly@cablemaker-demo.com>; ssh buildbox 'dir'; buildbox (builder@192.168.1.136), Cloud VPS 203.0.113.50, sajt www.flashworks-demo.com i Studio.app, verzija 1.2.3.4.5");
        let has = |t: &str, n: &str| f.iter().any(|x| x.typ == t && x.name == n);
        assert!(has("person", "Gloria"), "{f:?}");
        assert!(has("person", "Molly"));
        assert!(has("server", "buildbox"));
        assert!(has("server", "203.0.113.50"));
        assert!(!has("server", "192.168.1.136"), "aliased IP is an attribute of buildbox");
        assert!(has("site", "flashworks-demo.com"));
        assert!(!has("site", "studio.app"), "bare .app is a bundle name");
        assert!(extract("vidi https://toolkit.app/download").iter().any(|x| x.name == "toolkit.app"));
        assert!(extract("u fajlu notify.rs i secrets.rs").is_empty());
        assert!(!f.iter().any(|x| x.name.starts_with("1.2.3")));
        assert!(extract("noreply@anthropic.com github.com").is_empty());
        let u = extract("ssh -i k.pem ubuntu@198.51.100.77 'ls'; Chrome/142.0.0.0");
        assert!(u.iter().any(|x| x.name == "198.51.100.77" && x.attrs["user"] == "ubuntu"), "{u:?}");
        assert!(!u.iter().any(|x| x.name == "ubuntu" || x.name.starts_with("142.")));
        assert!(word_in("ssh na buildbox sad", "buildbox"));
        // English context words around an address are not machine names either
        let en = extract("log into the server (10.0.0.12) and the computer (10.0.0.13); ssh deploy@build-box");
        assert!(!en.iter().any(|x| x.name == "server" || x.name == "computer"), "{en:?}");
        assert!(en.iter().any(|x| x.name == "10.0.0.12") && en.iter().any(|x| x.name == "build-box"), "{en:?}");
        assert!(!word_in("buildboxer", "buildbox"));
    }
}

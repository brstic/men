//! Recall: scope filter → candidate generation (exact path/symbol/string/hex, FTS code,
//! FTS memory/events) → intent-aware ranking → budgeted page with provenance.
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::ident::Ident;
use crate::knowledge::{MEM_COLS, mem_from_row};
use crate::objects;
use crate::store::Store;
use crate::util::{date_of, est_tokens, iso, now_ms, one_line, trunc};

pub const LEXICON_VERSION: i64 = 3;

/// Results scoring below this are weak partial matches; the evaluation treats a page without any
/// result at or above it as "nothing relevant found".
pub const CONFIDENT_SCORE: f64 = 5.5;

/// Serbian → English developer vocabulary (stems, matched diacritic-insensitively as word prefixes;
/// multi-word entries match consecutive words by prefix). Versioned; extend via `expansions` table.
/// The reverse direction (English query word → Serbian stem) is derived from the same table.
const LEXICON: &[(&str, &[&str])] = &[
    ("ponovn slanj", &["retry", "resend", "replay", "redeliver", "requeue"]),
    ("ponovn", &["retry", "re", "again", "replay"]),
    ("ponovo", &["retry", "again", "replay"]),
    ("slanj", &["send", "dispatch", "post", "submit"]),
    ("posla", &["send", "sent"]),
    ("pošalj", &["send"]),
    ("šalj", &["send"]),
    ("pošilj", &["send", "shipment"]),
    ("greš", &["error", "fail", "failure", "bug"]),
    ("neusp", &["fail", "failure", "error"]),
    ("pala", &["fail", "failed", "crash", "error"]),
    ("pao", &["fail", "failed", "crash", "error"]),
    ("pada", &["fail", "crash", "error"]),
    ("puca", &["fail", "crash", "error"]),
    ("prijav", &["login", "signin", "auth", "authenticate"]),
    ("odjav", &["logout", "signout"]),
    ("registr", &["register", "signup"]),
    ("nalog", &["account"]),
    ("korisni", &["user"]),
    ("kupc", &["customer", "buyer"]),
    ("kupac", &["customer", "buyer"]),
    ("lozink", &["password"]),
    ("heš", &["hash"]),
    ("baz", &["database", "db", "sqlite"]),
    ("tabel", &["table"]),
    ("migracij", &["migration", "migrate"]),
    ("upit", &["query"]),
    ("keš", &["cache"]),
    ("bris", &["delete", "remove", "erase", "purge", "clear"]),
    ("briš", &["delete", "remove", "erase", "purge", "clear"]),
    ("obris", &["delete", "remove", "erase"]),
    ("obriš", &["delete", "remove", "erase"]),
    ("čuva", &["save", "store", "persist"]),
    ("sačuv", &["save", "store", "persist"]),
    ("učitav", &["load", "read"]),
    ("vez", &["connection", "connect", "link"]),
    ("zahtev", &["request"]),
    ("odgovor", &["response", "reply"]),
    ("otprem", &["upload"]),
    ("preuzim", &["download", "fetch"]),
    ("red čekanj", &["queue"]),
    ("istek", &["timeout", "expire", "expiry"]),
    ("vremensk", &["timeout", "time"]),
    ("pokuša", &["attempt", "retry", "try"]),
    ("prover", &["check", "validate", "verify"]),
    ("podešav", &["config", "settings", "configure"]),
    ("konfigur", &["config", "configuration"]),
    ("podrazumevan", &["default"]),
    ("okruženj", &["environment", "env"]),
    ("putanj", &["path"]),
    ("datotek", &["file"]),
    ("fajl", &["file"]),
    ("funkcij", &["function", "fn"]),
    ("klas", &["class"]),
    ("pokretanj", &["start", "run", "launch"]),
    ("šifrov", &["encrypt", "cipher"]),
    ("potpis", &["signature", "sign", "signing"]),
    ("dozvol", &["permission", "allow"]),
    ("sinhroniz", &["sync", "synchronize"]),
    ("obaveštenj", &["notification", "notify"]),
    ("poruk", &["message", "msg"]),
    ("mejl", &["mail", "email"]),
    ("imejl", &["mail", "email"]),
    ("pošt", &["mail", "email"]),
    ("plaćanj", &["payment", "pay", "billing"]),
    ("naplat", &["charge", "payment", "billing"]),
    ("povraćaj", &["refund", "return"]),
    ("novac", &["money", "amount"]),
    ("novc", &["money", "amount"]),
    ("faktur", &["invoice"]),
    ("valut", &["currency"]),
    ("porez", &["tax", "vat"]),
    ("popust", &["discount"]),
    ("cena", &["price", "cost"]),
    ("cene", &["price", "cost"]),
    ("cenu", &["price", "cost"]),
    ("ceni", &["price", "cost"]),
    ("ukupn", &["total", "sum"]),
    ("izračun", &["calculate", "compute", "calc"]),
    ("račun", &["calculate", "compute", "invoice", "account"]),
    ("porudžbin", &["order"]),
    ("narudžbin", &["order"]),
    ("korp", &["cart", "basket"]),
    ("list želj", &["wishlist"]),
    ("stavk", &["item", "entry"]),
    ("licenc", &["license", "licence"]),
    ("otkaz", &["cancel", "abort"]),
    ("poništ", &["revoke", "cancel", "invalidate", "void"]),
    ("opoziv", &["revoke"]),
    ("dodaj", &["add", "append", "insert"]),
    ("dodav", &["add", "append", "insert"]),
    ("osvež", &["refresh", "renew"]),
    ("sesij", &["session"]),
    ("kašnjenj", &["delay", "backoff", "latency"]),
    ("čekanj", &["wait", "delay", "backoff"]),
    ("odustaj", &["abort", "cancel"]),
    ("prekid", &["interrupt", "abort", "cancel", "irq", "isr"]),
    ("test", &["test"]),
    ("ispis", &["print", "log", "output"]),
    ("zapis", &["log", "record", "write"]),
    ("čitanj", &["read"]),
    ("pisanj", &["write"]),
    ("ključ", &["key"]),
    ("privatn", &["private"]),
    ("javn", &["public"]),
    ("tajn", &["secret"]),
    ("token", &["token"]),
    ("mrež", &["network", "net", "http"]),
    ("server", &["server"]),
    ("klijent", &["client"]),
    ("paralel", &["parallel", "concurrent", "thread"]),
    ("brojač", &["counter", "count"]),
    ("broj", &["count", "number", "num"]),
    ("granic", &["limit", "bound"]),
    ("ogranič", &["limit", "rate", "throttle", "max"]),
    ("kompresij", &["compress", "compression"]),
    ("deljenj", &["share", "split"]),
    ("spajanj", &["merge", "join"]),
    ("pretrag", &["search", "find"]),
    ("indeks", &["index"]),
    ("kontroln sum", &["checksum", "crc"]),
    ("veličin", &["size", "length", "len"]),
    ("dužin", &["length", "len"]),
    ("brzin", &["speed", "rate", "bitrate", "baud"]),
    ("blok", &["block", "chunk"]),
    ("bafer", &["buffer", "buf"]),
    ("kružn", &["ring", "circular"]),
    ("okvir", &["frame"]),
    ("uređaj", &["device"]),
    ("sektor", &["sector"]),
    ("fleš", &["flash"]),
    ("stranic", &["page"]),
    ("serijsk", &["serial", "uart"]),
    ("prijem", &["receive", "recv", "rx"]),
    ("otvar", &["open"]),
    ("otvor", &["open"]),
    ("zatvar", &["close"]),
    ("zatvor", &["close"]),
    ("zaključ", &["lock"]),
    ("otključ", &["unlock"]),
    ("pars", &["parse", "parser"]),
    ("formatir", &["format"]),
    ("prikaz", &["render", "display", "show", "view"]),
    ("zaglavlj", &["header"]),
    ("sirov", &["raw"]),
    ("prazn", &["empty"]),
    ("izuzet", &["exception"]),
    ("komand", &["command", "cmd"]),
    ("verzij", &["version"]),
    ("izdanj", &["release"]),
    ("pakuj", &["pack", "package", "bundle"]),
    ("pakov", &["pack", "package", "bundle"]),
    ("privremen", &["temp", "temporary", "tmp"]),
    // v3: product/ops vocabulary, people and approval, time and limits
    ("firmver", &["firmware", "fw"]),
    ("maksimal", &["maximum", "max", "largest"]),
    ("najveć", &["maximum", "max", "largest", "biggest"]),
    ("minimal", &["minimum", "min", "smallest"]),
    ("najmanj", &["minimum", "min", "smallest"]),
    ("jezik", &["language", "lang", "locale"]),
    ("dobavljač", &["supplier", "vendor"]),
    ("održav", &["maintain", "maintainer", "maintains", "owner"]),
    ("zadužen", &["responsible", "owner", "maintains", "charge"]),
    ("odobr", &["approve", "approval", "review"]),
    ("ploč", &["board", "pcb"]),
    ("neaktiv", &["inactive", "idle"]),
    ("prenos", &["transfer"]),
    ("izmen", &["change", "modify", "edit"]),
    ("klup", &["bench", "rig"]),
    ("izrad", &["manufacture", "manufacturing", "production", "build"]),
    ("proizvod", &["product", "production"]),
    ("produkcij", &["production", "prod"]),
    ("prodavnic", &["shop", "store"]),
    ("računar", &["computer", "laptop", "machine"]),
    ("lapto", &["laptop", "notebook", "computer"]),
    ("objav", &["release", "publish", "deploy"]),
    ("postavlj", &["deploy", "setup", "install"]),
    ("instalir", &["install"]),
    ("paket", &["package", "packages"]),
    ("urednik", &["editor"]),
    ("odgovar", &["reply", "answer", "respond"]),
    ("kratk", &["short", "brief"]),
    ("formatir", &["format", "formatted"]),
    ("numeris", &["number", "numbering", "numbered"]),
    ("numeriš", &["number", "numbering", "numbered"]),
    ("dvaput", &["twice"]),
    ("dva put", &["twice"]),
    ("rešil", &[]),
    ("reši", &[]),
];

/// Function words and question scaffolding (compared diacritic-insensitively).
const STOP: &[&str] = &[
    "gde", "gdje", "smo", "je", "su", "da", "li", "se", "na", "u", "i", "a", "za", "od", "do", "sa", "ovo", "ovaj", "ova", "to", "taj", "kako", "šta", "sta",
    "što", "zašto", "zasto", "koji", "koja", "koje", "kad", "kada", "bilo", "bio", "smo", "ste", "sam", "nam", "mi", "the", "a", "an", "of", "to", "in", "is",
    "are", "was", "we", "did", "do", "does", "where", "why", "what", "how", "which", "when", "and", "or", "for", "on", "with", "this", "that", "it", "our",
    "rešili", "resili", "napisali", "uradili", "probali", "pokušali", "pokusali", "tried", "solved", "wrote", "fixed", "implemented", "ovako", "tako", "prošlog",
    "proslog", "prošle", "last", "utorka", "srede", "petka", "ponedeljka", "četvrtka", "subote", "nedelje", "juče", "juce", "yesterday", "znali", "knew",
    "show", "pokaži", "pokazi", "verziju", "version", "pre", "before", "posle", "after",
    // v2: more scaffolding (auxiliaries, prepositions, modal questions, generic verbs)
    "ne", "ni", "ili", "ali", "kod", "iz", "po", "pri", "o", "bi", "će", "nije", "jeste", "jesu", "ima", "nema", "imamo", "mora", "treba", "može", "moguće",
    "radi", "radimo", "koristi", "koristimo", "koriste", "umesto", "samo", "već", "još", "preko", "nad", "pod", "kroz", "bez", "tokom", "dok", "jer", "zbog",
    "kojim", "kojoj", "kojem", "kom", "koju", "čime", "kolika", "koliki", "koliko", "smem", "sme", "smemo", "razlog", "try", "use", "uses", "using", "instead",
    "only", "over", "can", "may", "should", "must", "be", "been", "has", "have", "had", "will", "would", "not", "by", "at", "as", "from", "into", "about",
    "than", "if", "during", "while", "because", "reason", "there", "its", "you", "they", "them", "possible",
];

fn fold(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    fold_into(s, &mut o);
    o
}

fn fold_into(s: &str, out: &mut String) {
    if s.is_ascii() {
        let at = out.len();
        out.push_str(s);
        out[at..].make_ascii_lowercase();
        return;
    }
    out.extend(s.chars().map(|c| match c {
            'č' | 'ć' => 'c',
            'š' => 's',
            'ž' => 'z',
            'đ' => 'd',
            'Č' | 'Ć' => 'c',
            'Š' => 's',
            'Ž' => 'z',
            'Đ' => 'd',
            c => c.to_ascii_lowercase(),
        }));
}

/// Light suffix stripping for (folded) Serbian inflections and English plurals. The result is only
/// ever used as a word *prefix*, so over-stemming an uninflected word is harmless.
fn stem(w: &str) -> String {
    const SUF: &[&str] = &[
        "ovima", "evima", "ijama", "avaju", "anje", "enje", "anja", "enja", "ima", "ama", "aju", "uju", "uje", "ava", "amo", "imo", "emo", "ome", "oga", "ega",
        "ije", "iju", "om", "em", "og", "eg", "ih", "im", "oj", "ju", "a", "e", "i", "o", "u", "s",
    ];
    if !w.is_ascii() {
        return w.to_string();
    }
    for s in SUF {
        // long (derivational) endings need a longer remaining stem than plain case endings
        let keep = if s.len() >= 3 { 5 } else { 4 };
        if w.len() >= s.len() + keep && w.ends_with(s) {
            return w[..w.len() - s.len()].to_string();
        }
    }
    if w.len() == 4 && w.ends_with(['a', 'e', 'i', 'o', 'u']) {
        return w[..3].to_string();
    }
    w.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Intent {
    Why,
    Where,
    Tried,
    /// "may I / smem li": asks for constraints and rules
    May,
    General,
}

pub fn intent(q: &str) -> Intent {
    let l = fold(q);
    // the question word it starts with decides ("where is the login attempt limit" is a Where question,
    // although "attempt" alone would suggest "what did we try")
    let lead = l.trim_start_matches(|c: char| !c.is_alphanumeric());
    if ["gde ", "gdje ", "where ", "u kom fajlu", "u kojem fajlu", "which file", "in which file"].iter().any(|w| lead.starts_with(w)) {
        return Intent::Where;
    }
    if ["zasto ", "why "].iter().any(|w| lead.starts_with(w)) {
        return Intent::Why;
    }
    if ["zasto", "why", "razlog", "reason", "obrazloz"].iter().any(|w| l.contains(w)) {
        Intent::Why
    } else if ["probali", "pokusali", "pokusaj", "tried", "attempt", "sta smo radili", "did we try"].iter().any(|w| l.contains(w)) {
        Intent::Tried
    } else if ["smem li", "sme li", "smemo li", "da li smem", "da li sme", "sme da", "smem da", "can we", "can i ", "may i ", "may we", "allowed", "dozvoljeno", "zabranjeno"].iter().any(|w| l.contains(w)) {
        Intent::May
    } else if ["gde", "gdje", "where", "koji fajl", "kom fajlu", "which file", "lokacij", "definis", "defined"].iter().any(|w| l.contains(w)) {
        Intent::Where
    } else {
        Intent::General
    }
}

/// One query concept: a word with its inflection stem and lexicon translations, an identifier, or an
/// exact needle. Ranking measures how many (weighted) concepts a candidate covers.
#[derive(Debug, Clone)]
pub struct Group {
    /// lowercase tokens matched exactly in FTS (the word itself + lexicon expansions)
    pub exact: Vec<String>,
    /// folded stems matched as word prefixes (inflections, reverse lexicon)
    pub prefix: Vec<String>,
    /// identifier / quoted string / hex constant: matched as a case-insensitive substring
    pub needle: Option<String>,
    /// parts of a qualified identifier (`Class::method`, `Class.method`, `ns\fn`): all must occur,
    /// whatever separator the language (or the user) writes
    pub needle_parts: Vec<String>,
    /// capitalised or alphanumeric name (product, acronym, type): strong evidence when missing
    pub proper: bool,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Terms {
    pub raw: Vec<String>,
    pub expanded: Vec<String>,
    pub exact: Vec<String>,
    pub hex: Vec<String>,
    pub identifiers: Vec<String>,
    #[serde(skip)]
    pub groups: Vec<Group>,
    /// the query explicitly asks about tests/mocks
    #[serde(skip)]
    pub wants_tests: bool,
    /// the query asks about something that failed ("koja komanda je pala", "which test failed")
    #[serde(skip)]
    pub asks_failure: bool,
    /// the query asks what the user asked for / said ("šta je korisnik tražio", "what did I ask")
    #[serde(skip)]
    pub asks_prompt: bool,
}

fn is_identifier(t: &str) -> bool {
    if t.contains('_') || t.contains("::") || t.chars().skip(1).any(|c| c.is_uppercase()) && t.chars().any(|c| c.is_lowercase()) {
        return true;
    }
    // dotted / arrow / backslash qualified name (not a number like 1.2)
    let parts: Vec<&str> = t.split(|c: char| c == '.' || c == '\\' || c == '>').collect();
    parts.len() > 1 && parts.iter().all(|p| p.trim_end_matches('-').chars().next().map(|c| c.is_alphabetic()).unwrap_or(false))
}

pub fn terms(q: &str) -> Terms {
    let mut exact = vec![];
    // quoted strings = exact
    let mut rest = String::new();
    let mut inq = false;
    let mut cur = String::new();
    for c in q.chars() {
        if c == '"' || c == '`' {
            if inq && !cur.is_empty() {
                exact.push(std::mem::take(&mut cur));
            }
            inq = !inq;
            continue;
        }
        if inq { cur.push(c) } else { rest.push(c) }
    }
    // words in order; "::" must survive the split on ':'
    let protected = rest.replace("::", "\u{1}");
    let mut words: Vec<String> = vec![];
    for t in protected.split(|c: char| c.is_whitespace() || ",;:!?()[]{}".contains(c)) {
        let t = t.replace('\u{1}', "::");
        let t = t.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if t.is_empty() {
            continue;
        }
        match t.rsplit_once('-') {
            // Serbian case ending glued to a foreign word or acronym: "webhook-a", "API-jem", "PDV-om"
            Some((head, tail)) if !head.is_empty() && tail.chars().count() <= 3 && tail.chars().all(|c| c.is_lowercase()) => words.push(head.to_string()),
            Some(_) if !t.contains('_') && !t.contains("::") && !t.contains('>') => words.extend(t.split('-').filter(|p| !p.is_empty()).map(|p| p.to_string())),
            _ => words.push(t.to_string()),
        }
    }
    let folded: Vec<String> = words.iter().map(|w| fold(w)).collect();
    let stop: Vec<String> = STOP.iter().map(|s| fold(s)).collect();
    let mut raw = vec![];
    let mut hex = vec![];
    let mut identifiers = vec![];
    let mut groups: Vec<Group> = vec![];
    let mut group_of: Vec<Option<usize>> = vec![None; words.len()];
    for (i, t) in words.iter().enumerate() {
        let lt = t.to_lowercase();
        let f = &folded[i];
        if lt.starts_with("0x") && lt.len() > 2 && lt[2..].chars().all(|c| c.is_ascii_hexdigit()) {
            hex.push(lt.clone());
            continue;
        }
        // acronyms written in capitals ("CAN", "IS", "OR") are names, not function words
        let acronym = t.chars().count() >= 2 && t.chars().all(|c| c.is_uppercase() || c.is_ascii_digit());
        if (stop.contains(f) && !acronym) || lt.chars().count() < 2 {
            continue;
        }
        let ident = is_identifier(t);
        if ident {
            identifiers.push(t.to_string());
        }
        raw.push(lt.clone());
        let proper = t.chars().any(|c| c.is_ascii_digit()) || t.chars().skip(1).any(|c| c.is_uppercase()) || (i > 0 && t.chars().next().map(|c| c.is_uppercase()).unwrap_or(false));
        let mut g = Group { exact: vec![lt.clone()], prefix: vec![], needle: None, needle_parts: vec![], proper, weight: 1.0 };
        if ident {
            g.needle = Some(f.clone());
            let parts: Vec<String> = f.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|p| !p.is_empty()).map(|p| p.to_string()).collect();
            if parts.len() > 1 {
                g.needle_parts = parts;
            }
        } else {
            let st = stem(f);
            // Serbian diminutives (pločica → ploča, kutijica → kutija): also match the base word
            if let Some(base) = st.strip_suffix("ic").filter(|b| b.len() >= 4 && st.len() < f.len()) {
                g.prefix.push(base.to_string());
            }
            // short nouns take -ov-/-ev- in the plural (logovi → log, fajlovi → fajl, testovi → test)
            if let Some(base) = st.strip_suffix("ov").or_else(|| st.strip_suffix("ev")).filter(|b| b.len() >= 3 && st.len() < f.len()) {
                g.prefix.push(base.to_string());
            }
            if st.chars().count() >= 3 {
                g.prefix.push(st);
            }
            let singular = f.strip_suffix('s').unwrap_or(f);
            // English inflection for the reverse direction: signed → sign, prices → price, numbering → number
            let mut forms: Vec<String> = vec![f.to_string(), singular.to_string()];
            for (suf, add) in [("es", ""), ("ed", ""), ("ed", "e"), ("d", ""), ("ing", ""), ("ing", "e"), ("ies", "y"), ("ied", "y"), ("er", ""), ("ers", "")] {
                if let Some(b) = f.strip_suffix(suf) {
                    if b.chars().count() >= 3 {
                        forms.push(format!("{b}{add}"));
                    }
                }
            }
            for (lstem, ex) in LEXICON {
                if lstem.contains(' ') {
                    continue;
                }
                let fs = fold(lstem);
                if f.starts_with(&fs) {
                    for e in *ex {
                        if !g.exact.iter().any(|x| x == e) {
                            g.exact.push(e.to_string());
                        }
                    }
                    // Serbian synonyms meet through the English pivot (najveći ↔ maksimalni, both "maximum"):
                    // another stem whose expansion shares the entry's first (defining) English word
                    if let Some(head) = ex.first() {
                        for (l2, ex2) in LEXICON {
                            let f2 = fold(l2);
                            if f2 != fs && !l2.contains(' ') && f2.len() >= 4 && ex2.first() == Some(head) && !g.prefix.contains(&f2) {
                                g.prefix.push(f2);
                            }
                        }
                    }
                } else if fs.len() >= 3 && ex.iter().any(|e| forms.iter().any(|x| x == e)) && !g.prefix.contains(&fs) {
                    // reverse direction: English query word → Serbian stem (memories are often written in Serbian)
                    g.prefix.push(fs);
                }
            }
        }
        group_of[i] = Some(groups.len());
        groups.push(g);
    }
    // multi-word lexicon entries: consecutive words, each matched by prefix
    for (lstem, ex) in LEXICON {
        if !lstem.contains(' ') {
            continue;
        }
        let parts: Vec<String> = lstem.split(' ').map(fold).collect();
        if folded.len() < parts.len() {
            continue;
        }
        for i in 0..=folded.len() - parts.len() {
            if parts.iter().enumerate().all(|(k, p)| folded[i + k].starts_with(p.as_str())) {
                for k in 0..parts.len() {
                    if let Some(gi) = group_of[i + k] {
                        for e in *ex {
                            if !groups[gi].exact.iter().any(|x| x == e) {
                                groups[gi].exact.push(e.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut expanded: Vec<String> = vec![];
    for g in &groups {
        for e in g.exact.iter().skip(1) {
            if !expanded.contains(e) && !raw.contains(e) {
                expanded.push(e.clone());
            }
        }
    }
    for n in exact.iter().chain(hex.iter()) {
        groups.push(Group { exact: vec![], prefix: vec![], needle: Some(fold(n)), needle_parts: vec![], proper: true, weight: 2.0 });
    }
    let wants_tests = folded.iter().any(|w| w.starts_with("test") || w.starts_with("spec") || w.starts_with("mock"));
    let asks_failure = groups.iter().any(|g| g.needle.is_none() && g.exact.iter().any(|e| e.starts_with("fail") || e.starts_with("crash")))
        || folded.iter().any(|w| ["broke", "break", "broken", "breaks", "breaking", "puklo", "pukla", "pukao", "palo", "srusio", "srusila", "srusilo"].contains(&w.as_str()));
    // "who asked what" scaffolding carries the intent, not the topic: keep it from diluting coverage
    const SAID: &[&str] = &["traz", "zatraz", "rekao", "rekla", "rekli", "pitao", "pitala", "zahteva", "asked", "ask", "requested", "said", "told", "wanted"];
    let asks_prompt = folded.iter().any(|w| SAID.iter().any(|p| w.starts_with(p) && (p.len() >= 4 || w == p)));
    if asks_prompt {
        for (i, f) in folded.iter().enumerate() {
            if let Some(gi) = group_of[i] {
                if f.starts_with("korisni") || f == "user" || SAID.iter().any(|p| f.starts_with(p)) {
                    groups[gi].weight = 0.0;
                }
            }
        }
    }
    Terms { raw, expanded, exact, hex, identifiers, groups, wants_tests, asks_failure, asks_prompt }
}

/// Candidate text prepared for concept matching: folded text + word tokens (identifiers are also
/// split on `_` and camelCase boundaries so "cancelOrder" covers both "cancel" and "order").
struct Hay {
    folded: String,
    /// folded words and parts of camelCase words, back to back; `words` are sorted ranges into it
    buf: String,
    words: Vec<(u32, u32)>,
}

impl Hay {
    fn new(text: &str) -> Hay {
        let mut buf = String::with_capacity(text.len() * 3 / 2);
        let mut words: Vec<(u32, u32)> = Vec::with_capacity(text.len() / 5);
        for tok in text.split(|c: char| !c.is_alphanumeric()) {
            if tok.is_empty() {
                continue;
            }
            let whole = buf.len();
            fold_into(tok, &mut buf);
            words.push((whole as u32, buf.len() as u32));
            // parts of a camelCase word: folding keeps the order of characters, so walk the original
            let mut part = 0;
            let mut parts = 0;
            let mut prev: Option<char> = None;
            let mut it = tok.char_indices().peekable();
            while let Some((i, c)) = it.next() {
                if let Some(p) = prev {
                    let next_lower = it.peek().map(|n| n.1.is_lowercase()).unwrap_or(false);
                    if c.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit() || next_lower) {
                        let at = buf.len();
                        fold_into(&tok[part..i], &mut buf);
                        words.push((at as u32, buf.len() as u32));
                        part = i;
                        parts += 1;
                    }
                }
                prev = Some(c);
            }
            if parts > 0 {
                let at = buf.len();
                fold_into(&tok[part..], &mut buf);
                words.push((at as u32, buf.len() as u32));
            }
        }
        words.sort_unstable_by(|a, b| buf[a.0 as usize..a.1 as usize].cmp(&buf[b.0 as usize..b.1 as usize]));
        Hay { folded: fold(text), buf, words }
    }

    fn word(&self, w: &(u32, u32)) -> &str {
        &self.buf[w.0 as usize..w.1 as usize]
    }

    fn has_prefix(&self, p: &str, min: usize) -> bool {
        let i = self.words.partition_point(|w| self.word(w) < p);
        match self.words.get(i) {
            Some(w) if p.chars().count() < min => self.word(w) == p,
            Some(w) => self.word(w).starts_with(p),
            None => false,
        }
    }

    fn covers(&self, g: &Group) -> bool {
        if !g.needle_parts.is_empty() {
            return g.needle_parts.iter().all(|p| self.folded.contains(p.as_str()));
        }
        if let Some(n) = &g.needle {
            return self.folded.contains(n.as_str());
        }
        g.exact.iter().any(|e| self.has_prefix(&fold(e), 4)) || g.prefix.iter().any(|p| self.has_prefix(p, 3))
    }
}

/// Weighted share of the query concepts a candidate covers (0..1). Normalised by the four heaviest
/// concepts so that a long prompt does not need every word matched.
fn coverage(groups: &[Group], hay: &Hay) -> f64 {
    if groups.is_empty() {
        return 1.0;
    }
    let mut w: Vec<f64> = groups.iter().map(|g| g.weight).collect();
    w.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let denom: f64 = w.iter().take(4).sum();
    if denom <= 0.0 {
        return 1.0; // nothing but scaffolding: no concept to miss
    }
    let got: f64 = groups.iter().filter(|g| hay.covers(g)).map(|g| g.weight).sum();
    (got / denom).min(1.0)
}

/// Test, mock and fixture files: valid evidence, but rarely the answer to "where is X implemented".
fn is_test_path(path: &str) -> bool {
    let l = path.to_lowercase();
    if l.split('/').any(|seg| matches!(seg, "test" | "tests" | "__tests__" | "spec" | "specs" | "mock" | "mocks" | "__mocks__" | "fixtures" | "testdata")) {
        return true;
    }
    let base = path.rsplit('/').next().unwrap_or(path);
    let lb = base.to_lowercase();
    let stem = base.split('.').next().unwrap_or(base);
    lb.starts_with("test_") || lb.contains("_test.") || lb.contains(".test.") || lb.contains(".spec.") || stem.ends_with("Test") || stem.ends_with("Tests") || stem.ends_with("Spec")
}

/// FTS5 expression for one concept (exact tokens, optionally stems as prefix queries).
fn group_match_expr(g: &Group, with_prefix: bool) -> String {
    let mut parts: Vec<String> = g.exact.iter().map(|e| fts_quote(e)).collect();
    if let (Some(n), true) = (&g.needle, g.exact.is_empty()) {
        parts.push(fts_quote(n));
    }
    if with_prefix {
        parts.extend(g.prefix.iter().map(|p| format!("{}*", fts_quote(p))));
    }
    parts.retain(|p| p.len() > 2 && p != "\"\"*");
    parts.join(" OR ")
}

/// Concept weights from (bounded) document frequency: rare concepts weigh more; a name that occurs
/// nowhere in the corpus weighs a lot (the query is about something we have no evidence for), while an
/// unknown ordinary word (untranslated filler) weighs little.
/// `with_code`: count code occurrences too (skipped for a memory-only search, e.g. from a hook).
fn weigh_groups(st: &Store, proj: &str, groups: &mut [Group], with_code: bool) {
    if groups.len() < 2 {
        return;
    }
    for g in groups.iter_mut() {
        if g.weight == 0.0 {
            continue; // scaffolding
        }
        if g.needle.is_some() {
            g.weight = 2.0;
            continue;
        }
        let mut df = 0i64;
        let m = group_match_expr(g, true);
        if !m.is_empty() {
            df += st
                .conn
                .query_row("SELECT count(*) FROM (SELECT m.rowid FROM fts_mem m CROSS JOIN fts_mem_content k INDEXED BY ftsm_scope ON k.id=m.rowid WHERE fts_mem MATCH ?1 AND (k.c3=?2 OR k.c3 IS NULL) LIMIT 30)", params![m, proj], |r| r.get::<_, i64>(0))
                .unwrap_or(0);
        }
        let c = if with_code { group_match_expr(g, false) } else { String::new() };
        if !c.is_empty() {
            df += st.conn.query_row("SELECT count(*) FROM (SELECT rowid FROM fts_code WHERE fts_code MATCH ?1 LIMIT 30)", params![c], |r| r.get::<_, i64>(0)).unwrap_or(0);
        }
        let by_df = if df == 0 { 0.2 } else { 1.0 / (1.0 + 0.35 * (df as f64).ln()) };
        g.weight = if g.proper {
            if df == 0 { 1.5 } else { by_df.max(1.0) }
        } else {
            by_df
        };
    }
}


/// Leads among the first five results.
const MAX_LEADS: usize = 2;

fn weigh_asked(st: &Store, groups: &mut [Group]) {
    let Ok(mut s) = st.conn.prepare_cached("SELECT count(*) FROM (SELECT rowid FROM fts_ask WHERE fts_ask MATCH ?1 LIMIT 200)") else { return };
    for g in groups.iter_mut().filter(|g| g.weight > 0.0 && g.needle.is_none() && !g.proper) {
        let m = group_match_expr(g, true);
        let df: i64 = if m.is_empty() { 0 } else { s.query_row([m], |r| r.get(0)).unwrap_or(0) };
        // a word no question has says the topic is another one
        g.weight = if df == 0 { 0.6 } else { 1.0 / (1.0 + 0.35 * (df as f64).ln()) };
    }
}

/// Score of a record reached through a question written about it: the order is kept, the value stays
/// below `CONFIDENT_SCORE`.
fn lead(s: f64) -> f64 {
    if s <= 3.5 { s } else { 3.5 + (CONFIDENT_SCORE - 0.1 - 3.5) * (1.0 - (-(s - 3.5) / 3.0).exp()) }
}

/// Best 3-line window of a file for the query concepts: (snippet, 1-based line, weighted share of concepts in the window).
fn code_window(data: &[u8], groups: &[Group]) -> (String, usize, f64) {
    let s = String::from_utf8_lossy(data);
    let lines: Vec<&str> = s.lines().take(4000).collect();
    let total: f64 = {
        let mut w: Vec<f64> = groups.iter().map(|g| g.weight).collect();
        w.sort_by(|a, b| b.partial_cmp(a).unwrap());
        w.iter().take(4).sum::<f64>().max(1e-9)
    };
    let variants: Vec<Vec<String>> = groups
        .iter()
        .map(|g| match &g.needle {
            Some(n) if g.needle_parts.is_empty() => vec![n.clone()],
            Some(_) => vec![g.needle_parts.last().cloned().unwrap_or_default()],
            None => g.exact.iter().map(|e| fold(e)).chain(g.prefix.iter().cloned()).filter(|v| v.chars().count() >= 3).collect(),
        })
        .collect();
    let masks: Vec<u64> = lines
        .iter()
        .map(|l| {
            let ll = fold(l);
            let mut m = 0u64;
            for (gi, vs) in variants.iter().enumerate().take(64) {
                if vs.iter().any(|v| !v.is_empty() && ll.contains(v.as_str())) {
                    m |= 1 << gi;
                }
            }
            m
        })
        .collect();
    let wsum = |m: u64| -> f64 { groups.iter().enumerate().take(64).filter(|(gi, _)| m & (1 << gi) != 0).map(|(_, g)| g.weight).sum() };
    let mut best = (0usize, -1.0f64);
    for (i, m) in masks.iter().enumerate() {
        let w = wsum(*m);
        if w > best.1 {
            best = (i, w);
        }
    }
    if lines.is_empty() {
        return (String::new(), 1, 0.0);
    }
    let from = best.0.saturating_sub(1);
    let to = (best.0 + 2).min(lines.len());
    let win = (from..to).fold(0u64, |a, i| a | masks[i]);
    let snip: Vec<String> = (from..to).map(|i| format!("{:>4}| {}", i + 1, trunc(lines[i], 160))).collect();
    (snip.join("\n"), best.0 + 1, (wsum(win) / total).min(1.0))
}

/// Text used for concept matching of a file (bounded).
fn match_text(path: &str, data: &[u8]) -> String {
    format!("{path}\n{}", String::from_utf8_lossy(&data[..data.len().min(64 * 1024)]))
}

/// `Class::method` / `Class.method` / `ns\\fn` compared independent of the separator.
fn norm_qual(s: &str) -> String {
    s.to_lowercase().replace("::", ".").replace("->", ".").replace('\\', ".")
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub snippet: String,
    pub path: Option<String>,
    pub revision: Option<String>,
    pub snapshot: Option<String>,
    pub date: String,
    pub freshness: String,
    pub provenance: Option<String>,
    pub reason: String,
    pub score: f64,
    #[serde(skip)]
    pub dedup: String,
    /// text the query concepts are matched against (not serialized)
    #[serde(skip)]
    pub text: String,
}

#[derive(Clone, Copy)]
pub struct RecallArgs<'a> {
    pub query: &'a str,
    pub kind: Option<&'a str>, // code | symbol | memory | event | all
    pub scope: &'a str,        // worktree | project | shared
    pub as_of: Option<i64>,
    pub budget: usize,
    pub cursor: usize,
    pub limit: usize,
    pub lexical_only: bool,
}

fn fts_quote(t: &str) -> String {
    format!("\"{}\"", t.replace('"', ""))
}

fn code_snippet(data: &[u8], needles: &[String]) -> (String, usize) {
    let s = String::from_utf8_lossy(data);
    let lines: Vec<&str> = s.lines().collect();
    let lneed: Vec<String> = needles.iter().map(|n| n.to_lowercase()).filter(|n| !n.is_empty()).collect();
    let mut best = (0usize, 0usize);
    for (i, l) in lines.iter().enumerate() {
        let ll = l.to_lowercase();
        let c = lneed.iter().filter(|n| ll.contains(n.as_str())).count();
        if c > best.1 {
            best = (i, c);
        }
    }
    let from = best.0.saturating_sub(1);
    let to = (best.0 + 2).min(lines.len());
    let snip: Vec<String> = (from..to).map(|i| format!("{:>4}| {}", i + 1, trunc(lines[i], 160))).collect();
    (snip.join("\n"), best.0 + 1)
}

fn projects_in_scope(st: &Store, id: &Ident, scope: &str) -> Vec<String> {
    let mut v = vec![id.project_id.clone()];
    if scope == "all" {
        // MEN Hub: one memory for every project of the user
        if let Ok(mut s) = st.conn.prepare("SELECT id FROM projects WHERE id<>? ORDER BY created_at DESC") {
            v.extend(s.query_map([&id.project_id], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default());
        }
        return v;
    }
    if scope == "shared" {
        let cfg: String = st.conn.query_row("SELECT config FROM projects WHERE id=?", [&id.project_id], |r| r.get(0)).unwrap_or_default();
        let cfg: crate::policy::ProjectConfig = serde_json::from_str(&cfg).unwrap_or_default();
        for p in cfg.share_with {
            // opt-in must be mutual
            let other: Option<String> = st.conn.query_row("SELECT config FROM projects WHERE id=?", [&p], |r| r.get(0)).optional().ok().flatten();
            if let Some(o) = other {
                let oc: crate::policy::ProjectConfig = serde_json::from_str(&o).unwrap_or_default();
                if oc.share_with.contains(&id.project_id) {
                    v.push(p);
                }
            }
        }
    }
    v
}

pub fn recall(st: &Store, id: &Ident, a: &RecallArgs) -> Result<Value> {
    let t0 = now_ms();
    crate::util::mark("recall: start");
    let it = intent(a.query);
    let mut tm = terms(a.query);
    crate::util::mark("recall: terms");
    let as_of = a.as_of.or_else(|| {
        let l = fold(a.query);
        if ["proslog", "prosle", "last ", "juce", "yesterday", "pre nedelju"].iter().any(|w| l.contains(w)) { crate::util::parse_when(a.query) } else { None }
    });
    let projects = projects_in_scope(st, id, a.scope);
    crate::util::mark("recall: projects");
    let memory_only = matches!(a.kind, Some("memory") | Some("event") | Some("decision"));
    weigh_groups(st, &projects[0], &mut tm.groups, !memory_only);
    let want = |k: &str| a.kind.is_none() || a.kind == Some("all") || a.kind == Some(k) || (k == "symbol" && a.kind == Some("code"));
    let mut hits: Vec<Hit> = vec![];
    let all_terms: Vec<String> = tm.raw.iter().chain(tm.expanded.iter()).cloned().collect();
    if all_terms.is_empty() && tm.exact.is_empty() && tm.hex.is_empty() {
        return Ok(json!({"results": [], "reason": "the query has no searchable terms", "intent": it}));
    }
    let wt_filter = a.scope == "worktree";
    let now = now_ms();
    // Semantic neighbours (hybrid retrieval): memories/events whose meaning is close to the query even
    // without shared words. They join the lexical candidates and count as "coverage" in the re-rank.
    let mut sem: HashMap<String, f32> = HashMap::new();
    let mut sem_cands: Vec<(String, String, f32)> = vec![];
    // what the questions written about a record add (asked.rs): closest question, words, lexical base
    let mut sem_q: HashMap<String, f32> = HashMap::new();
    let mut asked_text: HashMap<String, String> = HashMap::new();
    let mut asked_base: HashMap<String, f64> = HashMap::new();
    let mut semantic_state = "off";
    // one query vector for both passes (with the resident encoder each call is a socket round trip)
    let mut qvec: Option<Option<Vec<f32>>> = None;
    let mut qv_of = |q: &str| -> Option<Vec<f32>> { qvec.get_or_insert_with(|| crate::embed::query_vec(&st.home, q, crate::embed::mode())).clone() };
    crate::util::mark("recall: parsed");
    if !a.lexical_only && (want("memory") || want("event")) {
        semantic_state = "unavailable";
        if let Some(qv) = qv_of(a.query) {
            semantic_state = "on";
            let kinds: Vec<&str> = [("memory:", want("memory")), ("event:", want("event")), ("file", want("code") && as_of.is_none())].iter().filter(|x| x.1).map(|x| x.0).collect();
            for (r, k, own, best) in crate::embed::nearest_asked(st, &qv, &projects, &kinds, 40, true).unwrap_or_default() {
                sem_q.insert(r.clone(), best);
                sem_cands.push((r, k, own));
            }
            if std::env::var_os("MEN_DEBUG_SEM").is_some() {
                for (r, k, c) in &sem_cands {
                    let t: String = st.conn.query_row("SELECT title FROM memories WHERE id=?", [r], |x| x.get(0)).unwrap_or_else(|_| r.clone());
                    eprintln!("sem {c:.3} {k} {}", t.chars().take(80).collect::<String>());
                }
            }
            for (r, _, c) in &sem_cands {
                sem.insert(r.clone(), *c);
            }
        }
    }
    crate::util::mark("recall: semantic neighbours");
    // semantic code: symbols of the current code whose name/doc/body is close in meaning
    let mut sem_syms: Vec<(String, f32)> = vec![];
    if !a.lexical_only && as_of.is_none() && (want("symbol") || want("code")) {
        if let Some(qv) = qv_of(a.query) {
            sem_syms = crate::embed::nearest(st, &qv, &projects, &["symbol"], 12).unwrap_or_default().into_iter().map(|(r, _, c)| (r, c)).collect();
            if semantic_state != "on" {
                semantic_state = "on";
            }
        }
    }
    for (rf, cos) in &sem_syms {
        let Some(sid) = rf.strip_prefix("sym:").and_then(|x| x.parse::<i64>().ok()) else { continue };
        let row: Option<(String, String, String, Option<String>, i64, i64, String, String, String, i64, String)> = st
            .conn
            .query_row(
                "SELECT s.name, s.qualname, s.kind, s.signature, s.start_line, s.end_line, s.object, cf.worktree_id, cf.path, cf.snap_seq, s.scope
                 FROM symbols s JOIN current_files cf ON cf.object=s.object JOIN worktrees w ON w.id=cf.worktree_id AND w.project_id=s.scope
                 WHERE s.id=? ORDER BY (cf.worktree_id=?) DESC LIMIT 1",
                params![sid, id.worktree_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
            )
            .optional()?;
        let Some((_name, qual, kind, sig, sl, el, obj, wt, path, sq, scope)) = row else { continue };
        if wt_filter && wt != id.worktree_id {
            continue;
        }
        // code vectors are noisier than prose: only strong neighbours, and they never outrank exact evidence
        if *cos < 0.40 {
            continue;
        }
        let scov = crate::embed::sem_cov(*cos);
        let mut score = 1.0 + 3.0 * scov;
        if it == Intent::Where {
            score += 1.5;
        }
        if wt != id.worktree_id {
            score -= 1.5;
        }
        if scope != id.project_id {
            score -= 2.0;
        }
        let hid = format!("sym:{}:{}", &obj[..12], qual);
        sem.insert(hid.clone(), *cos);
        hits.push(Hit {
            id: hid,
            kind: format!("symbol:{kind}"),
            title: format!("{qual} ({path}:{sl}-{el})"),
            text: format!("{qual} {path} {}", sig.clone().unwrap_or_default()),
            snippet: sig.unwrap_or_default(),
            path: Some(path.clone()),
            revision: None,
            snapshot: Some(format!("S#{sq}")),
            date: String::new(),
            freshness: if wt == id.worktree_id { "current".into() } else { "current(other worktree)".into() },
            provenance: Some("tool_observation(tree-sitter)".into()),
            reason: "symbol by meaning".into(),
            score,
            dedup: format!("{path}:{sl}"),
        });
    }
    let mut sem_used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (pi, proj) in projects.iter().enumerate() {
        let other_project = proj != &id.project_id;
        // ---- symbols (exact name / qualname / identifier) ----
        if want("symbol") {
            let cands: Vec<String> = tm.identifiers.iter().cloned().chain(tm.raw.iter().filter(|r| r.len() >= 3).cloned()).chain(tm.expanded.iter().cloned()).collect();
            for (ci, c) in cands.iter().enumerate() {
                let is_expanded = ci >= tm.identifiers.len() + tm.raw.iter().filter(|r| r.len() >= 3).count();
                let partial = is_expanded || c.len() >= 5;
                // exact (indexed) first; word-level partial match only when exact finds nothing
                let fq = fts_quote(&c.replace("::", " ").replace("->", " ").replace(['.', '\\'], " "));
                type Row = (String, String, String, Option<String>, i64, i64, String, String, String, i64);
                let run = |use_partial: bool| -> Result<Vec<Row>> {
                    let inner = if use_partial {
                        "SELECT rowid AS id FROM fts_sym WHERE fts_sym MATCH ?2 LIMIT 300"
                    } else {
                        "SELECT id FROM symbols WHERE scope=?1 AND name=?2 COLLATE NOCASE UNION SELECT id FROM symbols WHERE scope=?1 AND qualname=?2 COLLATE NOCASE LIMIT 200"
                    };
                    let sql = format!(
                        "SELECT s.name, s.qualname, s.kind, s.signature, s.start_line, s.end_line, s.object, cf.worktree_id, cf.path, cf.snap_seq
                         FROM ({inner}) ids CROSS JOIN symbols s ON s.id=ids.id CROSS JOIN current_files cf ON cf.object=s.object
                         CROSS JOIN worktrees w ON w.id=cf.worktree_id AND w.project_id=s.scope
                         WHERE s.scope=?1 LIMIT 40"
                    );
                    let mut q = st.conn.prepare_cached(&sql)?;
                    let arg: &dyn rusqlite::ToSql = if use_partial { &fq } else { c };
                    let v = q
                        .query_map(params![proj, arg], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?))
                        })?
                        .collect::<Result<Vec<Row>, _>>()?;
                    Ok(v)
                };
                let mut rows_v = run(false)?;
                if rows_v.is_empty() && partial {
                    rows_v = run(true)?;
                }
                let rows = rows_v.into_iter().map(Ok::<Row, anyhow::Error>);
                for r in rows {
                    let (name, qual, kind, sig, sl, el, obj, wt, path, sq) = r?;
                    if let Some(t) = as_of {
                        // a symbol answers "as of T" only if this exact file version was the one at T
                        let obj_s: &String = &obj;
                        let v = crate::snapshot::file_at(st, &wt, &path, None, Some(t))?;
                        if v.and_then(|v| v.object).as_ref() != Some(obj_s) {
                            continue;
                        }
                    }
                    if wt_filter && wt != id.worktree_id {
                        continue;
                    }
                    let exact = name.eq_ignore_ascii_case(c) || norm_qual(&qual) == norm_qual(c);
                    // a lexicon translation that happens to equal a symbol name is weaker evidence than the user's own word
                    let mut score = match (exact, is_expanded) {
                        (true, false) => 10.0,
                        (true, true) => 7.0,
                        (false, false) => 5.0,
                        (false, true) => 3.5,
                    };
                    let sig = sig.unwrap_or_default();
                    if it == Intent::Where {
                        score += 2.0;
                    }
                    if wt != id.worktree_id {
                        score -= 1.5;
                    }
                    if other_project {
                        score -= 2.0;
                    }
                    hits.push(Hit {
                        id: format!("sym:{}:{}", &obj[..12], qual),
                        kind: format!("symbol:{kind}"),
                        title: format!("{qual} ({path}:{sl}-{el})"),
                        text: format!("{qual} {path} {sig}"),
                        snippet: sig,
                        path: Some(path.clone()),
                        revision: None,
                        snapshot: Some(format!("S#{sq}")),
                        date: String::new(),
                        freshness: if wt == id.worktree_id { "current".into() } else { "current(other worktree)".into() },
                        provenance: Some("tool_observation(tree-sitter)".into()),
                        reason: format!("{} symbol \"{}\"{}", if exact { "exact" } else { "partial" }, c, if is_expanded { " (query expansion)" } else { "" }),
                        score,
                        dedup: format!("{path}:{sl}"),
                    });
                }
            }
        }
        // ---- paths ----
        if want("code") {
            for c in tm.raw.iter().filter(|c| c.len() >= 3) {
                let mut s = st.conn.prepare(
                    "SELECT cf.path, cf.worktree_id, cf.snap_seq, cf.status FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id
                     WHERE w.project_id=? AND lower(cf.path) LIKE '%'||lower(?)||'%' ORDER BY length(cf.path) LIMIT 10",
                )?;
                for r in s.query_map(params![proj, c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))? {
                    let (path, wt, sq, status) = r?;
                    if let Some(t) = as_of {
                        // the path must have existed (and not been deleted) at T
                        match crate::snapshot::file_at(st, &wt, &path, None, Some(t))? {
                            Some(v) if v.status != "deleted" => {}
                            _ => continue,
                        }
                    }
                    if wt_filter && wt != id.worktree_id {
                        continue;
                    }
                    let base = path.rsplit('/').next().unwrap_or(&path).to_lowercase();
                    let score = if base.starts_with(c.as_str()) { 7.0 } else { 4.0 } + if it == Intent::Where { 1.0 } else { 0.0 } - if wt != id.worktree_id { 1.5 } else { 0.0 };
                    hits.push(Hit {
                        id: format!("file:{path}@S#{sq}"),
                        kind: "path".into(),
                        title: path.clone(),
                        snippet: format!("status: {status}"),
                        path: Some(path.clone()),
                        revision: None,
                        snapshot: Some(format!("S#{sq}")),
                        date: String::new(),
                        freshness: "current".into(),
                        provenance: Some("tool_observation(scan)".into()),
                        reason: format!("path contains \"{c}\""),
                        score,
                        dedup: format!("{path}:path"),
                        text: path.clone(),
                    });
                }
            }
        }
        // ---- exact strings / hex via trigram ----
        if want("code") {
            for (needle, why) in tm.exact.iter().map(|e| (e.clone(), "exact string")).chain(tm.hex.iter().map(|h| (h.clone(), "hex constant"))).collect::<Vec<_>>() {
                if needle.chars().count() < 3 {
                    continue;
                }
                let mut s = st.conn.prepare(
                    "SELECT oi.object, (SELECT path FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id WHERE cf.object=oi.object AND w.project_id=oi.scope ORDER BY (cf.worktree_id=?3) DESC LIMIT 1)
                     FROM fts_tri JOIN object_index oi ON oi.oid=fts_tri.rowid WHERE fts_tri MATCH ?1 AND oi.scope=?2 LIMIT 400",
                )?;
                let Some(mexpr) = crate::indexer::trigram_match(&needle) else { continue };
                let rows: Vec<(String, Option<String>)> = s.query_map(params![mexpr, proj, id.worktree_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                let needle_l = needle.to_lowercase();
                let mut verified = 0;
                for (obj, path) in rows {
                    let Some(path) = path else { continue };
                    let Ok(data) = objects::get(&st.home, proj, &obj) else { continue };
                    // the position-less index is a filter: confirm the exact (case-insensitive) substring
                    if !String::from_utf8_lossy(&data).to_lowercase().contains(&needle_l) {
                        continue;
                    }
                    verified += 1;
                    if verified > 30 {
                        break;
                    }
                    let (snip, line) = code_snippet(&data, std::slice::from_ref(&needle));
                    hits.push(Hit {
                        id: format!("file:{path}#L{line}"),
                        kind: "code".into(),
                        title: format!("{path}:{line}"),
                        snippet: snip,
                        path: Some(path.clone()),
                        revision: Some(obj[..12].to_string()),
                        snapshot: None,
                        date: String::new(),
                        freshness: "current".into(),
                        provenance: Some("tool_observation(scan)".into()),
                        reason: format!("{why} \"{needle}\""),
                        score: 8.0,
                        dedup: format!("{path}:{line}"),
                        text: match_text(&path, &data),
                    });
                }
            }
        }
        // ---- FTS code (current + historical, reported separately) ----
        if want("code") && !all_terms.is_empty() {
            let mut q: Vec<String> = all_terms.iter().map(|t| fts_quote(t)).collect();
            for idn in &tm.identifiers {
                let parts: Vec<String> = idn.split(|c: char| c == '_' || c == ':').filter(|p| !p.is_empty()).map(|p| p.to_lowercase()).collect();
                if parts.len() > 1 {
                    q.push(format!("\"{}\"", parts.join(" ")));
                }
            }
            let mut s = st.conn.prepare(
                "SELECT oi.object, m.r FROM (SELECT rowid, bm25(fts_code) AS r FROM fts_code WHERE fts_code MATCH ?1 LIMIT 3000) m
                 JOIN object_index oi ON oi.oid=m.rowid WHERE oi.scope=?2 ORDER BY m.r LIMIT 40",
            )?;
            let rows: Vec<(String, f64)> = s.query_map(params![q.join(" OR "), proj], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            for (obj, bm) in rows {
                // current location(s)
                let cur: Option<(String, String, i64)> = st
                    .conn
                    .query_row(
                        "SELECT cf.path, cf.worktree_id, cf.snap_seq FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id WHERE cf.object=? AND w.project_id=? ORDER BY (cf.worktree_id=?) DESC LIMIT 1",
                        params![obj, proj, id.worktree_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let (path, freshness, snap, date, wt) = match cur {
                    Some((p, wt, sq)) => (p, if wt == id.worktree_id { "current".to_string() } else { "current(other worktree)".into() }, sq, String::new(), wt),
                    None => {
                        let h: Option<(String, i64, i64, String)> = st
                            .conn
                            .query_row(
                                "SELECT f.path, f.snap_seq, s.created_ms, f.worktree_id FROM file_states f JOIN snapshots s ON s.seq=f.snap_seq WHERE f.object=? ORDER BY f.snap_seq DESC LIMIT 1",
                                [&obj],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                            )
                            .optional()?;
                        match h {
                            Some((p, sq, ms, wt)) => (p, "historical".into(), sq, iso(ms), wt),
                            None => continue,
                        }
                    }
                };
                if wt_filter && wt != id.worktree_id {
                    continue;
                }
                if let Some(t) = as_of {
                    // must have been the version at T for that path
                    let v = crate::snapshot::file_at(st, &wt, &path, None, Some(t))?;
                    if v.and_then(|v| v.object) != Some(obj.clone()) {
                        continue;
                    }
                }
                let Ok(data) = objects::get(&st.home, proj, &obj) else { continue };
                let (snip, line, win_cov) = code_window(&data, &tm.groups);
                // concepts that meet within a few lines beat the same words scattered over a file
                let mut score = (-bm).clamp(0.0, 12.0) / 2.0 + 2.0 + 2.0 * win_cov;
                // the matching lines are where a symbol is defined (not a prototype, call site or mention)
                // ... and that symbol is one the query talks about
                let defined: Vec<String> = {
                    let mut q = st.conn.prepare_cached("SELECT qualname FROM symbols WHERE scope=?1 AND object=?2 AND start_line BETWEEN ?3 AND ?4 AND end_line>start_line LIMIT 4")?;
                    let v = q.query_map(params![proj, obj, line as i64 - 1, line as i64 + 1], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                    v
                };
                if defined.iter().any(|n| {
                    let h = Hay::new(n);
                    tm.groups.iter().any(|g| h.covers(g))
                }) {
                    score += 1.5;
                }
                if freshness == "historical" && as_of.is_none() {
                    score -= 2.0;
                }
                if wt != id.worktree_id {
                    score -= 1.5;
                }
                if it == Intent::Where {
                    score += 1.0;
                }
                if other_project {
                    score -= 2.0;
                }
                hits.push(Hit {
                    id: format!("file:{path}@S#{snap}#L{line}"),
                    kind: if freshness == "historical" { "code:historical".into() } else { "code".into() },
                    title: format!("{path}:{line}"),
                    snippet: snip,
                    path: Some(path.clone()),
                    revision: Some(obj[..12].to_string()),
                    snapshot: Some(format!("S#{snap}")),
                    date,
                    freshness,
                    provenance: Some("tool_observation(scan)".into()),
                    reason: format!("FTS: {}", all_terms.iter().take(5).cloned().collect::<Vec<_>>().join("|")),
                    score,
                    dedup: format!("{path}:{line}"),
                    text: match_text(&path, &data),
                });
            }
        }
        crate::util::mark("recall: code sources");
        // ---- memories & events ----
        // Inflection-tolerant: Serbian stems go in as prefix queries; hex constants and quoted strings as phrases.
        let mem_q: Vec<String> = tm.groups.iter().map(|g| group_match_expr(g, true)).filter(|e| !e.is_empty()).collect();
        if (want("memory") || want("event")) && (!mem_q.is_empty() || !sem_cands.is_empty()) {
            // Memories and events share one FTS table; query them separately so thousands of journal
            // events (long assistant messages) cannot crowd the few hundred memories out of the top-N.
            let mut rows: Vec<(String, String, f64, String)> = vec![];
            for (wanted, pat) in [(want("memory"), "memory:%"), (want("event"), "event:%")] {
                if !wanted || mem_q.is_empty() {
                    continue;
                }
                let mut s = st.conn.prepare_cached(
                    // project and kind come from the covering index ftsm_scope (store.rs): asking the FTS table for
                    // them would read the whole text of every match, thousands of random reads on a large store
                    "SELECT f.ref, f.kind, t.r, f.text FROM
                       (SELECT m.rowid AS id, bm25(fts_mem) r FROM fts_mem m CROSS JOIN fts_mem_content k INDEXED BY ftsm_scope ON k.id=m.rowid
                        WHERE fts_mem MATCH ?1 AND (k.c3=?2 OR k.c3 IS NULL) AND k.c1 LIKE ?3 ORDER BY r LIMIT 50) t
                     JOIN fts_mem f ON f.rowid=t.id ORDER BY t.r",
                )?;
                rows.extend(s.query_map(params![mem_q.join(" OR "), proj, pat], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?);
            }
            // questions a record answers count as words of the record itself
            let mut file_asks: Vec<(String, f64)> = vec![];
            let mut asked: Vec<(String, String, f64)> = vec![];
            for (wanted, k) in [(want("memory"), "memory"), (want("code") && as_of.is_none(), "file")] {
                if wanted && !mem_q.is_empty() {
                    let mut s = st.conn.prepare_cached(
                        "SELECT a.ref, a.kind, m.r FROM (SELECT rowid AS id, bm25(fts_ask) r FROM fts_ask WHERE fts_ask MATCH ?1) m CROSS JOIN asked a ON a.id=m.id
                         WHERE a.kind=?3 AND (a.project=?2 OR a.project IS NULL) ORDER BY m.r LIMIT 30",
                    )?;
                    asked.extend(s.query_map(params![mem_q.join(" OR "), proj, k], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?);
                }
            }
            for (rf, kind, bm) in asked {
                if kind == "file" {
                    file_asks.push((rf, bm));
                } else if let Some(r) = rows.iter_mut().find(|r| r.0 == rf) {
                    asked_base.insert(rf, (r.2 - bm).max(0.0) / 2.0);
                } else if let Ok((k, t)) = st.conn.query_row("SELECT 'memory:'||kind, title || char(10) || body || char(10) || COALESCE(rationale,'') FROM memories WHERE id=? AND tombstoned=0", [&rf], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                    asked_base.insert(rf.clone(), (-bm).clamp(0.0, 12.0) / 2.0);
                    rows.push((rf, k, 0.0, t));
                }
            }
            for (rf, kind, _) in &sem_cands {
                if kind == "file" && rf[5..].starts_with(proj.as_str()) && !file_asks.iter().any(|f| &f.0 == rf) {
                    file_asks.push((rf.clone(), 0.0));
                }
            }
            for (rf, bm) in file_asks {
                let Some(path) = rf.strip_prefix("file:").and_then(|x| x.strip_prefix(proj.as_str())).and_then(|x| x.strip_prefix(':')) else { continue };
                let row: Option<(i64, String)> = st
                    .conn
                    .query_row(
                        "SELECT cf.snap_seq, cf.worktree_id FROM current_files cf JOIN worktrees w ON w.id=cf.worktree_id WHERE w.project_id=?1 AND cf.path=?2 AND cf.status<>'deleted' ORDER BY (cf.worktree_id=?3) DESC LIMIT 1",
                        params![proj, path, id.worktree_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((sq, wt)) = row else { continue };
                if wt_filter && wt != id.worktree_id {
                    continue;
                }
                asked_base.insert(rf.clone(), (-bm).clamp(0.0, 12.0) / 2.0);
                asked_text.insert(rf.clone(), crate::asked::of(st, &rf).unwrap_or_default());
                let mut score = 1.0;
                if it == Intent::Where {
                    score += 1.5;
                }
                if wt != id.worktree_id {
                    score -= 1.5;
                }
                if other_project {
                    score -= 2.0;
                }
                // "which function …": the file was found by its purpose, its names say the rest
                let names: Vec<String> = {
                    let mut s = st.conn.prepare_cached(
                        "SELECT DISTINCT s.name FROM current_files cf JOIN symbols s ON s.object=cf.object AND s.scope=?1 WHERE cf.worktree_id=?2 AND cf.path=?3 ORDER BY s.start_line LIMIT 12",
                    )?;
                    let v = s.query_map(params![proj, wt, path], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
                    v
                };
                hits.push(Hit {
                    id: rf.clone(),
                    kind: "path".into(),
                    title: path.to_string(),
                    snippet: if names.is_empty() { String::new() } else { format!("defines: {}", names.join(", ")) },
                    path: Some(path.to_string()),
                    revision: None,
                    snapshot: Some(format!("S#{sq}")),
                    date: String::new(),
                    freshness: if wt == id.worktree_id { "current".into() } else { "current(other worktree)".into() },
                    provenance: Some("tool_observation(scan)".into()),
                    reason: "a question this file answers".into(),
                    score,
                    dedup: format!("{path}:path"),
                    text: path.to_string(),
                });
            }
            // semantic-only candidates: attached to the project they belong to (project-less ones to the first)
            for (rf, kind, _) in sem_cands.iter().filter(|c| c.1 != "file") {
                if sem_used.contains(rf) || rows.iter().any(|r| &r.0 == rf) {
                    continue;
                }
                let owner: Option<String> = if kind.starts_with("memory:") {
                    st.conn.query_row("SELECT project_id FROM memories WHERE id=?", [rf], |r| r.get(0)).ok().flatten()
                } else {
                    st.conn.query_row("SELECT project_id FROM events WHERE id=?", [rf], |r| r.get(0)).ok().flatten()
                };
                let mine = match &owner { Some(p) => p == proj, None => pi == 0 };
                if !mine {
                    continue;
                }
                let text: Option<String> = if kind.starts_with("memory:") {
                    st.conn.query_row("SELECT title || char(10) || body || char(10) || COALESCE(rationale,'') FROM memories WHERE id=? AND tombstoned=0", [rf], |r| r.get(0)).ok()
                } else {
                    st.conn.query_row("SELECT summary FROM events WHERE id=? AND tombstoned=0", [rf], |r| r.get(0)).ok()
                };
                if let Some(t) = text {
                    rows.push((rf.clone(), kind.clone(), 0.0, t));
                }
            }
            for r in &rows {
                if r.1.starts_with("memory:") {
                    if let Some(q) = crate::asked::of(st, &r.0) {
                        asked_text.insert(r.0.clone(), q);
                    }
                }
                sem_used.insert(r.0.clone());
            }
            let t_eff = as_of.unwrap_or(now);
            // (memory, lexical base, match text, reached through an outdated version)
            let mut mems: Vec<(crate::knowledge::Memory, f64, String, bool)> = vec![];
            for (rf, kind, bm, text) in rows {
                let base = (-bm).clamp(0.0, 12.0) / 2.0 + 1.0;
                if kind.starts_with("memory:") && want("memory") {
                    let m = st.conn.query_row(&format!("SELECT {MEM_COLS} FROM memories WHERE id=? AND tombstoned=0"), [&rf], mem_from_row).optional()?;
                    let Some(m) = m else { continue };
                    if wt_filter && m.scope == "worktree" && m.worktree_id.as_deref() != Some(id.worktree_id.as_str()) {
                        continue;
                    }
                    mems.push((m, base, text, false));
                } else if kind.starts_with("event:") && want("event") {
                    let ev: Option<(String, i64, Option<String>, Option<String>, String)> = st
                        .conn
                        .query_row("SELECT kind, observed_ms, git_head, worktree_id, provenance FROM events WHERE id=? AND tombstoned=0", [&rf], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                        })
                        .optional()?;
                    let Some((ek, ms, head, wt, prov)) = ev else { continue };
                    if let Some(t) = as_of {
                        if ms > t {
                            continue;
                        }
                    }
                    if wt_filter && wt.as_deref() != Some(id.worktree_id.as_str()) {
                        continue;
                    }
                    let mut score = base - 0.5;
                    if it == Intent::Tried && (ek == "tool_fail" || ek == "checkpoint") {
                        score += 3.0;
                    }
                    if it == Intent::Why && ek == "user_prompt" {
                        score += 1.0;
                    }
                    if tm.asks_failure && ek == "tool_fail" && it != Intent::Tried {
                        score += 3.5;
                    }
                    if tm.asks_prompt && ek == "user_prompt" {
                        score += 3.5;
                    }
                    let age_d = ((as_of.unwrap_or(now) - ms).max(0) as f64) / 86_400_000.0;
                    score += (-age_d / 14.0).exp();
                    if wt.as_deref() != Some(id.worktree_id.as_str()) {
                        score -= 0.5;
                    }
                    hits.push(Hit {
                        id: rf.clone(),
                        kind: format!("event:{ek}"),
                        title: one_line(&text, 140),
                        snippet: trunc(&text, 300),
                        path: None,
                        revision: head.as_ref().map(|r| r[..8.min(r.len())].to_string()),
                        snapshot: None,
                        date: iso(ms)[..16].replace('T', " "),
                        freshness: "historical-event".into(),
                        provenance: Some(prov),
                        reason: format!("FTS event ({ek})"),
                        score,
                        dedup: rf.clone(),
                        text,
                    });
                }
            }
            // A query phrased in the words of an outdated version must still surface the version that is
            // valid at T (now or as-of): follow the supersede chain by key.
            let mut pulled: Vec<(crate::knowledge::Memory, f64, String, bool)> = vec![];
            for (m, base, text, _) in &mems {
                let outdated = m.status == "superseded" && m.superseded_ms.map(|s| s <= t_eff).unwrap_or(as_of.is_none());
                if !outdated || m.created_ms > t_eff {
                    continue;
                }
                let cur = st
                    .conn
                    .query_row(
                        &format!("SELECT {MEM_COLS} FROM memories WHERE key=?1 AND tombstoned=0 AND created_ms<=?2 AND (superseded_ms IS NULL OR superseded_ms>?2) AND status NOT IN ('proposed','conflict') ORDER BY version DESC LIMIT 1"),
                        params![m.key, t_eff],
                        mem_from_row,
                    )
                    .optional()?;
                if let Some(c) = cur {
                    if c.id != m.id && !mems.iter().any(|x| x.0.id == c.id) && !pulled.iter().any(|x| x.0.id == c.id) {
                        let ctext = format!("{}\n{}\n{}\n{}", c.title, c.body, c.rationale.clone().unwrap_or_default(), text);
                        pulled.push((c, *base, ctext, true));
                    }
                }
            }
            mems.extend(pulled);
            for (m, base, text, via_old) in mems {
                let mut status = m.status.clone();
                if let Some(t) = as_of {
                    if m.created_ms > t {
                        continue;
                    }
                    status = if m.superseded_ms.map(|s| s > t).unwrap_or(true) && m.status != "conflict" && m.status != "proposed" { "active".into() } else { m.status.clone() };
                    if m.status == "superseded" && m.superseded_ms.map(|s| s <= t).unwrap_or(false) {
                        status = "superseded".into();
                    }
                }
                let mut score = base;
                score += match (it, m.kind.as_str()) {
                    (Intent::Why, "decision") => 4.0,
                    (Intent::Why, "constraint" | "failure_cause") => 2.5,
                    (Intent::Tried, "attempt" | "failure_cause") => 4.0,
                    (Intent::May, "constraint" | "instruction") => 4.0,
                    (Intent::May, "decision") => 1.5,
                    (Intent::Where, _) => -1.0,
                    _ => 0.5,
                };
                if tm.asks_failure && m.kind == "failure_cause" && it == Intent::General {
                    score += 1.5;
                }
                score += match (m.kind.as_str(), status.as_str()) {
                    ("instruction", "active") => 3.0,
                    (_, "active") => 1.0,
                    (_, "conflict") => 0.5,
                    (_, "proposed") => -0.5,
                    (_, "superseded") => -4.0,
                    _ => -2.0,
                };
                score += match m.provenance.as_str() {
                    "user_claim" => 1.0,
                    "tool_observation" => 1.0,
                    _ => 0.0,
                };
                let age_d = ((as_of.unwrap_or(now) - m.created_ms).max(0) as f64) / 86_400_000.0;
                score += 1.5 * (-age_d / 21.0).exp();
                if let Some(e) = m.expires_ms {
                    if e < as_of.unwrap_or(now) {
                        score -= 3.0;
                        status = format!("{status}(expired)");
                    }
                }
                // decided in another worktree: may not hold for the code in front of us
                let other_wt = m.worktree_id.is_some() && m.worktree_id.as_deref() != Some(id.worktree_id.as_str());
                if other_wt {
                    score -= 1.5;
                }
                let mut snippet = one_line(&m.body, 240);
                if let Some(r) = &m.rationale {
                    snippet = format!("rationale: {}{}", one_line(r, 200), if snippet.is_empty() { String::new() } else { format!(" · {snippet}") });
                }
                let alts = m.alternatives.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; ")).unwrap_or_default();
                if !alts.is_empty() {
                    snippet.push_str(&format!(" · rejected: {}", one_line(&alts, 140)));
                }
                hits.push(Hit {
                    id: m.id.clone(),
                    kind: format!("memory:{}", m.kind),
                    title: one_line(&m.title, 160),
                    snippet,
                    path: None,
                    revision: m.valid_rev.as_ref().map(|r| r[..8.min(r.len())].to_string()),
                    snapshot: m.valid_snap.map(|s| format!("S#{s}")),
                    date: date_of(m.created_ms),
                    freshness: status,
                    provenance: Some(m.provenance.clone()),
                    reason: format!(
                        "FTS memory ({}){}{}",
                        m.kind,
                        if via_old { ", current version of an outdated fact" } else { "" },
                        if other_wt { ", recorded in another worktree" } else { "" }
                    ),
                    score,
                    dedup: m.key.clone(),
                    text,
                });
            }
        }
    }
    crate::util::mark("recall: memories and events");
    // Intent- and coverage-aware re-ranking over all sources.
    let side_intent = matches!(it, Intent::Why | Intent::Tried | Intent::May);
    // a question about the user themself ("my editor", "what laptop does the user have", "koji je moj mejl")
    let qwords: Vec<String> = fold(a.query).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_string()).collect();
    let qjoined = format!(" {} ", qwords.join(" "));
    let personal_intent = {
        const P: &[&str] = &["i", "my", "me", "mine", "myself", "moj", "moja", "moje", "mog", "mom", "mene", "meni", "mi", "ja"];
        qwords.iter().any(|w| P.contains(&w.as_str()) || w.starts_with("korisnik"))
            || qjoined.contains(" the user ")
            || qjoined.contains(" user s ")
            || qjoined.contains(" i m ")
            // a Serbian first-person verb at the end ("… na kom laptopu radim")
            || qwords.last().map(|w| w.len() >= 5 && (w.ends_with("im") || w.ends_with("am"))).unwrap_or(false)
    };
    let personal_ids: std::collections::HashSet<String> = if personal_intent {
        let ids: Vec<&str> = hits.iter().filter(|h| h.kind.starts_with("memory")).map(|h| h.id.as_str()).collect();
        let mut out = std::collections::HashSet::new();
        for i in ids {
            if st.conn.query_row("SELECT scope='personal' FROM memories WHERE id=?", [i], |r| r.get::<_, bool>(0)).unwrap_or(false) {
                out.insert(i.to_string());
            }
        }
        out
    } else {
        Default::default()
    };
    // "When / how long …?": the expected answer is a time span or a date; candidates that contain one
    // are preferred (answer-type matching).
    // (plain word checks: hooks are short-lived processes and every regex compiles anew in each one)
    let asks_time = ["kada", "kad", "when"].iter().any(|w| qwords.iter().any(|x| x == w))
        || [" how long ", " koliko dugo ", " until when ", " since when "].iter().any(|p| qjoined.contains(p));
    static SPAN: OnceLock<Regex> = OnceLock::new();
    let span = || SPAN.get_or_init(|| {
        Regex::new(r"(?i)\b\d+\s*(?:s|ms|sec\w*|sekund\w*|min\w*|h|sat\w*|hours?|dan\w*|days?|nedelj\w*|weeks?|mesec\w*|meseci|months?|godin\w*|years?)\b|\b(?:19|20)\d\d-\d\d-\d\d\b|strtotime|expires?_?(?:at|in)?|ttl\b").unwrap()
    });
    // "Who …?": the answer names a person or an organisation (an e-mail address, "Name Surname")
    let asks_who = qwords.first().map(|w| ["ko", "koga", "kome", "who", "whom", "whose"].contains(&w.as_str())).unwrap_or(false)
        || [" sa kim ", " s kim ", " kod koga "].iter().any(|p| qjoined.starts_with(p));
    static WHO: OnceLock<Regex> = OnceLock::new();
    let who = || WHO.get_or_init(|| Regex::new(r"[\w.+-]+@[\w-]+\.[\w.]+|\b\p{Lu}\p{Ll}+ \p{Lu}\p{Ll}+(?:ić|ic|ović|ević)\b").unwrap());
    // how telling a word is among the questions is counted among the questions
    let asked_groups: Vec<Group> = if asked_text.is_empty() {
        vec![]
    } else {
        let mut g = tm.groups.clone();
        weigh_asked(st, &mut g);
        g
    };
    let mut leads: std::collections::HashSet<String> = Default::default();
    for h in hits.iter_mut() {
        if asks_time && span().is_match(&h.text) {
            h.score += 1.5;
        }
        if asks_who && h.kind.starts_with("memory") && who().is_match(&h.text) {
            h.score += 1.5;
        }
        let hay = Hay::new(&h.text);
        let own = coverage(&tm.groups, &hay);
        let own_sem = sem.get(&h.id).map(|c| crate::embed::sem_cov(*c)).unwrap_or(0.0);
        let mut ranked = [f64::MIN; 2];
        // first by the record itself, then with the questions written about it
        for pass in 0..2 {
        let (mut lex_cov, mut scov, mut base) = (own, own_sem, h.score);
        if pass == 1 {
            let Some(q) = asked_text.get(&h.id) else { break };
            lex_cov = coverage(&asked_groups, &Hay::new(&format!("{}\n{q}", h.text)));
            scov = scov.max(sem_q.get(&h.id).map(|c| crate::embed::sem_cov(*c)).unwrap_or(0.0));
            base += asked_base.get(&h.id).copied().unwrap_or(0.0);
        }
        // semantic closeness stands in for word coverage (paraphrase, other language)
        let cov = lex_cov.max(0.85 * scov);
        let mut s = base + if h.kind.starts_with("symbol") { 0.0 } else { 2.0 * scov };
        if personal_ids.contains(&h.id) {
            s += 2.5;
        }
        if pass == 0 && scov > 0.0 && lex_cov < 0.5 {
            h.reason = format!("{} · semantically close ({:.2})", h.reason, sem.get(&h.id).copied().unwrap_or(0.0));
        }
        let code_side = h.kind.starts_with("symbol") || h.kind == "path" || h.kind.starts_with("code");
        if code_side {
            if let Some(p) = &h.path {
                match (is_test_path(p), tm.wants_tests) {
                    (true, false) => s -= 3.0,
                    (true, true) => s += 2.0,
                    (false, true) => s -= 2.0,
                    (false, false) => {}
                }
            }
            // "why / what did we try / may I" is answered by recorded knowledge; code is supporting evidence
            if side_intent {
                s -= 2.5;
            }
            // a partially matching symbol that covers several query concepts ("cancel" + "order")
            if h.kind.starts_with("symbol") && h.reason.starts_with("partial") {
                s += 2.0 * cov;
            }
        } else if side_intent && h.kind.starts_with("memory") && tm.groups.iter().any(|g| g.needle.is_some() && hay.covers(g)) {
            // knowledge recorded about the very symbol/constant the question names
            s += 2.0;
        }
        ranked[pass] = if s > 0.0 { s * (0.15 + 0.85 * cov) } else { s };
        }
        // a question the model wrote is a lead, not evidence: a record found only through it is offered,
        // never presented as a confident answer
        h.score = ranked[0].max(lead(ranked[1]));
        if ranked[1] > ranked[0] && h.score > ranked[0] {
            h.reason = format!("{} · answers a similar question", h.reason);
            leads.insert(h.id.clone());
        }
        h.text = String::new();
    }
    crate::util::mark("recall: ranked");
    // "Where …?": a recorded fact that names the file it is about leads to that file (one hop in the
    // knowledge graph). The file inherits most of the fact's score, unless it already ranks higher.
    if it == Intent::Where && want("code") && as_of.is_none() {
        let mut mem_hits: Vec<(String, f64)> = hits.iter().filter(|h| h.kind.starts_with("memory")).map(|h| (h.id.clone(), h.score)).collect();
        mem_hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let mut extra: Vec<Hit> = vec![];
        for (mid, mscore) in mem_hits.into_iter().take(5) {
            if mscore <= 0.0 {
                continue;
            }
            let paths: Vec<String> = st
                .conn
                .query_row("SELECT revalidate FROM memories WHERE id=?", [&mid], |r| r.get::<_, Option<String>>(0))
                .ok()
                .flatten()
                .and_then(|j| serde_json::from_str::<Value>(&j).ok())
                .and_then(|v| v["paths"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()))
                .unwrap_or_default();
            for path in paths.into_iter().take(3) {
                let row: Option<(i64, String)> = st
                    .conn
                    .query_row(
                        "SELECT cf.snap_seq, cf.status FROM current_files cf WHERE cf.worktree_id=? AND cf.path=? AND cf.status<>'deleted'",
                        params![id.worktree_id, path],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((sq, status)) = row else { continue };
                let score = 0.95 * mscore;
                if let Some(h) = hits.iter_mut().chain(extra.iter_mut()).find(|h| h.path.as_deref() == Some(path.as_str())) {
                    if h.score < score {
                        h.score = score;
                        h.reason = format!("{} · the file recorded fact {mid} is about", h.reason);
                    }
                    continue;
                }
                extra.push(Hit {
                    id: format!("file:{path}@S#{sq}"),
                    kind: "path".into(),
                    title: path.clone(),
                    snippet: format!("status: {status}"),
                    path: Some(path.clone()),
                    revision: None,
                    snapshot: Some(format!("S#{sq}")),
                    date: String::new(),
                    freshness: "current".into(),
                    provenance: Some("tool_observation(scan)".into()),
                    reason: format!("the file recorded fact {mid} is about"),
                    score,
                    dedup: format!("{path}:path"),
                    text: String::new(),
                });
            }
        }
        hits.extend(extra);
    }
    // Dedup: keep best per dedup key; also collapse same path across sources.
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut seen_path_line: HashMap<String, usize> = HashMap::new();
    let mut uniq = vec![];
    for h in hits {
        if seen.contains_key(&h.dedup) {
            continue;
        }
        if let Some(p) = &h.path {
            let n = seen_path_line.entry(p.clone()).or_default();
            *n += 1;
            if *n > 2 {
                continue; // at most 2 results per file
            }
        }
        seen.insert(h.dedup.clone(), ());
        uniq.push(h);
    }
    // leads may not push the records with evidence of their own off the page
    if uniq.iter().filter(|h| leads.contains(&h.id)).count() > MAX_LEADS {
        let mut k = 0;
        let (first, rest): (Vec<Hit>, Vec<Hit>) = uniq.into_iter().partition(|h| {
            k += leads.contains(&h.id) as usize;
            !leads.contains(&h.id) || k <= MAX_LEADS
        });
        let cut = first.len().min(5);
        let mut it = first.into_iter();
        uniq = it.by_ref().take(cut).collect();
        let mut tail: Vec<Hit> = it.chain(rest).collect();
        tail.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());
        uniq.extend(tail);
    }
    let total = uniq.len();
    let mut out = vec![];
    let mut used = 0usize;
    let mut next = None;
    for (i, h) in uniq.into_iter().enumerate().skip(a.cursor) {
        let j = serde_json::to_value(&h)?;
        let t = est_tokens(&j.to_string());
        if (used + t > a.budget && !out.is_empty()) || out.len() >= a.limit {
            next = Some(i);
            break;
        }
        used += t;
        out.push(j);
    }
    let why = if it == Intent::Why { why_block(st, id, &tm, &projects[0]).unwrap_or(Value::Null) } else { Value::Null };
    crate::util::mark("recall: results chosen");
    let backlog = crate::indexer::backlog(st).unwrap_or(0);
    crate::util::mark("recall: backlog");
    let last_seq: i64 = st.conn.query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |r| r.get(0))?;
    let searchable = crate::indexer::cursor(st, "fts_events")?;
    tm.raw.truncate(12);
    Ok(json!({
        "results": out,
        "why": why,
        "total_candidates": total,
        "next_cursor": next,
        "intent": it,
        "terms": tm,
        "as_of": as_of.map(iso),
        "scope": a.scope,
        "tokens_used_est": used,
        "index_status": {"code_backlog_objects": backlog, "events_durable_seq": last_seq, "events_searchable_seq": searchable,
            "semantic": semantic_state},
        "reason": if out.is_empty() { Some("no evidence for the query in the allowed scope") } else { None },
        "millis": now_ms() - t0
    }))
}

pub fn render_text(v: &Value) -> String {
    let mut s = String::new();
    if let Some(w) = v["why"].as_object() {
        s.push_str(&format!("WHY {} ({}):\n", w["symbol"].as_str().unwrap_or(""), w["path"].as_str().unwrap_or("")));
        for d in w["decisions"].as_array().cloned().unwrap_or_default() {
            s.push_str(&format!(
                "  {} [{}] \"{}\"\n    rationale: {}\n    rejected: {}\n    code then: {} · {}\n",
                d["id"].as_str().unwrap_or(""),
                d["status"].as_str().unwrap_or(""),
                d["title"].as_str().unwrap_or(""),
                d["rationale"].as_str().unwrap_or("unknown (nobody stated it)"),
                d["alternatives"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; ")).filter(|x| !x.is_empty()).unwrap_or("(not recorded)".into()),
                d["code_then"]["snapshot"].as_str().unwrap_or("?"),
                d["code_changed_since"].as_bool().map(|c| if c { "CHANGED since then (diff below)" } else { "same as today" }).unwrap_or("unknown")
            ));
            if let Some(df) = d["diff"].as_str() {
                for l in df.lines().take(30) {
                    s.push_str(&format!("      {l}\n"));
                }
            }
        }
        if w["decisions"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
            s.push_str("  no recorded decision for this symbol — the reason is unknown\n");
        }
        for t in w["tests"].as_array().cloned().unwrap_or_default() {
            s.push_str(&format!("  test: `{}` {} {} [{}]\n", t["command"].as_str().unwrap_or(""), t["outcome"].as_str().unwrap_or(""), t["at"].as_str().unwrap_or(""), t["event"].as_str().unwrap_or("")));
        }
        s.push('\n');
    }
    for r in v["results"].as_array().cloned().unwrap_or_default() {
        s.push_str(&format!(
            "[{}] {} · {} · {} {}\n   {}\n   ({}{})\n",
            r["kind"].as_str().unwrap_or(""),
            r["title"].as_str().unwrap_or(""),
            r["id"].as_str().unwrap_or(""),
            r["freshness"].as_str().unwrap_or(""),
            r["date"].as_str().unwrap_or(""),
            r["snippet"].as_str().unwrap_or("").replace('\n', "\n   "),
            r["reason"].as_str().unwrap_or(""),
            r["provenance"].as_str().map(|p| format!(", provenance: {p}")).unwrap_or_default()
        ));
    }
    if s.is_empty() {
        s = format!("(no results: {})\n", v["reason"].as_str().unwrap_or(""));
    }
    if let Some(n) = v["next_cursor"].as_u64() {
        s.push_str(&format!("… more results: --cursor {n}\n"));
    }
    s
}


fn sym_src(st: &Store, scope: &str, obj: &str, qual: &str, path: &str) -> Option<String> {
    let d = objects::get(&st.home, scope, obj).ok()?;
    let r: Option<(i64, i64)> = st
        .conn
        .query_row("SELECT start_byte, end_byte FROM symbols WHERE scope=? AND object=? AND qualname=? LIMIT 1", params![scope, obj, qual], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .ok()
        .flatten();
    let (sb, eb) = match r {
        Some(x) => x,
        None => {
            // not indexed yet: extract on the fly (same tree-sitter code path)
            let s = crate::symbols::extract(crate::snapshot::lang_of(path), &d).into_iter().find(|x| x.qualname == qual)?;
            (s.start_byte as i64, s.end_byte as i64)
        }
    };
    Some(String::from_utf8_lossy(&d[sb as usize..(eb as usize).min(d.len())]).to_string())
}

/// "Why is this written like this?" — symbol → decisions (with rationale + rejected alternatives)
/// → code at decision time vs now → relevant test outcomes.
fn why_block(st: &Store, id: &Ident, tm: &Terms, proj: &str) -> Result<Value> {
    let cands: Vec<String> = tm.identifiers.iter().chain(tm.raw.iter()).cloned().collect();
    let mut found: Option<(String, String, String)> = None; // path, qualname, object
    for c in &cands {
        // current version first, then any stored version of a file that is still present
        let r: Option<(String, String, String)> = st
            .conn
            .query_row(
                // indexed name/qualname lookups first (an OR over both columns made SQLite walk every symbol: ~3 s per term at 3 M symbols)
                "SELECT cf.path, s.qualname, cf.object FROM (SELECT id FROM symbols WHERE scope=?2 AND name=?3 COLLATE NOCASE
                     UNION SELECT id FROM symbols WHERE scope=?2 AND qualname=?3 COLLATE NOCASE LIMIT 200) ids
                 CROSS JOIN symbols s ON s.id=ids.id
                 CROSS JOIN file_states f ON f.object=s.object AND f.worktree_id=?1
                 CROSS JOIN current_files cf ON cf.worktree_id=f.worktree_id AND cf.path=f.path
                 ORDER BY (cf.object=s.object) DESC, f.snap_seq DESC LIMIT 1",
                params![id.worktree_id, proj, c],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if r.is_some() {
            found = r;
            break;
        }
    }
    let Some((path, qual, cur_obj)) = found else { return Ok(Value::Null) };
    let name = qual.rsplit(['.', ':', '\\']).next().unwrap_or(&qual).to_string();
    let q = format!(
        "SELECT DISTINCT {MEM_COLS} FROM memories m WHERE m.project_id=?1 AND m.tombstoned=0 AND m.kind IN ('decision','constraint','failure_cause','attempt') AND (
            m.revalidate LIKE '%' || ?2 || '%' OR m.title LIKE '%' || ?3 || '%' OR m.body LIKE '%' || ?3 || '%'
            OR m.id IN (SELECT from_id FROM links WHERE rel='affects_symbol' AND (to_id LIKE '%' || ?3 || '%' OR to_id LIKE '%' || ?2 || '%')))
         ORDER BY m.created_ms DESC LIMIT 6"
    );
    let mems: Vec<crate::knowledge::Memory> = {
        let mut s = st.conn.prepare(&q.replace("DISTINCT id,", "DISTINCT m.id,"))?;
        s.query_map(params![proj, path, name], mem_from_row)?.collect::<Result<Vec<_>, _>>()?
    };
    let now_src = sym_src(st, proj, &cur_obj, &qual, &path).unwrap_or_default();
    let mut decisions = vec![];
    for m in mems {
        let then = m.worktree_id.as_ref().and_then(|w| crate::snapshot::file_at(st, w, &path, m.valid_snap, None).ok().flatten());
        let then_src = then.as_ref().and_then(|v| v.object.as_ref()).and_then(|o| sym_src(st, proj, o, &qual, &path));
        let changed = then_src.as_ref().map(|t| t != &now_src);
        let diff = match (&then_src, changed) {
            (Some(t), Some(true)) => Some(crate::cli::unified(t, &now_src, &format!("{qual} at {}", m.key), &format!("{qual} today"))),
            _ => None,
        };
        decisions.push(json!({"id": m.id, "key": m.key, "kind": m.kind, "status": m.status, "title": m.title, "rationale": m.rationale,
            "alternatives": m.alternatives, "provenance": m.provenance, "date": date_of(m.created_ms), "valid_rev": m.valid_rev,
            "code_then": {"snapshot": then.as_ref().map(|v| v.snap_id.clone()), "object": then.as_ref().and_then(|v| v.object.clone())},
            "code_changed_since": changed, "diff": diff}));
    }
    let mut s = st.conn.prepare(
        "SELECT command, outcome, ended_ms, (SELECT id FROM events WHERE seq=t.end_seq) FROM tool_calls t WHERE worktree_id=? AND is_test=1 AND outcome<>'running' ORDER BY ended_ms DESC LIMIT 3",
    )?;
    let tests: Vec<Value> = s
        .query_map([&id.worktree_id], |r| {
            Ok(json!({"command": r.get::<_, Option<String>>(0)?, "outcome": r.get::<_, String>(1)?, "at": r.get::<_, Option<i64>>(2)?.map(|x| iso(x)[..16].to_string()), "event": r.get::<_, Option<String>>(3)?}))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"symbol": qual, "path": path, "current_object": &cur_obj[..12], "decisions": decisions, "tests": tests,
        "note": if decisions.is_empty() { Some("no recorded decision; reason unknown") } else { None }}))
}

/// Time filter for recall results (F5.4): keep events and memories dated inside [from, to); code and
/// symbols are timeless here. Used for an explicit `when`, and for a period named in the question
/// itself ("what did we say last week about the cables").
pub fn filter_range(v: &mut Value, from: i64, to: i64, limit: usize) -> usize {
    let Some(arr) = v.get_mut("results").and_then(|r| r.as_array_mut()) else { return 0 };
    let before = arr.len();
    arr.retain(|h| {
        let k = h["kind"].as_str().unwrap_or("");
        if !(k.starts_with("memory") || k.starts_with("event")) {
            return false;
        }
        let d = h["date"].as_str().unwrap_or("");
        match crate::util::parse_iso(&d.replace(' ', "T")).or_else(|| crate::util::parse_iso(d.get(..10).unwrap_or(""))) {
            Some(t) => t >= from - 86_400_000 / 2 && t < to,
            None => false,
        }
    });
    arr.truncate(limit);
    let removed = before - arr.len();
    v["time_filter"] = json!({"from": crate::util::iso(from), "to": crate::util::iso(to)});
    removed
}

/// A period named in the question (a week or longer: "last week", "in November", "last 10 days").
pub fn period_in_query(q: &str, now: i64) -> Option<(i64, i64)> {
    let l = q.to_lowercase();
    let named = ["last week", "this week", "last month", "this month", "prošle nedelje", "prosle nedelje", "ove nedelje", "prošlog meseca", "proslog meseca", "ovog meseca", "last ", "poslednj", " in ", " u "];
    if !named.iter().any(|w| l.contains(w)) {
        return None;
    }
    let (a, b) = crate::context::range_of(q, now)?;
    if b - a >= 2 * 86_400_000 && b - a <= 400 * 86_400_000 { Some((a, b)) } else { None }
}

/// Recall restricted to a period. When the question names only the period ("what did we try in the last
/// 9 days"), there are no topic words to match: list what was recorded in that window instead, the kinds
/// the question asks about first.
pub fn recall_in_period(st: &Store, id: &Ident, a: &RecallArgs, from: i64, to: i64) -> Result<Value> {
    let limit = a.limit;
    let mut v = recall(st, id, &RecallArgs { limit: 50, ..*a })?;
    filter_range(&mut v, from, to, limit);
    if v["results"].as_array().map(|r| !r.is_empty()).unwrap_or(false) {
        return Ok(v);
    }
    let l = fold(a.query);
    let kinds: &[&str] = if ["try", "tried", "prob", "pokus", "attempt"].iter().any(|w| l.contains(w)) {
        &["attempt", "failure_cause"]
    } else if ["fail", "wrong", "broke", "bug", "pal", "puk", "naopak", "greš", "gres"].iter().any(|w| l.contains(w)) {
        &["failure_cause", "attempt"]
    } else if ["decid", "odluc", "odluč", "chose", "izabr"].iter().any(|w| l.contains(w)) {
        &["decision", "constraint"]
    } else {
        &["decision", "constraint", "failure_cause", "attempt", "fact", "procedure", "preference"]
    };
    let projects = projects_in_scope(st, id, a.scope);
    let ph = projects.iter().map(|p| format!("'{}'", p.replace('\'', ""))).collect::<Vec<_>>().join(",");
    let kl = kinds.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id, kind, title, created_ms, provenance FROM memories WHERE kind IN ({kl}) AND status='active' AND tombstoned=0 AND created_ms>=?1 AND created_ms<?2
         AND (project_id IS NULL{}) ORDER BY created_ms DESC LIMIT ?3",
        if ph.is_empty() { String::new() } else { format!(" OR project_id IN ({ph})") }
    );
    let mut q = st.conn.prepare(&sql)?;
    let rows: Vec<Value> = q
        .query_map(params![from, to, limit as i64], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "kind": format!("memory:{}", r.get::<_, String>(1)?), "title": r.get::<_, String>(2)?, "snippet": "",
                "date": date_of(r.get(3)?), "freshness": "active", "provenance": r.get::<_, String>(4)?, "reason": "recorded in the period the question names", "score": 5.0}))
        })?
        .flatten()
        .collect();
    v["results"] = json!(rows);
    v["note"] = json!("the question names only a period: everything recorded in it, newest first");
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hay_finds_words_and_camel_case_parts() {
        let h = Hay::new("parseHTTPHeader Čuvaj_ključeve retry2Count ABc, x");
        for w in ["parsehttpheader", "parse", "http", "header", "cuvaj", "kljucev", "retry2", "count", "retry2count", "abc"] {
            assert!(h.has_prefix(w, 3), "{w}");
        }
        assert!(h.has_prefix("x", 3) && !h.has_prefix("p", 3) && !h.has_prefix("zzz", 3) && !h.has_prefix("httpx", 3));
        assert_eq!(h.folded, "parsehttpheader cuvaj_kljuceve retry2count abc, x");
        assert!(!Hay::new("").has_prefix("a", 1));
    }
}

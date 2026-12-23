//! Deterministic extraction (no LLM, no cost, always on): clear statements in the user's own prompt
//! become memories right away — "remember that …", "always/never …" (a rule *proposal*), "my e-mail
//! is …", "reply in English", "remind me of … when …". Precision over recall: only sentence-initial, unambiguous forms.
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: &'static str,
    pub scope: &'static str,
    pub text: String,
}

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

static REMEMBER: OnceLock<Regex> = OnceLock::new();
static RULE: OnceLock<Regex> = OnceLock::new();
static MY: OnceLock<Regex> = OnceLock::new();
static REPLY: OnceLock<Regex> = OnceLock::new();
static NAME: OnceLock<Regex> = OnceLock::new();
static PREFER: OnceLock<Regex> = OnceLock::new();
static REMIND: OnceLock<Regex> = OnceLock::new();
static VAGUE: OnceLock<Regex> = OnceLock::new();

const PERSONAL_NOUNS: &[&str] = &[
    "email", "e-mail", "mail", "phone", "phone number", "name", "birthday", "timezone", "time zone", "address", "company", "role", "job", "title",
    "laptop", "computer", "desktop", "editor", "shell", "os", "github", "username", "handle", "website", "wife", "husband", "partner", "son", "daughter",
    "mejl", "imejl", "telefon", "broj telefona", "ime", "rođendan", "rodjendan", "adresa", "firma", "kompanija", "posao", "uloga", "računar", "racunar",
    "lapto", "editor", "sajt", "žena", "zena", "muž", "muz", "sin", "ćerka", "cerka", "vremenska zona",
];

fn clean(s: &str) -> String {
    s.trim().trim_end_matches(['.', '!', ',', ';']).trim().to_string()
}

fn first_upper(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Statements found in one prompt (at most 4).
pub fn statements(prompt: &str) -> Vec<Stmt> {
    let mut out = vec![];
    // sentences end at . ! ? followed by a space or the end ("ana.kovac@x.com" and "v1.2" stay whole); a
    // clause after a comma may carry its own statement ("I work from Belgrade, so my timezone is …")
    let mut sents: Vec<String> = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = prompt.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let end = c == '\n' || (matches!(c, '.' | '!' | '?') && chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(true));
        if end {
            sents.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    sents.push(cur);
    let mut clauses = vec![];
    for s in &sents {
        clauses.push(s.trim().to_string());
        if let Some((_, rest)) = s.split_once(", so ").or_else(|| s.split_once(", and ")).or_else(|| s.split_once(", pa ")).or_else(|| s.split_once(", i ")) {
            clauses.push(rest.trim().to_string());
        }
    }
    // every pattern starts with one of these words: skip compiling the regexes (a few ms in a
    // short-lived hook process) when no clause starts with one
    const LEADS: &[&str] = &[
        "please", "molim", "hey", "remember", "note", "keep", "zapamti", "upamti", "zabele", "imaj", "from", "always", "never", "don't", "do not",
        "ne diraj", "ne menjaj", "nemoj", "od sada", "uvek", "nikad", "my", "moj", "reply", "answer", "respond", "write", "talk", "odgovaraj",
        "call me", "zovem", "ja sam", "i ", "više", "vise", "volim", "ne volim", "preferiram",
        "podseti", "remind", "kad", "sledeć", "sledec", "next time", "when ",
    ];
    let starts = |c: &str| {
        let l = c.trim_start_matches(['-', '*', '•', ' ']).to_lowercase();
        LEADS.iter().any(|w| l.starts_with(w))
    };
    if !clauses.iter().any(|c| starts(c)) {
        return out;
    }
    let remember = re(&REMEMBER, r"(?i)^(?:please\s+|molim te\s+|hey\s+)?(?:remember|note down|keep in mind|zapamti|upamti|zabeleži|zabelezi|imaj na umu)\s*(?:that|da|:|,)?\s+(.+)$");
    let rule = re(&RULE, r"(?i)^(?:from now on|always|never|don't ever|do not ever|don't touch|do not touch|never touch|ne diraj|ne menjaj|nemoj da diraš|nemoj da diras|od sada(?: pa nadalje)?|uvek|nikad|nikada)\b[,:]?\s+(.+)$");
    let my = re(&MY, r"(?i)^(?:my|moj|moja|moje)\s+([\p{L} -]+?)\s+(?:is|are|je|su)\s+(.+)$");
    let reply = re(&REPLY, r"(?i)^(?:please\s+)?(?:(?:always\s+)?(?:reply|answer|respond|write|talk)(?: to me)?\s+(?:in|on)\s+(english|serbian|srpski|engleski|german|french|spanish|[a-z]+ish)\b.*|odgovaraj(?: mi)?(?: uvek)?\s+(?:na\s+)?(srpskom|engleskom|kratko|ukratko|detaljno)\b.*)$");
    let name = re(&NAME, r"(?i)^(?:my name is|call me|zovem se|ja sam)\s+([\p{Lu}][\p{L}'-]+(?:\s+[\p{Lu}][\p{L}'-]+)?)\s*$");
    let prefer = re(&PREFER, r"(?i)^(?:i (?:always )?prefer|i like|i hate|i don't like|više volim|vise volim|volim|ne volim|preferiram)\s+(.+)$");
    // a situation, not an hour: "podseti me na PDV kad budemo radili naplatu", "next time we deploy, remind me to …"
    let remind = re(&REMIND, r"(?i)^(?:(?:please\s+|molim te\s+)?(?:podseti me|remind me)\b.{3,}?\b(?:kad|kada|čim|cim|when|once|next time|(?:sledeć|sledec)\w*\s+put)\b.{4,}|(?:(?:sledeć|sledec)\w*\s+put(?:,?\s+kada?)?|kada?|next time|when)\b.{4,}\b(?:podseti me|remind me)\b.{4,})$");
    // "to", "that": what is meant stands elsewhere, the reading of the whole conversation will find it
    let vague = re(&VAGUE, r"(?i)\bpodseti me\s+(?:na\s+)?(?:to|ovo|toga|ovoga)\b|\bremind me\s+(?:of\s+|about\s+)?(?:that|this|it)\b|\b(?:\d+\s*(?:h|sati|sata|min\w*|hours?)|prođe|prodje|passes)\b");
    for raw in clauses.iter().map(|s| s.as_str()).filter(|s| !s.is_empty()) {
        if out.len() >= 4 || raw.contains('`') && raw.len() > 200 {
            break;
        }
        let s = raw.trim_start_matches(['-', '*', '•', ' ']);
        let n = s.chars().count();
        if !(8..=260).contains(&n) {
            continue;
        }
        if remind.is_match(s) {
            if !vague.is_match(s) && !s.ends_with('?') {
                out.push(Stmt { kind: "reminder", scope: "project", text: first_upper(&clean(s)) });
            }
        } else if let Some(c) = remember.captures(s) {
            let t = clean(&c[1]);
            let lt = t.to_lowercase();
            let personal = ["i ", "i'm", "my ", "me ", "ja ", "moj", "volim", "radim", "živim", "zivim"].iter().any(|p| lt.starts_with(p));
            let kind = if lt.contains("prefer") || lt.starts_with("i like") || lt.contains("volim") { "preference" } else { "fact" };
            out.push(Stmt { kind, scope: if personal { "personal" } else { "project" }, text: first_upper(&t) });
        } else if let Some(c) = reply.captures(s) {
            let _ = c;
            out.push(Stmt { kind: "preference", scope: "personal", text: first_upper(&clean(s)) });
        } else if let Some(c) = rule.captures(s) {
            // "always" in a question or a narrative ("it always fails") is not a rule: imperative only
            let body = c[1].to_lowercase();
            let narrative = ["fails", "breaks", "crashes", "happens", "returns", "puca", "pada", "se desi", "vraća"].iter().any(|w| body.contains(w));
            if !narrative {
                out.push(Stmt { kind: "instruction", scope: "project", text: first_upper(&clean(s)) });
            }
        } else if let Some(c) = name.captures(s) {
            out.push(Stmt { kind: "fact", scope: "personal", text: format!("The user's name is {}", clean(&c[1])) });
        } else if let Some(c) = my.captures(s) {
            let noun = c[1].trim().to_lowercase();
            if PERSONAL_NOUNS.contains(&noun.as_str()) && c[2].chars().count() <= 160 {
                out.push(Stmt { kind: "fact", scope: "personal", text: first_upper(&clean(s)) });
            }
        } else if let Some(c) = prefer.captures(s) {
            let _ = c;
            out.push(Stmt { kind: "preference", scope: "personal", text: first_upper(&clean(s)) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn k(p: &str) -> Vec<(&'static str, &'static str)> {
        statements(p).into_iter().map(|s| (s.kind, s.scope)).collect()
    }
    #[test]
    fn finds_clear_statements_only() {
        assert_eq!(k("Remember that the staging DB is reset every Sunday."), vec![("fact", "project")]);
        assert_eq!(k("zapamti da je produkcija na portu 8443"), vec![("fact", "project")]);
        assert_eq!(k("Remember: I prefer tabs over spaces"), vec![("preference", "personal")]);
        assert_eq!(k("Always run the tests with make check before committing"), vec![("instruction", "project")]);
        assert_eq!(k("uvek pokreni testove pre commita"), vec![("instruction", "project")]);
        assert_eq!(k("Don't touch the vendor/ folder, it is generated"), vec![("instruction", "project")]);
        assert_eq!(k("ne diraj migracije u db/legacy"), vec![("instruction", "project")]);
        assert_eq!(k("My email is ana@example.com"), vec![("fact", "personal")]);
        assert_eq!(k("moj mejl je ana@example.com"), vec![("fact", "personal")]);
        assert_eq!(k("Reply in English from now on"), vec![("preference", "personal")]);
        assert_eq!(k("odgovaraj mi na srpskom"), vec![("preference", "personal")]);
        assert_eq!(k("My name is Ana Kovač"), vec![("fact", "personal")]);
        assert_eq!(k("I prefer short answers with code first"), vec![("preference", "personal")]);
        assert_eq!(k("podseti me na PDV kad budemo radili naplatu"), vec![("reminder", "project")]);
        assert_eq!(k("Sledeći put kad budemo pravili račune, podseti me da proverimo PDV za Hrvatsku."), vec![("reminder", "project")]);
        assert_eq!(k("next time we deploy the shop, remind me to rotate the logs"), vec![("reminder", "project")]);
        assert!(k("podseti me na to kad budemo radili naplatu").is_empty(), "what is meant stands elsewhere");
        assert!(k("remind me of that when we work on billing").is_empty());
        assert!(k("podseti me kad prođe sat vremena da proverim peglu").is_empty(), "a time is not a situation");
        assert!(k("podseti me kako se pokreću testovi").is_empty());
        assert!(k("kad kliknem na dugme, ništa se ne desi").is_empty());
        // not statements
        assert!(k("my test is failing again, can you look?").is_empty());
        assert!(k("it always fails on CI").is_empty());
        assert!(k("Always fails when I run it").is_empty());
        assert!(k("do you remember what we did yesterday").is_empty());
        assert!(k("fix the bug in checkout").is_empty());
        assert!(k("my code is broken").is_empty());
        assert_eq!(statements("moj mejl je ana.kovac@shop-demo.com")[0].text, "Moj mejl je ana.kovac@shop-demo.com");
        assert_eq!(k("I work from Belgrade, so my timezone is Europe/Belgrade"), vec![("fact", "personal")]);
    }
}

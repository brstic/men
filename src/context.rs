//! Standing context: the user's profile ("who you are", personal scope — every session, every repo),
//! the project brief (what this project is, how it is run, tested and deployed, who and what it
//! involves) and the timeline ("what did we do on Dec 10"). Used by SessionStart, MCP and the UI.
use anyhow::Result;
use regex::Regex;
use rusqlite::params;
use serde_json::{Value, json};
use std::sync::OnceLock;

use crate::store::Store;
use crate::util::{date_of, est_tokens, one_line};

fn mem_rows(st: &Store, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<Value>> {
    let mut s = st.conn.prepare(sql)?;
    let v = s
        .query_map(p, |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "title": r.get::<_, String>(3)?,
                "body": r.get::<_, String>(4)?, "created_ms": r.get::<_, i64>(5)?, "importance": r.get::<_, f64>(6)?, "origin": r.get::<_, String>(7)?,
                "provenance": r.get::<_, String>(8)?, "reviewed": r.get::<_, i64>(9)? == 1, "status": r.get::<_, String>(10)?}))
        })?
        .flatten()
        .collect();
    Ok(v)
}

const COLS: &str = "id, key, kind, title, body, created_ms, importance, origin, provenance, reviewed, status";

/// Personal knowledge about the user, most important first.
pub fn profile(st: &Store, limit: usize) -> Result<Vec<Value>> {
    mem_rows(
        st,
        &format!("SELECT {COLS} FROM memories WHERE scope='personal' AND kind<>'reminder' AND status='active' AND tombstoned=0 ORDER BY importance DESC, created_ms DESC LIMIT ?"),
        &[&(limit as i64)],
    )
}

/// The project's standing facts: how it is built/run/deployed, constraints, key decisions.
pub fn brief(st: &Store, project: &str, limit: usize) -> Result<Vec<Value>> {
    mem_rows(
        st,
        &format!(
            "SELECT {COLS} FROM memories WHERE project_id=? AND status='active' AND tombstoned=0 AND kind IN ('fact','procedure','constraint','decision','preference')
             ORDER BY (kind IN ('procedure','constraint')) DESC, importance DESC, created_ms DESC LIMIT ?"
        ),
        &[&project, &(limit as i64)],
    )
}

fn lines_within(items: &[Value], budget: usize, header: &str) -> String {
    let mut out = vec![];
    let mut used = est_tokens(header);
    for m in items {
        let body = m["body"].as_str().filter(|b| !b.is_empty()).map(|b| format!(" — {}", one_line(b, 110))).unwrap_or_default();
        let l = format!(" - {} “{}”{}", m["key"].as_str().unwrap_or(""), one_line(m["title"].as_str().unwrap_or(""), 150), body);
        let t = est_tokens(&l);
        if used + t > budget {
            break;
        }
        used += t;
        out.push(l);
    }
    if out.is_empty() { String::new() } else { format!("{header}\n{}\n", out.join("\n")) }
}

/// Text for SessionStart: profile + brief + the people/servers this project involves.
pub fn session_text(st: &Store, project: &str, budget: usize) -> Result<String> {
    let p = profile(st, 40)?;
    let mut b = brief(st, project, 40)?;
    for m in b.iter_mut() {
        if m["kind"] == "procedure" {
            if let Some(note) = revalidate_procedure(st, &format!("{} {}", m["title"].as_str().unwrap_or(""), m["body"].as_str().unwrap_or(""))) {
                m["body"] = json!(format!("{} [{note}]", m["body"].as_str().unwrap_or("")).trim().to_string());
            }
        }
    }
    let mut s = String::new();
    s.push_str(&lines_within(&p, budget * 2 / 5, "About the user (personal, applies in every project):"));
    s.push_str(&lines_within(&b, budget * 2 / 5, "About this project (standing facts, procedures, constraints):"));
    let ents = project_entities(st, project, 8)?;
    if !ents.is_empty() {
        let l: Vec<String> = ents.iter().map(|e| format!("{} ({})", e["name"].as_str().unwrap_or(""), e["type"].as_str().unwrap_or(""))).collect();
        s.push_str(&format!("People and things in this project: {} — details: men_entity.\n", l.join(", ")));
    }
    Ok(s)
}

pub fn project_entities(st: &Store, project: &str, limit: usize) -> Result<Vec<Value>> {
    let mut s = st.conn.prepare(
        "SELECT e.id, e.type, e.name, e.summary, COUNT(*) n FROM entity_mentions em JOIN entities e ON e.id=em.entity_id
         WHERE em.project_id=? AND e.tombstoned=0 AND (e.origin<>'auto' OR e.mentions>=3) AND e.type IN ('person','organization','server','device','account','service','site','product')
         GROUP BY e.id ORDER BY (e.origin<>'auto') DESC, n DESC LIMIT ?",
    )?;
    let v = s
        .query_map(params![project, limit as i64], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "type": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "summary": r.get::<_, String>(3)?, "mentions": r.get::<_, i64>(4)?}))
        })?
        .flatten()
        .collect();
    Ok(v)
}

/// What happened between two instants (optionally one project, optionally matching text), per day.
pub fn timeline(st: &Store, project: Option<&str>, from_ms: i64, to_ms: i64, text: Option<&str>, limit: usize) -> Result<Value> {
    let like = text.map(|t| format!("%{}%", t.to_lowercase()));
    let mut s = st.conn.prepare(
        "SELECT e.id, e.kind, substr(e.summary,1,500), e.observed_ms, p.name, e.session_id FROM events e LEFT JOIN projects p ON p.id=e.project_id
         WHERE e.observed_ms BETWEEN ?1 AND ?2 AND e.tombstoned=0 AND (?3 IS NULL OR e.project_id=?3)
           AND e.kind IN ('user_prompt','remember','checkpoint','rule_confirmed','tool_fail','commit','release','deploy')
           AND (?4 IS NULL OR lower(e.summary) LIKE ?4)
         ORDER BY e.observed_ms LIMIT ?5",
    )?;
    let rows: Vec<(String, String, String, i64, Option<String>, Option<String>)> = s
        .query_map(params![from_ms, to_ms, project, like, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .flatten()
        .collect();
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for (id, kind, sum, ms, pname, _sid) in rows {
        if kind == "user_prompt" && (crate::util::is_synthetic_prompt(&sum) || sum.chars().count() < 12) {
            continue;
        }
        let d = date_of(ms);
        let item = json!({"id": id, "kind": kind, "text": one_line(&sum, 300), "at": crate::util::local_minute(ms), "project": pname});
        match days.last_mut() {
            Some((dd, v)) if *dd == d => v.push(item),
            _ => days.push((d, vec![item])),
        }
    }
    Ok(json!({"from": crate::util::iso(from_ms), "to": crate::util::iso(to_ms), "days": days.into_iter().map(|(d, v)| json!({"day": d, "items": v})).collect::<Vec<_>>()}))
}

/// Month names (Serbian and English, common inflections), matched as whole words: "mar" and
/// "mart"/"march" are March, "marketing" is not.
const MONTHS: &str = r"(jan(?:uar[aue]?|uary)?|feb(?:ruar[aue]?|ruary)?|mar(?:t[au]?|ch)?|apr(?:il[au]?)?|maj[au]?|may|jun[aue]?|jul[auy]?|avg(?:ust[au]?)?|aug(?:ust)?|sep(?:t(?:emb(?:ar|ra|ru|er))?)?|okt(?:ob(?:ar|ra|ru))?|oct(?:ober)?|nov(?:emb(?:ar|ra|ru|er))?|dec(?:emb(?:ar|ra|ru|er))?)\b\.?";

fn month_no(name: &str) -> Option<u32> {
    let p: String = name.chars().take(3).collect();
    Some(match p.as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "maj" | "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "avg" | "aug" => 8,
        "sep" => 9,
        "okt" | "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    })
}

/// Range (start, end) for a time expression in Serbian or English: "danas"/"today",
/// "juče"/"yesterday", "prošle nedelje"/"last week", "ove nedelje"/"this week",
/// "prošlog meseca"/"last month", "poslednja 3 dana"/"last 3 days", "10. dec"/"Dec 10",
/// "u novembru"/"in November"; otherwise whatever `util::parse_when` understands (one day).
pub fn range_of(when: &str, now: i64) -> Option<(i64, i64)> {
    static LAST_N: OnceLock<Regex> = OnceLock::new();
    static MONTH_FIRST: OnceLock<Regex> = OnceLock::new();
    static DAY_FIRST: OnceLock<Regex> = OnceLock::new();
    let l = when.trim().to_lowercase();
    let has = |ws: &[&str]| ws.iter().any(|w| l.contains(w));
    let day = 86_400_000;
    let off = crate::util::local_offset_ms(now);
    let today0 = ((now + off) / day) * day - off;
    if has(&["prekjuče", "prekjuce", "day before yesterday"]) {
        return Some((today0 - 2 * day, today0 - day));
    }
    if has(&["juče", "juce", "yesterday"]) {
        return Some((today0 - day, today0));
    }
    if l.is_empty() || has(&["danas", "today"]) {
        return Some((today0, now));
    }
    if has(&["prošle nedelje", "prosle nedelje", "prošle sedmice", "prosle sedmice", "last week", "previous week"]) {
        let wd = crate::util::weekday(now); // 0 = Monday
        let this_mon = today0 - wd * day;
        return Some((this_mon - 7 * day, this_mon));
    }
    if has(&["ove nedelje", "ove sedmice", "this week"]) {
        let wd = crate::util::weekday(now);
        return Some((today0 - wd * day, now));
    }
    if has(&["prošlog meseca", "proslog meseca", "last month", "previous month"]) {
        return Some((today0 - 60 * day, today0 - 30 * day + day));
    }
    // "poslednja 3 dana", "poslednjih 2 nedelje", "last 3 days", "past 2 weeks", "last 6 hours"
    let last_n = LAST_N.get_or_init(|| Regex::new(r"(?:poslednj\w*|last|past)\s+(\d+)\s*(\w*)").unwrap());
    if let Some(c) = last_n.captures(&l) {
        let n: i64 = c[1].parse().ok()?;
        let unit = &c[2];
        let span = if ["week", "nedelj", "sedmic", "w"].iter().any(|u| unit.starts_with(u)) {
            7 * day
        } else if ["hour", "sat", "h"].iter().any(|u| unit.starts_with(u)) {
            3_600_000
        } else {
            day
        };
        return Some((now - n * span, now));
    }
    let year_now: i64 = crate::util::date_of(now)[..4].parse().unwrap_or(2026);
    // one calendar day; without a year, a date still ahead means last year's
    let one_day = |y: Option<i64>, mon: u32, d: u32| -> Option<(i64, i64)> {
        let mut t0 = crate::util::parse_iso(&format!("{:04}-{mon:02}-{d:02}", y.unwrap_or(year_now)))? - off;
        if t0 > now && y.is_none() {
            t0 = crate::util::parse_iso(&format!("{:04}-{mon:02}-{d:02}", year_now - 1))? - off;
        }
        Some((t0, t0 + day))
    };
    // English order: "Dec 10", "December 10th, 2025"
    let month_first = MONTH_FIRST.get_or_init(|| Regex::new(&format!(r"\b{MONTHS}\s*(\d{{1,2}})(?:st|nd|rd|th)?\b(?:,?\s*(\d{{4}}))?")).unwrap());
    if let Some(c) = month_first.captures(&l) {
        let mon = month_no(&c[1])?;
        let d: u32 = c[2].parse().ok()?;
        return one_day(c.get(3).and_then(|y| y.as_str().parse().ok()), mon, d);
    }
    // "10. dec", "3 nov 2026", "10th of December", or a whole month: "u novembru", "in November"
    let day_first = DAY_FIRST.get_or_init(|| Regex::new(&format!(r"(?:\b(\d{{1,2}})(?:\.|st|nd|rd|th)?\s*(?:of\s+)?)?\b{MONTHS}(?:,?\s*(\d{{4}}))?")).unwrap());
    if let Some(c) = day_first.captures(&l) {
        let mon = month_no(&c[2])?;
        let y = c.get(3).and_then(|y| y.as_str().parse::<i64>().ok());
        if let Some(d) = c.get(1).and_then(|d| d.as_str().parse::<u32>().ok()) {
            return one_day(y, mon, d);
        }
        let yy = y.unwrap_or(year_now);
        let mut t0 = crate::util::parse_iso(&format!("{yy:04}-{mon:02}-01"))? - off;
        let mut y0 = yy;
        if t0 > now && y.is_none() {
            y0 = yy - 1;
            t0 = crate::util::parse_iso(&format!("{y0:04}-{mon:02}-01"))? - off;
        }
        let (ny, nm) = if mon == 12 { (y0 + 1, 1) } else { (y0, mon + 1) };
        let t1 = crate::util::parse_iso(&format!("{ny:04}-{nm:02}-01"))? - off;
        return Some((t0, t1.max(t0 + day)));
    }
    let t = crate::util::parse_when(when)?;
    let d0 = ((t + off) / day) * day - off;
    Some((d0, d0 + day))
}

#[cfg(test)]
mod tests {
    use super::range_of;
    use crate::util::{local_offset_ms, parse_iso};

    const DAY: i64 = 86_400_000;

    #[test]
    fn serbian_and_english_time_expressions() {
        // Sunday 2026-12-13, 12:00 local time
        let noon_utc = parse_iso("2026-12-13T12:00").unwrap();
        let now = noon_utc - local_offset_ms(noon_utc);
        let at = |date: &str| parse_iso(date).unwrap() - local_offset_ms(now);
        let today0 = at("2026-12-13");
        let r = |w: &str| range_of(w, now);

        assert_eq!(r("today"), Some((today0, now)));
        assert_eq!(r("danas"), r("today"));
        assert_eq!(r("yesterday"), Some((today0 - DAY, today0)));
        assert_eq!(r("juče"), r("yesterday"));
        assert_eq!(r("what did we do yesterday"), r("yesterday"));
        assert_eq!(r("day before yesterday"), Some((today0 - 2 * DAY, today0 - DAY)));
        assert_eq!(r("prekjuče"), r("day before yesterday"));

        assert_eq!(r("last week"), Some((at("2026-11-30"), at("2026-12-07"))));
        assert_eq!(r("prošle nedelje"), r("last week"));
        assert_eq!(r("this week"), Some((at("2026-12-07"), now)));
        assert_eq!(r("ove nedelje"), r("this week"));
        assert_eq!(r("last month"), r("prošlog meseca"));
        assert!(r("last month").is_some());

        assert_eq!(r("last 3 days"), Some((now - 3 * DAY, now)));
        assert_eq!(r("poslednja 3 dana"), r("last 3 days"));
        assert_eq!(r("past 3 days"), r("last 3 days"));
        assert_eq!(r("last 2 weeks"), Some((now - 14 * DAY, now)));
        assert_eq!(r("poslednje 2 nedelje"), r("last 2 weeks"));
        assert_eq!(r("last 6 hours"), Some((now - 6 * 3_600_000, now)));

        let dec10 = Some((at("2026-12-10"), at("2026-12-10") + DAY));
        assert_eq!(r("Dec 10"), dec10);
        assert_eq!(r("December 10th"), dec10);
        assert_eq!(r("on dec. 10"), dec10);
        assert_eq!(r("10 December"), dec10);
        assert_eq!(r("10th of December"), dec10);
        assert_eq!(r("10. dec"), dec10);
        assert_eq!(r("10. decembra"), dec10);
        assert_eq!(r("Dec 10, 2025"), Some((at("2025-12-10"), at("2025-12-10") + DAY)));
        // a date still ahead this year means last year's
        assert_eq!(r("Dec 20"), Some((at("2025-12-20"), at("2025-12-20") + DAY)));

        let november = Some((at("2026-11-01"), at("2026-12-01")));
        assert_eq!(r("in November"), november);
        assert_eq!(r("u novembru"), november);
        assert_eq!(r("November 2026"), november);
        assert_eq!(r("novembar 2026"), november);

        // a word that merely starts like a month is not one
        assert_ne!(r("marketing"), r("in March"));
    }
}

/// F6: a procedure that names a host (`ssh buildbox`, `user@1.2.3.4`) or a command is checked against
/// what actually happened: the last time a command with that host ran, and whether it worked.
/// Returns a short note only when it matters (failed last time, or not used for 30+ days).
pub fn revalidate_procedure(st: &Store, text: &str) -> Option<String> {
    static HOST: OnceLock<Regex> = OnceLock::new();
    let re = HOST.get_or_init(|| Regex::new(r"(?:\bssh\s+(?:-\S+\s+(?:\S+\s+)?)*(?:[\w.-]+@)?([\w.-]{3,})|\b[\w.-]+@((?:\d{1,3}\.){3}\d{1,3}|[\w-]+\.[\w.-]+))").unwrap());
    let c = re.captures(text)?;
    let host = c.get(1).or_else(|| c.get(2))?.as_str().trim_end_matches(['.', ',', ')', '`', '\'', '"']).to_string();
    let (ms, outcome): (i64, String) = st
        .conn
        .query_row(
            "SELECT COALESCE(ended_ms, started_ms), outcome FROM tool_calls WHERE tool_name='Bash' AND command LIKE '%'||?1||'%' AND outcome IN ('ok','fail') ORDER BY started_ms DESC LIMIT 1",
            [&host],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let days = (crate::util::now_ms() - ms) / 86_400_000;
    if outcome == "fail" {
        Some(format!("last command with {host} FAILED {days} d ago — verify before relying on it"))
    } else if days >= 30 {
        Some(format!("last successful use of {host}: {days} days ago"))
    } else {
        None
    }
}

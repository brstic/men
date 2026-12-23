//! Shared helpers: time, ids, hashing, token budgets, crash points.
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Test hook: MEN_FAKE_NOW_MS overrides the clock (used by acceptance tests to simulate weeks).
pub fn now_ms() -> i64 {
    if let Ok(v) = std::env::var("MEN_FAKE_NOW_MS") {
        if let Ok(n) = v.parse::<i64>() {
            return n;
        }
    }
    unix_ms()
}

fn days_to_civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn civil_to_days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = days_to_civil(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

/// Local wall-clock "YYYY-MM-DD HH:MM" for human CLI output (storage stays UTC).
pub fn local_minute(ms: i64) -> String {
    let t: libc::time_t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// Local UTC offset in ms (for grouping events by the user's calendar day).
pub fn local_offset_ms(ms: i64) -> i64 {
    let t: libc::time_t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm.tm_gmtoff as i64 * 1000
}

pub fn now_iso() -> String {
    iso(now_ms())
}

pub fn date_of(ms: i64) -> String {
    iso(ms)[..10].to_string()
}

/// The last moment of a calendar day ("YYYY-MM-DD") where the user is.
pub fn day_end(day: &str) -> Option<i64> {
    let utc = parse_iso(day.trim().get(..10)?)?;
    Some(utc - local_offset_ms(utc) + 86_399_999)
}

/// The ID a model meant: itself, or the only one that differs by a letter or two. (Copying sixteen random
/// characters, a model gets one wrong now and then; everything resting on that ID would be lost.)
pub fn meant<'a>(id: &str, among: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let a: Vec<char> = id.trim().chars().collect();
    let mut near: Vec<&str> = vec![];
    for x in among {
        if x == id.trim() {
            return Some(x);
        }
        let b: Vec<char> = x.chars().collect();
        if a.len() < 14 || a.len().abs_diff(b.len()) > 2 || a[..2] != b[..2] {
            continue;
        }
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut diag = std::mem::replace(&mut row[0], i + 1);
            for (j, cb) in b.iter().enumerate() {
                let up = row[j + 1];
                row[j + 1] = (diag + (ca != cb) as usize).min(up + 1).min(row[j] + 1);
                diag = up;
            }
        }
        if row[b.len()] <= 2 && !near.contains(&x) {
            near.push(x);
        }
    }
    (near.len() == 1).then(|| near[0])
}

/// weekday 0=Monday
pub fn weekday(ms: i64) -> i64 {
    let days = ms.div_euclid(86_400_000);
    (days + 3).rem_euclid(7)
}

/// Parse ISO timestamp (YYYY-MM-DD[THH:MM[:SS[.mmm]]][Z]) to ms.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = match s.split_once(['T', ' ']) {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let mut it = date.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut ms = civil_to_days(y, m, d) * 86_400_000;
    if let Some(t) = time {
        let mut parts = t.split(':');
        let h: i64 = parts.next()?.parse().ok()?;
        let mi: i64 = parts.next().unwrap_or("0").parse().ok()?;
        let sec: f64 = parts.next().unwrap_or("0").parse().ok()?;
        ms += h * 3_600_000 + mi * 60_000 + (sec * 1000.0) as i64;
    }
    Some(ms)
}

/// Human time expressions used by `as_of`: ISO, "now", "yesterday"/"juče", "3d", "2w", "12h",
/// "last tuesday"/"prošli utorak". Returns END of the referenced day for day-granular expressions.
pub fn parse_when(s: &str) -> Option<i64> {
    let now = now_ms();
    let l = s.trim().to_lowercase();
    let end_of_day = |ms: i64| ms.div_euclid(86_400_000) * 86_400_000 + 86_399_999;
    if l == "now" || l == "sada" {
        return Some(now);
    }
    if l == "yesterday" || l == "juče" || l == "juce" {
        return Some(end_of_day(now - 86_400_000));
    }
    if l == "today" || l == "danas" {
        return Some(end_of_day(now));
    }
    if let Some(n) = l.strip_suffix('d').and_then(|x| x.parse::<i64>().ok()) {
        return Some(now - n * 86_400_000);
    }
    if let Some(n) = l.strip_suffix('w').and_then(|x| x.parse::<i64>().ok()) {
        return Some(now - n * 7 * 86_400_000);
    }
    if let Some(n) = l.strip_suffix('h').and_then(|x| x.parse::<i64>().ok()) {
        return Some(now - n * 3_600_000);
    }
    let days = [
        ("monday", "ponedeljak"),
        ("tuesday", "utorak"),
        ("wednesday", "sreda"),
        ("thursday", "četvrtak"),
        ("friday", "petak"),
        ("saturday", "subota"),
        ("sunday", "nedelja"),
    ];
    for (i, (en, sr)) in days.iter().enumerate() {
        if l.contains(en) || l.contains(sr) || l.contains(&sr.replace('č', "c")) {
            let today = weekday(now);
            let mut back = (today - i as i64).rem_euclid(7);
            if back == 0 {
                back = 7; // "last tuesday" said on tuesday means a week ago
            }
            return Some(end_of_day(now - back * 86_400_000));
        }
    }
    if l.len() == 10 {
        return parse_iso(&l).map(end_of_day);
    }
    parse_iso(&l)
}

const B32: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("getrandom");
    u64::from_le_bytes(b)
}

/// Sortable id: PREFIX-<10 chars time><6 chars random>
pub fn new_id(prefix: &str) -> String {
    let t = unix_ms() as u64;
    let r = rand_u64();
    let mut s = String::with_capacity(prefix.len() + 17);
    s.push_str(prefix);
    s.push('-');
    for i in (0..10).rev() {
        s.push(B32[((t >> (i * 5)) & 31) as usize] as char);
    }
    for i in 0..6 {
        s.push(B32[((r >> (i * 5)) & 31) as usize] as char);
    }
    s
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// Conservative token estimate for mixed code / Serbian / English text.
/// Real tokenizers average ~3.5–4 bytes/token for English and less for code with symbols
/// or for UTF-8 diacritics; we use 3.0 bytes/token so we overestimate (safe side).
pub const TOKEN_ESTIMATE_ERROR: &str = "estimate: 1 token ≈ 3 bytes (conservative, typical error −10…−35%)";
pub fn est_tokens(s: &str) -> usize {
    s.len().div_ceil(3)
}

/// Truncate to at most `max` bytes at a char boundary.
pub fn trunc(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

pub fn one_line(s: &str, max: usize) -> String {
    let joined: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    trunc(&joined, max)
}

/// Named crash points for fault-injection tests: MEN_CRASH_AT=<name> aborts the process there.
pub fn crash_point(name: &str) {
    if let Ok(v) = std::env::var("MEN_CRASH_AT") {
        if v == name {
            eprintln!("men: injected crash at {name}");
            std::process::abort();
        }
    }
}

/// Most informative line of a failure output (assertion / error line), for short summaries.
pub fn salient_error(e: &str) -> String {
    static NAMED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let named = NAMED.get_or_init(|| {
        regex::Regex::new(r"(?x)
            \b[A-Z]\w*(?:Error|Exception|Failure)\b:\s*\S      # Python, JS, Java: TypeError: …
            | ^error(?:\[E\d+\]|\sTS\d+)?:\s*\S               # rustc, tsc
            | \bTS\d{4}:\s | \bpanicked\ at\b | ^panic:\s
            | ^\S+\.go:\d+:\d+:\s | ^fatal:\s | ^ModuleNotFound").unwrap()
    });
    let lines: Vec<&str> = e.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.chars().all(|c| c == '-' || c == '=')).collect();
    let find = |keys: &[&str]| lines.iter().rev().find(|l| {
        let x = l.to_lowercase();
        keys.iter().any(|k| x.contains(k)) && !x.starts_with("ran ") && !says_nothing(l)
    });
    // compilers put the cause first and a summary last; interpreters put the cause last
    let compiler = lines.iter().any(|l| l.starts_with("error[E") || l.contains(" error TS") || l.starts_with("error: could not compile"));
    let hit = |l: &&&str| named.is_match(l) && !says_nothing(l);
    let first = if compiler { lines.iter().find(hit) } else { lines.iter().rev().find(hit) };
    let pick = first
        .or_else(|| find(&["error:", "assertionerror", "assert", "panicked", "exception", "expected"]))
        .or_else(|| find(&["error", "fail", "not found", "denied"]))
        .or(lines.last())
        .map(|s| s.trim_start_matches("E ").trim().to_string())
        .unwrap_or_default();
    one_line(&pick, 160)
}

/// A line of an error output that reports a failure but not what failed: totals, "aborting", stack frames.
pub fn says_nothing(l: &str) -> bool {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(r"(?xi)
            could\ not\ compile | aborting\ due\ to | test\ failed,\ to\ rerun | ^error:\s*\d+\ (?:target|test)s?\ failed
            | during\ handling\ of\ the\ above | direct\ cause\ of\ the\ following | ^test\ result: | ^test(?:s|\ suites):\s*\d+
            | ^=*\s*\d+\ (?:failed|passed|failing|passing|errors?)\b | ^at\s\S.*[:)]\d* | ^npm\ (?:err|error|notice|warn)
            | ^expected(?:\ value\ to\ be|\ mock\ function\ .*)?:?$ | ^received:? | ^(?:\S+:\d+:\s*)?assertionerror:?$ | ^>?\s*\d+\s*\|
            | ^executed\ \d+\ tests? | ^\+\ actual\ -\ expected | \d+/\d+\ tests\ passed | ^expect\(received | test\ suite\ failed\ to\ run | ^for\ more\ information | ^ran\ all\ test | ^</ | ^assertionerror:\s*expected\ \{$
            | ^\(exit\ code\ 0\ through | evaluated\ to\ a\ falsy\ value:$ | expected\ values\ to\ be\ strictly\ (?:deep-)?equal:$ | ^import\s | ^question:\s | ^\d+:\s | ^\(timeout
            | ^process\ completed | ^command\ failed | ^make.*\*\*\* | ^exit\ (?:code|status)").unwrap()
    })
    .is_match(l.trim())
}

/// Text that arrives in the user role but was not typed by the user (compaction summaries,
/// harness notifications, slash-command wrappers). Never a "user request".
pub fn is_synthetic_prompt(t: &str) -> bool {
    let t = t.trim_start();
    t.starts_with("This session is being continued from a previous conversation")
        || t.starts_with('<')
        || t.starts_with("[Request interrupted")
        || t.starts_with("Caveat: The messages below")
        || t.starts_with("[SYSTEM NOTIFICATION")
        || t.starts_with("[Cross-session ")
        || t.starts_with("Another Claude session sent a message")
        || t.starts_with("A session-scoped Stop hook is now active")
        || t.starts_with("[Image:")
        || t.contains("<cross-session-message")
}

pub fn json_str(v: &serde_json::Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso_roundtrip() {
        let ms = 1_764_400_000_123;
        assert_eq!(parse_iso(&iso(ms)), Some(ms));
        let ids = ["E-01MAGZTYT69T6E8X", "E-01MAGZV4PW2C5MHW", "D-01MAGZTYT69T6E8X"];
        assert_eq!(meant("E-01MAGZYTT69T6E8X", ids), Some(ids[0]), "two letters swapped");
        assert_eq!(meant("E-01MAGZV4PW2C5MHW", ids), Some(ids[1]));
        assert_eq!(meant("E-01MAGZQQQQ9T6E8X", ids), None);
        assert_eq!(meant("E-01MAGZTYT69T6E8Y", ["E-01MAGZTYT69T6E8X", "E-01MAGZTYT69T6E8Z"]), None, "two are as near: neither");
        let end = day_end("2026-12-26").unwrap();
        assert!(local_minute(end) == "2026-12-26 23:59" && local_minute(end + 1) == "2026-12-27 00:00");
        assert_eq!(&iso(0)[..10], "1970-01-01");
    }
    #[test]
    fn the_line_that_says_what_failed() {
        assert_eq!(salient_error("error[E0308]: mismatched types\n --> src/a.rs:3:5\nerror: aborting due to 1 previous error\nerror: could not compile `x` (lib) due to 1 previous error"), "error[E0308]: mismatched types");
        assert_eq!(salient_error("E       TypeError: bad thing 'x'\n\ntests/a.py:4: TypeError\n==== 1 failed, 4 passed in 1.2s ===="), "TypeError: bad thing 'x'");
        assert_eq!(salient_error("thread 'a' panicked at src/x.rs:1:2:\ntest result: FAILED. 0 passed; 1 failed\nerror: test failed, to rerun pass `--lib`"), "thread 'a' panicked at src/x.rs:1:2:");
        assert_eq!(salient_error("AssertionError: header length mismatch\nnpm ERR! Test failed."), "AssertionError: header length mismatch");
        assert!(says_nothing("Tests: 1 failed, 3 skipped") && says_nothing("tests/a.py:41: AssertionError") && says_nothing("Executed 16 tests, with 5 failures (0 unexpected) in 320.2 seconds") && says_nothing("+ actual - expected") && !says_nothing("KeyError: 'bad index'"));
    }
    #[test]
    fn ids_sort() {
        let a = new_id("E");
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = new_id("E");
        assert!(a < b);
    }
}

/// `MEN_TIMING=1`: phase timings on stderr (ms since the process started), for latency work.
pub fn mark(label: &str) {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let t0 = *T0.get_or_init(std::time::Instant::now);
    if *ON.get_or_init(|| std::env::var_os("MEN_TIMING").is_some()) {
        eprintln!("[men timing] {:>8.2} ms  {label}", t0.elapsed().as_secs_f64() * 1000.0);
    }
}

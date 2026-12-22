//! Shell command classification: exploratory (read-only) vs test vs build/run, pipeline
//! exit-code reliability, and pass/fail verdicts read from test output.
//! Used to keep handoffs honest: a failed `grep` is not an open problem, and
//! `./build.sh test | tail` exiting 0 does not prove the tests passed.
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    Exploratory,
    Test,
    Work, // build / run / mutate
}

/// Split into `&&`/`||`/`;`/newline segments, each a list of `|` pipeline stages (quote-aware).
pub fn segments(cmd: &str) -> Vec<Vec<String>> {
    let mut segs: Vec<Vec<String>> = vec![];
    let mut stages: Vec<String> = vec![];
    let mut cur = String::new();
    let b: Vec<char> = cmd.chars().collect();
    let (mut i, mut sq, mut dq, mut heredoc_end): (usize, bool, bool, Option<String>) = (0, false, false, None);
    let mut depth = 0i32; // $( ... ) / ( ... )
    while i < b.len() {
        let c = b[i];
        if let Some(tag) = &heredoc_end {
            // swallow heredoc body until the terminator line
            // search in chars, not bytes: a body with non-ASCII text („…”, —, č) must not shift the cursor
            // into the next command (a byte offset used as a char index once turned `python3 - <<EOF … EOF;
            // node --test x` into the signature `python3 - --test`)
            let needle: Vec<char> = std::iter::once('\n').chain(tag.chars()).collect();
            let found = (i..b.len().saturating_sub(needle.len() - 1)).find(|&k| {
                b[k..k + needle.len()] == needle[..] && (k + needle.len() == b.len() || b[k + needle.len()] == '\n' || b[k + needle.len()] == ' ' || b[k + needle.len()] == ';')
            });
            match found {
                Some(k) => i = k + needle.len(),
                None => i = b.len(),
            }
            heredoc_end = None;
            continue;
        }
        if sq {
            if c == '\'' {
                sq = false;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if dq {
            if c == '\\' && i + 1 < b.len() {
                cur.push(c);
                cur.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                dq = false;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                sq = true;
                cur.push(c);
            }
            '"' => {
                dq = true;
                cur.push(c);
            }
            '\\' if i + 1 < b.len() => {
                if b[i + 1] == '\n' {
                    cur.push(' '); // line continuation
                } else {
                    cur.push(c);
                    cur.push(b[i + 1]);
                }
                i += 1;
            }
            // only $( … ) is opaque; a plain subshell "( a; b )" is split like top-level commands
            '(' if i > 0 && b[i - 1] == '$' => {
                depth += 1;
                cur.push(c);
            }
            ')' if depth > 0 => {
                depth -= 1;
                cur.push(c);
            }
            '(' | ')' | '{' | '}' if cur.trim().is_empty() || c == ')' || c == '}' => {
                cur.push(' ');
            }
            '<' if i + 1 < b.len() && b[i + 1] == '<' && depth <= 0 => {
                // heredoc: <<EOF, <<'EOF', <<-EOF
                let mut j = i + 2;
                if j < b.len() && b[j] == '-' {
                    j += 1;
                }
                while j < b.len() && b[j] == ' ' {
                    j += 1;
                }
                let mut tag = String::new();
                while j < b.len() && !b[j].is_whitespace() && !";&|".contains(b[j]) {
                    if b[j] != '\'' && b[j] != '"' {
                        tag.push(b[j]);
                    }
                    j += 1;
                }
                cur.push_str("<<HEREDOC");
                if !tag.is_empty() {
                    // rest of this line still belongs to the command; body starts after newline
                    let mut k = j;
                    while k < b.len() && b[k] != '\n' {
                        cur.push(b[k]);
                        k += 1;
                    }
                    i = k;
                    heredoc_end = Some(tag);
                    continue;
                }
                i = j;
                continue;
            }
            '|' if depth <= 0 => {
                if i + 1 < b.len() && b[i + 1] == '|' {
                    stages.push(std::mem::take(&mut cur));
                    segs.push(std::mem::take(&mut stages));
                    i += 1;
                } else {
                    stages.push(std::mem::take(&mut cur));
                }
            }
            '&' if depth <= 0 && i + 1 < b.len() && b[i + 1] == '&' => {
                stages.push(std::mem::take(&mut cur));
                segs.push(std::mem::take(&mut stages));
                i += 1;
            }
            ';' | '\n' if depth <= 0 => {
                stages.push(std::mem::take(&mut cur));
                segs.push(std::mem::take(&mut stages));
            }
            _ => cur.push(c),
        }
        i += 1;
    }
    stages.push(cur);
    segs.push(stages);
    segs.into_iter()
        .map(|s| s.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Shell-like word splitting (quotes group, backslash escapes); quotes are removed.
fn words(stage: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let (mut sq, mut dq, mut any) = (false, false, false);
    let mut it = stage.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' if !dq => {
                sq = !sq;
                any = true;
            }
            '"' if !sq => {
                dq = !dq;
                any = true;
            }
            '\\' if !sq => {
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !sq && !dq => {
                if !cur.is_empty() || any {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || any {
        out.push(cur);
    }
    out
}

/// Program name (basename) and remaining args, skipping env assignments and wrappers.
pub fn program(stage: &str) -> (String, Vec<String>) {
    // `x=$(cmd …)` runs cmd: classify the inner command
    let stage_owned;
    let mut stage = stage.trim();
    if let Some(pos) = stage.find("=$(") {
        if stage[..pos].chars().all(|c| c.is_alphanumeric() || c == '_') {
            stage_owned = stage[pos + 3..].trim_end_matches(')').to_string();
            stage = &stage_owned;
        }
    }
    let w = words(stage);
    let mut i = 0;
    // shell control flow: `for x in …`, `done`, `fi` run nothing themselves; `do cmd`/`then cmd`/`if cmd` run cmd
    if let Some(first) = w.first() {
        if matches!(first.as_str(), "for" | "select" | "case" | "done" | "fi" | "esac" | "function") {
            return (String::new(), vec![]);
        }
    }
    while i < w.len() && matches!(w[i].as_str(), "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!") {
        i += 1;
    }
    while i < w.len() {
        let t = &w[i];
        let is_assign = t.contains('=') && !t.starts_with('-') && t.split('=').next().map(|k| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')).unwrap_or(false);
        if is_assign || matches!(t.as_str(), "sudo" | "time" | "env" | "nohup" | "exec" | "command" | "nice" | "caffeinate") {
            i += 1;
            continue;
        }
        if t == "timeout" || t == "gtimeout" {
            i += 2;
            continue;
        }
        break;
    }
    if i >= w.len() {
        return (String::new(), vec![]);
    }
    let prog = w[i].rsplit('/').next().unwrap_or(&w[i]).to_string();
    (prog, w[i + 1..].to_vec())
}

const READONLY: &[&str] = &[
    "ls", "grep", "rg", "egrep", "fgrep", "find", "fd", "cat", "bat", "head", "tail", "wc", "awk", "echo", "printf", "file", "stat", "du", "df", "which",
    "type", "test", "[", "[[", "diff", "cmp", "sort", "uniq", "cut", "tr", "xxd", "hexdump", "od", "strings", "nm", "objdump", "readelf", "otool", "size",
    "jq", "yq", "tree", "pwd", "date", "printenv", "ps", "pgrep", "lsof", "sleep", "true", "false", "basename", "dirname", "realpath", "readlink", "shasum",
    "md5", "md5sum", "sha256sum", "cd", "export", "set", "unset", "source", ".", "less", "more", "column", "nl", "tac", "rev", "comm", "paste", "expr", "seq",
    "uname", "hostname", "whoami", "id", "sw_vers", "sysctl", "ioreg", "system_profiler", "lsusb", "ifconfig", "mdfind", "mdls", "plutil", "defaults",
    "sqlite3", "curl", "wget", "ping", "nc", "open", "xargs", "tee", "touch", "mkdir", "pushd", "popd", "wait", "kill", "pkill", "launchctl", "men",
];
const GIT_READONLY: &[&str] = &[
    "log", "show", "diff", "status", "branch", "rev-parse", "rev-list", "ls-files", "ls-tree", "blame", "describe", "remote", "check-ignore", "grep",
    "cat-file", "tag", "shortlog", "reflog", "worktree", "config", "stash", "merge-base", "name-rev", "for-each-ref", "count-objects", "fetch",
];

fn stage_readonly(stage: &str) -> bool {
    let (p, args) = program(stage);
    if p.is_empty() {
        return true;
    }
    if p == "git" {
        let sub = args.iter().find(|a| !a.starts_with('-') && !a.contains('/')).map(|s| s.as_str()).unwrap_or("");
        // `git -C path sub`
        let sub = if args.first().map(|a| a == "-C").unwrap_or(false) { args.get(2).map(|s| s.as_str()).unwrap_or("") } else { sub };
        return GIT_READONLY.contains(&sub);
    }
    if p == "sed" {
        return !args.iter().any(|a| a == "-i" || a.starts_with("-i"));
    }
    READONLY.contains(&p.as_str())
}

const RUNNERS: &[&str] = &[
    "cargo test", "cargo nextest", "pytest", "-m pytest", "-m unittest", "unittest discover", "npm test", "npm run test", "pnpm test", "yarn test", "jest",
    "vitest", "go test", "ctest", "phpunit", "mocha", "rspec", "gradle test", "gradlew test", "mvn test", "swift test", "dotnet test", "bun test", "deno test",
    "tox", "nox", "xcodebuild test",
];

fn test_word() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    // a path/arg component that is a test word: test, tests, bltest, test_x.py, x_test.go, x.spec.ts, check, selftest
    R.get_or_init(|| Regex::new(r"(?i)(^|[/_.:\-])(self|unit|bl|smoke|e2e|integration)?(tests?|spec|check)([/_.:\-]|$)|^test").unwrap())
}

/// Is this pipeline stage a test invocation? (never for read-only programs)
fn stage_is_test(stage: &str, rules: &[String]) -> bool {
    if stage_readonly(stage) {
        return false;
    }
    if stage.trim_start().starts_with('#') {
        return false; // a comment
    }
    let l = stage.to_lowercase();
    let (mut p, mut args) = program(stage);
    // `npx eslint …` is eslint
    if matches!(p.as_str(), "npx" | "bunx" | "pnpx") {
        while args.first().map(|a| a.starts_with('-')).unwrap_or(false) {
            args.remove(0);
        }
        if !args.is_empty() {
            p = args.remove(0);
        }
    }
    // `ssh host '…'`, `adb shell …`: what counts is the command that runs there
    if let Some(inner) = remote_command(&p, &args) {
        return analyze(&inner, rules).class == Class::Test;
    }
    if matches!(p.as_str(), "npm" | "pnpm" | "yarn" | "bun") && matches!(args.first().map(|a| a.as_str()), Some("add" | "install" | "i" | "remove" | "update")) {
        return false;
    }
    if matches!(p.as_str(), "scp" | "sftp" | "xcrun" | "security" | "openssl" | "adb" | "curl" | "wget" | "psql" | "mysql" | "sqlite3" | "rmdir") {
        return false;
    }
    // a runner name inside another program's arguments (`git commit -m "fix cargo test"`) is not a test run;
    // linters/formatters with a `check` subcommand are not tests; nor is compiling/listing tests without running
    // text editors/filters (`sed -i 's/ORCH_TEST_BAD/…/'`, `perl -pi`, `cat > x.test.ts <<EOF`) edit files, they never run tests
    if matches!(p.as_str(), "sed" | "gsed" | "perl" | "awk" | "gawk" | "cat" | "tee" | "patch" | "ed" | "ex" | "vi" | "vim" | "nano" | "install" | "mkdir" | "touch") {
        return false;
    }
    // an interpreter fed a script on stdin (`python3 - <<EOF`, `node -`) runs that script; its body is not seen here
    if matches!(p.as_str(), "python" | "python3" | "node" | "ruby" | "bash" | "sh" | "zsh" | "perl" | "php") && args.first().map(|a| a == "-" || a.starts_with("<<")).unwrap_or(false) {
        return false;
    }
    if matches!(p.as_str(), "git" | "rm" | "mv" | "cp" | "ln" | "chmod" | "tar" | "zip" | "unzip" | "rsync" | "brew" | "docker" | "kill" | "echo" | "printf" | "gh"
        | "ruff" | "eslint" | "mypy" | "flake8" | "black" | "prettier" | "tsc" | "biome" | "pylint" | "clippy-driver")
    {
        return false;
    }
    // syntax checks and inline snippets run no tests
    if matches!(p.as_str(), "python" | "python3" | "node" | "ruby" | "php" | "bash" | "sh" | "zsh") {
        let flag = args.iter().take_while(|a| a.starts_with('-')).any(|a| matches!(a.as_str(), "--check" | "-c" | "-e" | "-p" | "--eval" | "--print" | "-l" | "-n" | "-r"));
        if flag || args.windows(2).any(|w| w[0] == "-m" && matches!(w[1].as_str(), "py_compile" | "compileall" | "json.tool" | "http.server" | "pip" | "venv")) || (p == "python3" || p == "python") && args.iter().take(2).any(|a| a == "-Ic") {
            return false;
        }
    }
    if l.contains("--no-run") || l.contains("--collect-only") || l.contains("--list-tests") {
        return false;
    }
    if RUNNERS.iter().any(|r| l.contains(r)) || rules.iter().any(|r| !r.is_empty() && l.contains(&r.to_lowercase())) {
        return true;
    }
    if matches!(p.as_str(), "rm" | "mv" | "cp" | "ln" | "chmod" | "git" | "tar" | "zip" | "unzip" | "rsync" | "brew" | "pip" | "pip3" | "npm" | "cargo" | "docker" | "kill") {
        // package/build managers: only explicit test subcommands (handled by RUNNERS) or `npm run <x test x>`
        if matches!(p.as_str(), "npm" | "pnpm" | "yarn" | "bun") {
            return args.iter().skip(1).take(1).any(|a| test_word().is_match(a));
        }
        return false;
    }
    if test_word().is_match(&p) {
        return true;
    }
    // interpreter/script/make with a test-looking target or script path. An interpreter runs only its first
    // argument; the rest is data for the script
    let interpreter = matches!(p.as_str(), "python" | "python3" | "node" | "ruby" | "php" | "bash" | "sh" | "zsh" | "tsx" | "ts-node" | "deno" | "bun");
    args.iter()
        .filter(|a| !a.starts_with('-') && !a.contains('=') && !a.starts_with('>') && !a.starts_with('<') && *a != "run")
        .take(if interpreter { 1 } else { 4 })
        .any(|a| looks_runnable(a) && test_word().is_match(a))
}

/// Could this argument name something that is run? Not a sentence, an address, a URL or a data file; and not a
/// helper that lives next to the tests (a bench rig, a fake server).
fn looks_runnable(a: &str) -> bool {
    static NOT: OnceLock<Regex> = OnceLock::new();
    let not = NOT.get_or_init(|| {
        Regex::new(r"(?i)\s|@|://|\\|\.(json|txt|log|csv|md|png|jpe?g|pdf|html?|ya?ml|toml|sql|db|apk|zip|gz)$|(^|/)[^/]*(bench|diag|server|driver|fixture|fake|mock)[^/]*$").unwrap()
    });
    !not.is_match(a)
}

/// The command an `ssh` stage runs on the other machine (None: not ssh, or an interactive login).
fn remote_command(prog: &str, args: &[String]) -> Option<String> {
    if prog != "ssh" {
        return None;
    }
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        // options with a separate value
        i += if args[i].len() == 2 && "bcDEeFIiJLlmOopQRSWw".contains(&args[i][1..]) { 2 } else { 1 };
    }
    // the host itself, then the command (none: nothing to classify, an empty command is read-only)
    Some(args.get(i + 1..).map(|r| r.join(" ")).unwrap_or_default())
}

/// `cmd; echo "exit $?"`: the printed code is the check's own result.
fn printed_exit(cmd: &str, output: &str) -> Option<i64> {
    static C: OnceLock<Regex> = OnceLock::new();
    static O: OnceLock<Regex> = OnceLock::new();
    let c = C.get_or_init(|| Regex::new(r#"echo\s+["']?[^"';&|\n]*\b(exit|rc|code|status|izlaz)\b[^"';&|\n]*\$(\?|\{PIPESTATUS\[0\]\}|pipestatus\[1\])"#).unwrap());
    let n = c.find_iter(cmd).count();
    if n == 0 {
        return None;
    }
    let o = O.get_or_init(|| Regex::new(r"(?mi)\b(?:exit|rc|code|status|izlaz)\b(?: code)?\s*[:=]?\s*(\d{1,3})\s*$").unwrap());
    let v: Vec<i64> = o.captures_iter(output).filter_map(|c| c[1].parse().ok()).collect();
    match v.as_slice() {
        [x] if n == 1 => Some(*x),
        // several echoes: which one belongs to the check does not matter when every one of them says 0
        v if v.len() >= n && v.iter().all(|x| *x == 0) => Some(0),
        _ => None,
    }
}

/// The file a check writes its output to (`node run.mjs > $S/ui.log 2>&1`), with the simple variables the
/// same command sets filled in. None when any part of the name is not known.
pub fn log_file(cmd: &str, rules: &[String], cwd: &std::path::Path) -> Option<std::path::PathBuf> {
    static VAR: OnceLock<Regex> = OnceLock::new();
    static SET: OnceLock<Regex> = OnceLock::new();
    let var = VAR.get_or_init(|| Regex::new(r"\$(?:\{(\w+)\}|(\w+))").unwrap());
    let set = SET.get_or_init(|| Regex::new(r#"(?:^|[;&\s])([A-Za-z_]\w*)=(?:"([^"`(]*)"|'([^']*)'|([^\s;&|"'`$()]+))"#).unwrap());
    let segs = segments(cmd);
    let stage = segs.iter().map(|s| &s[0]).find(|s| stage_is_test(s, rules))?;
    let w = words(stage);
    let name = w.iter().enumerate().find_map(|(i, t)| match t.trim_start_matches('1').trim_start_matches(">>").trim_start_matches('>') {
        "" if t.ends_with('>') => w.get(i + 1).cloned(),
        rest if (t.starts_with('>') || t.starts_with("1>")) && !rest.starts_with('&') => Some(rest.to_string()),
        _ => None,
    })?;
    let mut vars: std::collections::HashMap<String, String> = std::env::vars().filter(|(k, _)| k == "HOME" || k == "TMPDIR").collect();
    let fill = |t: &str, vars: &std::collections::HashMap<String, String>| -> Option<String> {
        let mut known = true;
        let r = var.replace_all(t, |c: &regex::Captures| {
            let k = c.get(1).or(c.get(2)).map(|m| m.as_str()).unwrap_or("");
            vars.get(k).cloned().unwrap_or_else(|| {
                known = false;
                String::new()
            })
        });
        known.then(|| r.to_string())
    };
    for c in set.captures_iter(cmd) {
        let v = c.get(2).or(c.get(3)).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
        if let Some(v) = fill(v, &vars) {
            vars.insert(c[1].to_string(), v);
        }
    }
    let f = fill(&name, &vars)?;
    if f.is_empty() || f.starts_with("/dev/") || f.contains(['*', '`', '(']) {
        return None;
    }
    let f = match f.strip_prefix("~/") {
        Some(r) => std::path::Path::new(vars.get("HOME")?).join(r),
        None => std::path::PathBuf::from(f),
    };
    Some(if f.is_absolute() { f } else { cwd.join(f) })
}

/// Verdict from the end of that file, if this very call wrote it. Nothing of its content is kept.
pub fn logged_verdict(file: &std::path::Path, since_ms: i64) -> Verdict {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> Option<String> {
        let m = std::fs::metadata(file).ok().filter(|m| m.is_file())?;
        let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
        if t + 1000 < since_ms {
            return None;
        }
        let mut f = std::fs::File::open(file).ok()?;
        f.seek(SeekFrom::Start(m.len().saturating_sub(4000))).ok()?;
        let mut b = vec![];
        f.take(4000).read_to_end(&mut b).ok()?;
        Some(String::from_utf8_lossy(&b).to_string())
    };
    read().map(|t| verdict(&t)).unwrap_or(Verdict::Unknown)
}

/// Verdict of one finished check: its output, and the exit code the command itself printed.
pub fn verdict_of(cmd: &str, output: &str) -> Verdict {
    match verdict(output) {
        Verdict::Unknown => match printed_exit(cmd, output) {
            Some(0) => Verdict::Pass,
            Some(_) => Verdict::Fail,
            None => Verdict::Unknown,
        },
        v => v,
    }
}

pub fn has_pipefail(cmd: &str) -> bool {
    cmd.contains("pipefail") || cmd.contains("PIPESTATUS")
}

#[derive(Debug, Clone)]
pub struct CmdInfo {
    pub class: Class,
    /// test segment is followed by a pipe without pipefail → exit code belongs to the last stage
    pub piped: bool,
    /// later segments run regardless (`;`) → overall exit code is not the test's
    pub signature: String,
}

pub fn analyze(cmd: &str, rules: &[String]) -> CmdInfo {
    let segs = segments(cmd);
    let mut class = Class::Exploratory;
    let mut piped = false;
    let mut signature = String::new();
    let n = segs.len();
    for (si, stages) in segs.iter().enumerate() {
        let first = &stages[0];
        if stage_is_test(first, rules) {
            class = Class::Test;
            // unreliable exit: piped into something else, or not the last segment joined by `;`
            // … or followed by `|| …`, which turns a failing test into exit 0
            if (stages.len() > 1 && !has_pipefail(cmd)) || (si + 1 < n && (cmd_joined_by_semicolon(cmd) || cmd.contains("||"))) {
                piped = true;
            }
            signature = sig(first);
            break;
        }
        if !stages.iter().all(|s| stage_readonly(s)) && class == Class::Exploratory {
            class = Class::Work;
            signature = sig(stages.iter().find(|s| !stage_readonly(s)).unwrap_or(first));
            if stages.len() > 1 && !has_pipefail(cmd) && !stage_readonly(first) {
                piped = true;
            }
        }
    }
    CmdInfo { class, piped, signature }
}

fn cmd_joined_by_semicolon(cmd: &str) -> bool {
    // crude: a `;` or newline outside quotes after the test segment makes later commands decide the exit code
    segments(cmd).len() > 1 && (cmd.contains(';') || cmd.contains('\n')) && !cmd.contains("set -e")
}

fn sig(stage: &str) -> String {
    let (p, args) = program(stage);
    // program + up to 3 leading args (redirections dropped): stable identity of "the same command"
    let mut a: Vec<String> = vec![];
    let mut skip = false;
    for x in &args {
        if skip {
            skip = false;
            continue;
        }
        if matches!(x.as_str(), ">" | ">>" | "2>" | "2>>" | "<" | "&>" | "1>") {
            skip = true; // operator + its target
            continue;
        }
        if x.contains('>') || x.contains('<') || x == "&" {
            continue;
        }
        a.push(x.clone());
        if a.len() >= 3 {
            break;
        }
    }
    format!("{p} {}", a.join(" ")).trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    Unknown,
}

/// Read a pass/fail verdict from test output. Failure markers dominate.
pub fn verdict(output: &str) -> Verdict {
    static FAIL: OnceLock<Regex> = OnceLock::new();
    static PASS: OnceLock<Regex> = OnceLock::new();
    static COUNT_FAIL: OnceLock<Regex> = OnceLock::new();
    static RATIO: OnceLock<Regex> = OnceLock::new();
    let fail = FAIL.get_or_init(|| {
        Regex::new(r"(?m)(\bFAILED\b|\bFAIL[:\]]|^FAIL\b|AssertionError|panicked at|Traceback \(most recent call last\)|error\[E\d+\]|^not ok \d+|Segmentation fault|\bfatal error:|: error:|^error:|\bERROR:|✖|✗|\*\* TEST FAILED|encountered an error|^\s*Failed \S|^JSON error)").unwrap()
    });
    // "2 failed", and the label-first form of TAP/node reporters: "fail 2", "failures: 3"
    let count_fail = COUNT_FAIL.get_or_init(|| Regex::new(r"(?i)(\b([1-9]\d*)\s+(failed|failures?|errors?|failing)\b|\b(fail|failed|failures|errors)\b\s*[:=]?\s+[1-9]\d*\b)").unwrap());
    let pass = PASS.get_or_init(|| {
        Regex::new(r"(?mi)(^OK\b|\bOK \(|\b\d+ passed\b|\b0 failed\b|test result: ok|\ball \d* ?tests? passed|\bPASS(ED)?\b|\btests? passed\b|✓|✔|\bTEST SUCCEEDED\b|\bwith 0 failures\b|\b0 (?:problems|missing/broken|errors|failures)\b|\bmissing 0\b|\bsuccess(ful(ly)?)?\b)").unwrap()
    });
    let ratio = RATIO.get_or_init(|| Regex::new(r"(?i)\b(\d{1,5})\s*(?:/|od|of|out of)\s*(\d{1,5})\b").unwrap());
    // Serbian test output ("29 od 29 testova prošlo", "83 provera, 0 ne prolazi", "PAO test_x")
    static SR_COUNT: OnceLock<Regex> = OnceLock::new();
    static SR_FAIL: OnceLock<Regex> = OnceLock::new();
    static SR_PASS: OnceLock<Regex> = OnceLock::new();
    let sr_count = SR_COUNT.get_or_init(|| Regex::new(r"(?i)\b(\d+)\s+(ne prolazi|ne prolaze|palo|pala|pao|neuspe[sš]n\w*|gre[sš]\w+)").unwrap());
    let sr_fail = SR_FAIL.get_or_init(|| Regex::new(r"(?m)(^PAO\b|^PALO\b|(?i:\bni(je|su) pro[sš]\w+)|^GRE[SŠ]KA\b)").unwrap());
    let sr_pass = SR_PASS.get_or_init(|| Regex::new(r"(?i)(\bpro[sš]ao\b|\bpro[sš]lo\b|\bpro[sš]la\b|\bsvi testovi prolaze|\buspe[sš]no\b)").unwrap());
    let mut sr_zero_fail = false;
    for c in sr_count.captures_iter(output) {
        if c[1].parse::<u64>().unwrap_or(0) > 0 {
            return Verdict::Fail;
        }
        sr_zero_fail = true;
    }
    if fail.is_match(output) || count_fail.is_match(output) || sr_fail.is_match(output) {
        return Verdict::Fail;
    }
    let mut ratio_pass = false;
    for c in ratio.captures_iter(output) {
        let (a, b): (u64, u64) = (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0));
        // "(2/3)" / "[2/3]" is a progress counter of a runner (nextest, ninja), not a tally
        let m = c.get(0).unwrap();
        if matches!((output[..m.start()].chars().last(), output[m.end()..].chars().next()), (Some('(' | '['), Some(')' | ']'))) {
            continue;
        }
        if b > 0 && a < b && b < 100_000 && looks_like_test_ratio(output, c.get(0).unwrap().start()) {
            return Verdict::Fail;
        }
        if b > 0 && a == b {
            ratio_pass = true;
        }
    }
    if pass.is_match(output) || ratio_pass || sr_zero_fail || sr_pass.is_match(output) {
        return Verdict::Pass;
    }
    Verdict::Unknown
}

fn looks_like_test_ratio(out: &str, at: usize) -> bool {
    // only count "a/b" as a test tally if the same line talks about tests/pass/ok
    let line_start = out[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = out[at..].find('\n').map(|i| at + i).unwrap_or(out.len());
    let l = out[line_start..line_end].to_lowercase();
    ["test", "pass", "ok", "check", "case", "prov", "proš", "pros"].iter().any(|k| l.contains(k))
}

/// Trivial prompts are poor task titles ("jel radi?", "nastavi", "ok").
pub fn is_trivial_prompt(p: &str) -> bool {
    let t = p.trim();
    let n = t.split_whitespace().count();
    if n < 4 || t.chars().count() < 18 {
        return true;
    }
    let l = t.to_lowercase();
    if l.starts_with("men ") || l.contains("povezan na men") || l.starts_with('/') {
        return true;
    }
    n <= 6 && t.ends_with('?')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(c: &str) -> CmdInfo {
        analyze(c, &[])
    }


    #[test]
    fn verdict_from_the_log_a_check_wrote() {
        let d = std::env::temp_dir().join(format!("men-log-{}", crate::util::rand_u64()));
        std::fs::create_dir_all(&d).unwrap();
        let cmd = format!("SP={}; node tests/ui/run.mjs --out $SP/ui > $SP/ui.log 2>&1; ls", d.display());
        let f = log_file(&cmd, &[], &d).unwrap();
        assert_eq!(f, d.join("ui.log"));
        assert_eq!(logged_verdict(&f, 0), Verdict::Unknown);
        std::fs::write(&f, "✔ a\n✖ b\n").unwrap();
        assert_eq!(logged_verdict(&f, crate::util::now_ms() - 500), Verdict::Fail);
        // written before this call: says nothing about it
        assert_eq!(logged_verdict(&f, crate::util::now_ms() + 60_000), Verdict::Unknown);
        assert_eq!(log_file("node tests/run.mjs > $OTHER/x.log 2>&1", &[], &d), None);
        assert_eq!(log_file("python3 tests/test_a.py >/dev/null", &[], &d), None);
        assert_eq!(log_file("python3 tests/test_a.py 2>&1 | tail", &[], &d), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn next_to_tests_is_not_a_test() {
        let t = |c: &str| analyze(c, &[]).class == Class::Test;
        for c in ["# read-only test: choose it", "node --check tests/ui/driver.cjs", "python3 -m py_compile tests/a.py", "npx eslint src/test/a.test.tsx", "./a.sh text \"Test reply from it\"",
            "./totp.sh a@b.test", "python3 tools/place.py x_check.json", "python3 firmware/tests/bench_boot_diag.py --x", "psql -d app_test -c 'select 1'", "zsh rd.sh --codex tests/fixtures/fake-login.mjs"] {
            assert!(!t(c), "{c}");
        }
        for c in ["node tests/ui/run.mjs --out x", "python3 -u tests/test_sim.py aud", "npx vitest run", "node --test test/a.test.ts", "node check.mjs 5", "tools/elm-sim/test_elm.sh", "timeout 600 node --test a.test.ts", "./build.sh bltest"] {
            assert!(t(c), "{c}");
        }
        let two = "python3 tests/a.py > a.log; echo \"a exit=$?\"; python3 tests/b.py > b.log; echo \"b exit=$?\"";
        assert_eq!(verdict_of(two, "a exit=0\nb exit=0"), Verdict::Pass);
        assert_eq!(verdict_of(two, "a exit=0\nb exit=1"), Verdict::Unknown);
        assert_eq!(verdict("Executed 117 tests, with 0 failures (0 unexpected)\n** TEST SUCCEEDED **"), Verdict::Pass);
        assert_eq!(verdict("✔ a (1ms)\n✖ b (2ms)"), Verdict::Fail);
        assert_eq!(verdict("✔ a (1ms)"), Verdict::Pass);
    }

    #[test]
    fn exploratory() {
        for c in [
            "cd ~/x && grep -n 'foo' a.cpp b.h; grep -r bar .",
            "ls -la src/target && wc -l src/*.c | tail -3",
            "cd /p && git log --oneline | head -5; git status --short",
            "sed -n 18,60p tests/test_sim.py | grep -n -E 'mfa_sim|Popen'",
            "find . -name '*.app' -type d 2>/dev/null | head; ls -d build*",
            "cat tests/test_x.py",
        ] {
            assert_eq!(a(c).class, Class::Exploratory, "{c}");
        }
    }
    #[test]
    fn tests_detected() {
        for c in [
            "cd ~/p/firmware && ./build.sh test 2>&1 | tail -40",
            "./build.sh bltest",
            "python3 -m unittest test_uploader",
            "python3 tests/test_sim.py",
            "make flash-test",
            "cargo test --release",
            "npm run test:unit",
            "cd fw && sed -n 20,40p build.sh; ./build.sh bltest 2>&1 | tail -15",
            "./run_tests.sh",
            "pytest -q",
        ] {
            assert_eq!(a(c).class, Class::Test, "{c}");
        }
        assert!(a("./build.sh test 2>&1 | tail -40").piped);
        assert!(!a("./build.sh test").piped);
        assert!(!a("set -o pipefail; ./build.sh test | tail").piped);
        assert!(a("python3 t_test.py; echo done").piped);
        let q = a("FAKE_OUT='PAO  x\n27 od 29 testova' FAKE_RC=1 ./build.sh test 2>&1 | tail -40");
        assert_eq!((q.class.clone(), q.signature.as_str()), (Class::Test, "build.sh test"));
    }
    #[test]
    fn work_detected() {
        for c in ["clang -fsanitize=undefined x.c -o x", "python3 - <<'EOF'\nopen('a','w').write('x')\nEOF", "git commit -am x && git push", "./build.sh fw", "rm -rf build"] {
            assert_eq!(a(c).class, Class::Work, "{c}");
        }
        // heredoc body with shell-looking text must not confuse the splitter
        assert_eq!(a("python3 - <<'EOF'\nimport os; os.system('ls | grep test')\nEOF").class, Class::Work);
        assert_eq!(a("grep -n \"a && b | test\" file.txt").class, Class::Exploratory);
        assert_eq!(a("cd x; for d in tests/*/; do echo $d; head -5 $d/run.sh | grep '^#'; done").class, Class::Exploratory);
        assert_eq!(a("grep -n a b; f=$(grep -rln 'X::y' --include='*.cpp' .); echo $f").class, Class::Exploratory);
        let t = a("cp a b && (timeout 900 python3 tests/test_sim.py > out.txt 2>&1; echo \"exit $?\" >> out.txt); tail -8 out.txt");
        assert_eq!(t.class, Class::Test);
        assert!(t.piped);
        assert_eq!(t.signature, "python3 tests/test_sim.py");
        assert_eq!(a("python3 -m unittest test_up 2>&1 | tail").signature, "python3 -m unittest test_up");
        assert_eq!(a("mkdir -p x && \\\n  ls x").class, Class::Exploratory);
    }
    #[test]
    fn verdicts() {
        assert_eq!(verdict("Ran 3 tests in 0.1s\n\nOK"), Verdict::Pass);
        assert_eq!(verdict("Ran 1 test\n\nFAILED (failures=1)"), Verdict::Fail);
        assert_eq!(verdict("test result: ok. 10 passed; 0 failed"), Verdict::Pass);
        assert_eq!(verdict("test result: FAILED. 9 passed; 1 failed"), Verdict::Fail);
        assert_eq!(verdict("sim 29/29, bootloader 83/83 tests ok"), Verdict::Pass);
        assert_eq!(verdict("tests passed 28/29"), Verdict::Fail);
        assert_eq!(verdict("x.c:3:1: error: expected ';'"), Verdict::Fail);
        assert_eq!(verdict("building...\ndone"), Verdict::Unknown);
        assert_eq!(verdict("12 passed, 2 failed"), Verdict::Fail);
        assert_eq!(verdict("PROŠAO  auth_expires\n\n29 od 29 testova prošlo"), Verdict::Pass);
        assert_eq!(verdict("bl_test: 83 provera, 0 ne prolazi\nposle izmene jednog bita: odbijena"), Verdict::Pass);
        assert_eq!(verdict("27 od 29 testova prošlo"), Verdict::Fail);
        assert_eq!(verdict("bl_test: 83 provera, 2 ne prolazi"), Verdict::Fail);
        assert_eq!(verdict("PAO  vpp_short\nPROŠAO x"), Verdict::Fail);
    }
    #[test]
    fn remote_and_printed_exit() {
        assert_ne!(a("ssh -o ConnectTimeout=15 -p 3207 u@h 'uptime; pgrep -c php; tail -n 30 /var/log/a.log > /tmp/t.log; head -1 /tmp/t.log | cut -d\" \" -f4'").class, Class::Test);
        assert_eq!(a("ssh -p 22 u@h 'cd app && pytest -q'").class, Class::Test);
        assert_ne!(a("ssh u@h").class, Class::Test);
        assert_ne!(a("T=$(security find-generic-password -s my-api-test -w)").class, Class::Test);
        let c = "node tests/ui/run.mjs > ui.log 2>&1; echo \"exit $?\"";
        assert_eq!(verdict_of(c, "exit 0"), Verdict::Pass);
        assert_eq!(verdict_of(c, "exit 1"), Verdict::Fail);
        assert_eq!(verdict_of("node tests/run.mjs > ui.log; echo done", "exit 0"), Verdict::Unknown);
        assert_eq!(verdict_of("a_test; echo \"rc $?\"; b_test; echo \"rc $?\"", "rc 0\nrc 1"), Verdict::Unknown);
        // the output still decides when it says something
        assert_eq!(verdict_of(c, "2 failed\nexit 0"), Verdict::Fail);
    }
    #[test]
    fn trivial() {
        assert!(is_trivial_prompt("jel si povezan na men?"));
        assert!(is_trivial_prompt("nastavi"));
        assert!(!is_trivial_prompt("napravi mi ikonicu na desktopu za mf3 da mogu uvek da upalim najnoviju verziju"));
    }

    #[test]
    fn heredoc_with_non_ascii_body_and_text_editors() {
        let c = "python3 - <<'EOF'\np='a.ts' # „navodnici” — i č ć\ns=open(p).read().replace('x','y'); open(p,'w').write(s)\nEOF\nset -o pipefail; node --test packages/x/test/mind.test.ts 2>&1 | head";
        let i = a(c);
        assert_eq!(i.class, Class::Test);
        assert_eq!(i.signature, "node --test packages/x/test/mind.test.ts");
        let s = a("sed -i '' \"s/ORCH_TEST_BAD ? a : b/c/\" packages/orchestration/test/x.test.ts");
        assert_ne!(s.class, Class::Test);
        assert_ne!(a("cat > tests/e2e/x.test.ts <<'EOF'\ntest('a')\nEOF").class, Class::Test);
        assert_ne!(a("python3 - <<'EOF'\nprint('test')\nEOF").class, Class::Test);
        let m = a("sed -i '' 's/31/61/' packages/orchestration/test/routines-sleep.test.ts; node --test packages/orchestration/test/routines-sleep.test.ts");
        assert_eq!(m.class, Class::Test);
        assert_eq!(m.signature, "node --test packages/orchestration/test/routines-sleep.test.ts");
    }

    #[test]
    fn review_findings_2026_11_30() {
        use Verdict::*;
        // classification
        assert_ne!(analyze("git commit -m \"fix: make cargo test pass on CI\"", &[]).class, Class::Test);
        assert_ne!(analyze("ruff check src/", &[]).class, Class::Test);
        assert_ne!(analyze("cargo test --no-run", &[]).class, Class::Test);
        assert_eq!(analyze("cargo test", &[]).class, Class::Test);
        assert_eq!(analyze("./build.sh test", &[]).class, Class::Test);
        // `|| true` hides the exit code → verdict must come from the output
        let i = analyze("cargo test || true", &[]);
        assert!(i.class == Class::Test && i.piped);
        assert!(!analyze("cargo test", &[]).piped);
        // verdicts
        assert_eq!(verdict("ℹ tests 5\nℹ pass 3\nℹ fail 2\n"), Fail);
        assert_eq!(verdict("ℹ tests 5\nℹ pass 5\nℹ fail 0\n"), Pass);
        assert_eq!(verdict("Nije prošao test potpisa"), Fail);
        assert_eq!(verdict("2 testa nisu prošla"), Fail);
        assert_eq!(verdict("        PASS [   0.012s] (2/3) crate::tests::b\n     Summary [0.03s] 3 tests run: 3 passed, 0 skipped\n"), Pass);
        assert_eq!(verdict("29 od 29 testova prošlo"), Pass);
        assert_eq!(verdict("test result: FAILED. 1 passed; 1 failed; 0 ignored"), Fail);
    }
}

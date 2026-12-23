//! Reproducible corpus generator, performance benchmark and retrieval-quality evaluation.
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::util::{now_ms, trunc};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    /// log-normal size: median ~2.5 KB, long tail to ~1 MB
    fn size(&mut self) -> usize {
        let u1 = self.f().max(1e-12);
        let u2 = self.f();
        let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
        ((7.8 + 1.3 * z).exp() as usize).clamp(40, 1_000_000)
    }
}

const WORDS: &[&str] = &[
    "request", "response", "retry", "buffer", "packet", "session", "token", "client", "server", "queue", "cache", "index", "parse", "encode", "decode",
    "upload", "download", "config", "handler", "stream", "socket", "timeout", "backoff", "replay", "commit", "record", "schema", "migrate", "render",
    "layout", "widget", "account", "invoice", "payment", "report", "export", "import", "filter", "sort", "merge", "split", "checksum", "flash", "sector",
];

fn ident(r: &mut Rng) -> String {
    let a = WORDS[r.range(WORDS.len() as u64) as usize];
    let b = WORDS[r.range(WORDS.len() as u64) as usize];
    format!("{a}_{b}_{}", r.range(1000))
}

fn gen_source(r: &mut Rng, lang: &str, target: usize) -> String {
    let mut s = String::with_capacity(target + 200);
    while s.len() < target {
        let f = ident(r);
        let c = r.range(0xFFFF);
        match lang {
            "py" => s.push_str(&format!("def {f}(data, limit=0x{c:04X}):\n    \"\"\"{} {}\"\"\"\n    return [x for x in data if x < limit]\n\n", WORDS[r.range(40) as usize], WORDS[r.range(40) as usize])),
            "ts" | "js" => s.push_str(&format!("export function {f}(input: number[]): number {{\n  const LIMIT = 0x{c:04X};\n  return input.filter(x => x < LIMIT).length;\n}}\n\n")),
            "c" | "cpp" => s.push_str(&format!("int {f}(const unsigned char *buf, int len) {{\n    int acc = 0x{c:04X};\n    for (int i = 0; i < len; i++) acc ^= buf[i];\n    return acc;\n}}\n\n")),
            "php" => s.push_str(&format!("<?php\nfunction {f}($items) {{\n    return array_filter($items, fn($x) => $x < 0x{c:04X});\n}}\n\n")),
            "md" => s.push_str(&format!("## {f}\n\nNotes about {} and {} handling.\n\n", WORDS[r.range(40) as usize], WORDS[r.range(40) as usize])),
            _ => s.push_str(&format!("{{\"{f}\": {c}, \"name\": \"{}\"}}\n", WORDS[r.range(40) as usize])),
        }
    }
    s
}

pub fn gen_corpus(dir: &Path, files: usize, seed: u64) -> Result<Value> {
    if dir.exists() && fs::read_dir(dir)?.next().is_some() {
        bail!("{} is not empty", dir.display());
    }
    fs::create_dir_all(dir)?;
    let mut r = Rng(seed.max(1));
    let langs = ["py", "ts", "js", "c", "cpp", "php", "md", "json"];
    let mut bytes = 0usize;
    let mut dups = 0;
    let mut bins = 0;
    let mut last: Vec<(PathBuf, Vec<u8>)> = vec![];
    for i in 0..files {
        let d = format!("mod{:03}/sub{:02}", r.range(200), r.range(20));
        fs::create_dir_all(dir.join(&d))?;
        let roll = r.f();
        let (name, data): (String, Vec<u8>) = if roll < 0.05 && !last.is_empty() {
            dups += 1;
            let (p, d0) = &last[r.range(last.len() as u64) as usize];
            (format!("copy_{i}_{}", p.file_name().unwrap().to_string_lossy()), d0.clone())
        } else if roll < 0.08 {
            bins += 1;
            let n = r.size().min(200_000);
            let mut b = vec![0u8; n];
            for x in b.iter_mut() {
                *x = r.next() as u8;
            }
            (format!("asset_{i}.bin"), b)
        } else {
            let l = langs[r.range(langs.len() as u64) as usize];
            let sz = r.size().min(300_000);
            let w = WORDS[r.range(WORDS.len() as u64) as usize];
            (format!("{w}_{i}.{l}"), gen_source(&mut r, l, sz).into_bytes())
        };
        let p = dir.join(&d).join(&name);
        bytes += data.len();
        fs::write(&p, &data)?;
        if last.len() < 500 {
            last.push((p, data));
        } else {
            let k = r.range(500) as usize;
            last[k] = (p, data);
        }
    }
    fs::write(dir.join(".gitignore"), "build/\n*.log\n")?;
    fs::create_dir_all(dir.join("build"))?;
    fs::write(dir.join("build/out.log"), "ignored\n")?;
    let g = |a: &[&str]| Command::new("git").args(a).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::null()).status();
    g(&["init", "-q", "-b", "main"])?;
    g(&["-c", "user.email=b@example.invalid", "-c", "user.name=b", "add", "-A"])?;
    g(&["-c", "user.email=b@example.invalid", "-c", "user.name=b", "commit", "-qm", "corpus"])?;
    Ok(json!({"dir": dir, "files": files, "bytes": bytes, "duplicates": dups, "binary": bins, "seed": seed}))
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    (v[i] * 100.0).round() / 100.0
}

fn stats(mut v: Vec<f64>) -> Value {
    json!({"n": v.len(), "p50": pct(&mut v, 0.5), "p95": pct(&mut v, 0.95), "p99": pct(&mut v, 0.99), "max": pct(&mut v, 1.0)})
}

fn men() -> PathBuf {
    std::env::current_exe().unwrap()
}

fn run_timed(home: &Path, cwd: &Path, args: &[&str], stdin: &str) -> Result<(f64, String, i64)> {
    run_timed_in(home, cwd, args, stdin, true)
}

/// `alone`: the process does the work itself; otherwise the resident process may answer (it ignores
/// hooks that carry MEN_* settings of their own).
fn run_timed_in(home: &Path, cwd: &Path, args: &[&str], stdin: &str, alone: bool) -> Result<(f64, String, i64)> {
    let mut c = Command::new(men());
    c.args(args).current_dir(cwd).env("MEN_HOME", home).env_remove("MEN_IN_HOOK");
    if alone {
        c.env("MEN_NO_BACKGROUND", "1");
    }
    let t = Instant::now();
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    ch.stdin.take().unwrap().write_all(stdin.as_bytes())?;
    let o = ch.wait_with_output()?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    Ok((ms, String::from_utf8_lossy(&o.stdout).to_string(), max_rss_kb()))
}

fn max_rss_kb() -> i64 {
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_CHILDREN, &mut ru);
        // macOS reports bytes, Linux kilobytes
        if cfg!(target_os = "macos") { ru.ru_maxrss / 1024 } else { ru.ru_maxrss }
    }
}

fn du(p: &Path) -> u64 {
    let mut n = 0;
    let mut st = vec![p.to_path_buf()];
    while let Some(d) = st.pop() {
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                let m = match e.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if m.is_dir() {
                    if e.file_name() != ".git" {
                        st.push(e.path());
                    }
                } else {
                    n += m.len();
                }
            }
        }
    }
    n
}

fn env_info(home: &Path) -> Value {
    let sh = |c: &str| Command::new("sh").args(["-c", c]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    json!({
        "hardware": sh("sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo"),
        "cores": sh("sysctl -n hw.ncpu 2>/dev/null || nproc"),
        "memory_bytes": sh("sysctl -n hw.memsize 2>/dev/null || grep MemTotal /proc/meminfo"),
        "os": sh("sw_vers -productVersion 2>/dev/null || uname -sr"),
        "filesystem": sh(&format!("diskutil info \"$(df '{}' | tail -1 | awk '{{print $1}}')\" 2>/dev/null | grep -E 'Personality|Protocol|Solid' | tr -s ' ' | tr '\\n' ';' || df -T '{}' | tail -1", home.display(), home.display())),
        "durability": format!("SQLite WAL synchronous=FULL, fullfsync={} ; objects: fsync(F_FULLFSYNC on macOS) + rename + fsync dir", crate::store::durability() == "full"),
        "men_version": env!("CARGO_PKG_VERSION"),
    })
}

pub fn run(action: &str, args: &[String]) -> Result<()> {
    match action {
        "gen" => {
            let dir = PathBuf::from(args.first().context("men bench gen <dir> [files] [seed]")?);
            let n: usize = args.get(1).and_then(|x| x.parse().ok()).unwrap_or(10_000);
            let seed: u64 = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(42);
            println!("{}", serde_json::to_string_pretty(&gen_corpus(&dir, n, seed)?)?);
        }
        "run" => {
            let corpus = PathBuf::from(args.first().context("men bench run <corpus> <home> [reps]")?);
            let home = PathBuf::from(args.get(1).context("home dir")?);
            let reps: usize = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(200);
            let mode = args.get(3).cloned().unwrap_or_else(|| "full".into());
            let v = bench_run(&corpus, &home, reps, &mode)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        "ack" => {
            // in-process durable ACK cost (no process spawn)
            let home = PathBuf::from(args.first().context("home")?);
            let n: usize = args.get(1).and_then(|x| x.parse().ok()).unwrap_or(500);
            println!("{}", serde_json::to_string_pretty(&ack_bench(&home, n)?)?);
        }
        "classify" => {
            // dev aid: classify every recorded Bash command in a store (reads stdin lines if no db given)
            let db = rusqlite::Connection::open(args.first().context("db path")?)?;
            let mut s = db.prepare("SELECT command, outcome, COALESCE(error,'') FROM tool_calls WHERE command IS NOT NULL ORDER BY started_ms")?;
            let rows: Vec<(String, String, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
            let mut counts = std::collections::BTreeMap::new();
            for (c, o, _e) in &rows {
                let i = crate::cmdclass::analyze(c, &[]);
                *counts.entry(format!("{:?}/{}{}", i.class, o, if i.piped { "/piped" } else { "" })).or_insert(0) += 1;
                if i.class == crate::cmdclass::Class::Test || (o == "fail" && i.class != crate::cmdclass::Class::Exploratory) {
                    println!("{:?} {} piped={} sig=[{}] :: {}", i.class, o, i.piped, i.signature, crate::util::one_line(c, 150));
                }
            }
            println!("{counts:#?}");
        }
        "hooks" => {
            // whole hook processes on an existing store, with the resident encoder (search by meaning) and without
            let home = PathBuf::from(args.first().context("men bench hooks <home> <repo> [reps]")?);
            let repo = PathBuf::from(args.get(1).context("repo dir")?);
            let reps: usize = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(60);
            println!("{}", serde_json::to_string_pretty(&hooks_bench(&home, &repo, reps)?)?);
        }
        _ => bail!("men bench gen|run|ack|classify|hooks"),
    }
    Ok(())
}

const PROMPTS: &[&str] = &[
    "why did we switch the firmware signing", "gde se proverava potpis firmvera", "fix the cart total when the cart is empty",
    "zašto je timeout za upload 30 sekundi", "add a retry to the e-mail queue", "what did we try for USB receive",
    "kako se računa broj fakture", "the upload fails at 87%, look at it", "gde je kružni bafer", "refresh the auth token earlier",
    "continue where we left off", "run the tests and tell me what fails",
];

fn hooks_bench(home: &Path, repo: &Path, reps: usize) -> Result<Value> {
    if !crate::embed::installed(home) {
        bail!("no model for {}: men vectors install", home.display());
    }
    let sock = crate::embed::sock_path(home);
    let run = now_ms();
    let measure = |label: &str| -> Result<Value> {
        let alone = label == "lex";
        let mut prompt = vec![];
        let mut post = vec![];
        let mut start = vec![];
        for i in 0..reps {
            // new sessions in every run: a repeated prompt would be recognised as a duplicate and not written
            let sid = format!("hb-{label}-{run}-{}", i / 10);
            let p = json!({"session_id": sid, "hook_event_name": "UserPromptSubmit", "cwd": repo, "prompt": PROMPTS[i % PROMPTS.len()]});
            prompt.push(run_timed_in(home, repo, &["hook", "UserPromptSubmit"], &p.to_string(), alone)?.0);
            let p = json!({"session_id": sid, "hook_event_name": "PostToolUse", "cwd": repo, "tool_name": "Bash", "tool_use_id": format!("hb-{label}-{run}-{i}"),
                "tool_input": {"command": "git status --short"}, "tool_response": {"stdout": "", "stderr": "", "interrupted": false}});
            post.push(run_timed_in(home, repo, &["hook", "PostToolUse"], &p.to_string(), alone)?.0);
            // real hooks start a background drain (indexing + WAL checkpoint); do the same, unmeasured,
            // so the WAL does not grow without bound and inflate the next store open
            run_timed(home, repo, &["drain", "--budget-ms", "3000"], "")?;
            if i % 6 == 0 {
                let p = json!({"session_id": format!("hb-{label}-{run}-s{i}"), "hook_event_name": "SessionStart", "cwd": repo, "source": "startup"});
                start.push(run_timed_in(home, repo, &["hook", "SessionStart"], &p.to_string(), alone)?.0);
            }
        }
        Ok(json!({"user_prompt_submit_ms": stats(prompt), "post_tool_use_bash_ms": stats(post), "session_start_ms": stats(start)}))
    };
    let lexical = measure("lex")?;
    // the resident encoder lives in the UI server; start one on a free port for this store
    let port = 30_000 + (now_ms() % 20_000) as u16;
    let mut ui = Command::new(men()).args(["ui", "--port", &port.to_string()]).current_dir(repo).env("MEN_HOME", home).env("MEN_NO_BACKGROUND", "1").stdout(Stdio::null()).stderr(if std::env::var_os("MEN_TIMING").is_some() { Stdio::inherit() } else { Stdio::null() }).spawn()?;
    let t0 = Instant::now();
    let mut ready = false;
    while t0.elapsed().as_secs() < 60 {
        if sock.exists() && crate::embed::encode(home, &["warm up".to_string()], crate::embed::Mode::Remote).is_some() {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let model_ready_ms = t0.elapsed().as_millis();
    let semantic = if ready { measure("sem") } else { Ok(json!({"error": "resident encoder did not start"})) };
    let _ = ui.kill();
    let _ = ui.wait();
    Ok(json!({"store": home, "reps": reps, "environment": env_info(home.parent().unwrap_or(home)),
        "lexical_only": lexical, "with_resident_encoder": semantic?, "encoder_ready_after_ms": model_ready_ms, "target": "UserPromptSubmit p95 <= 12 ms on a 1 GB store"}))
}

fn ack_bench(home: &Path, n: usize) -> Result<Value> {
    let mut st = crate::store::Store::open_at(home, 5000)?;
    let mut v = vec![];
    for i in 0..n {
        let mut ev = crate::journal::NewEvent::new("bench", "bench", "system", format!("bench:{}:{i}", now_ms()));
        ev.summary = format!("bench event {i}");
        let t = Instant::now();
        crate::journal::append(&mut st, &mut ev)?;
        v.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(json!({"durable_ack_ms": stats(v), "durability": crate::store::durability()}))
}

/// mode: full | reuse (existing indexed home: skip init/scan/index) | scan-only (fresh home, init + concurrent scan test)
fn bench_run(corpus: &Path, home: &Path, reps: usize, mode: &str) -> Result<Value> {
    if mode == "reuse" {
        return bench_queries(corpus, home, reps);
    }
    if home.exists() {
        fs::remove_dir_all(home)?;
    }
    let info = env_info(home.parent().unwrap_or(home));
    let corpus_bytes = du(corpus);
    let files = crate::snapshot::list_files(corpus, &crate::policy::Policy::new(&crate::policy::ProjectConfig::default())).0.len();
    // cold start: first process ever on this store (binary pages may be cached by the OS)
    let (cold, _, _) = run_timed(home, corpus, &["status"], "")?;
    // init with no scan, then measure initial scan throughput separately
    run_timed(home, corpus, &["init", "--no-scan"], "")?;
    let mut warm = vec![];
    for _ in 0..20 {
        warm.push(run_timed(home, corpus, &["status", "--json"], "")?.0);
    }
    // 4 concurrent sessions during the initial scan
    let scan_t = Instant::now();
    let mut scan = Command::new(men()).args(["snapshot", "--json"]).current_dir(corpus).env("MEN_HOME", home).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let conc: Vec<Value> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..4)
            .map(|k| {
                s.spawn(move || {
                    let mut lat = vec![];
                    let mut second_scan_skipped = None;
                    for i in 0..25 {
                        let p = json!({"session_id": format!("conc{k}"), "hook_event_name": "PostToolUse", "cwd": corpus, "tool_name": "Bash", "tool_use_id": format!("c{k}-{i}"),
                            "tool_input": {"command": "ls"}, "tool_response": {"stdout": "", "stderr": "", "interrupted": false}});
                        if let Ok((ms, _, _)) = run_timed(home, corpus, &["hook", "PostToolUse"], &p.to_string()) {
                            lat.push(ms);
                        }
                    }
                    if k == 0 {
                        if let Ok((_, out, _)) = run_timed(home, corpus, &["snapshot", "--json"], "") {
                            second_scan_skipped = serde_json::from_str::<Value>(&out).ok().map(|v| v["skipped_locked"].clone());
                        }
                    }
                    json!({"session": k, "hook_ms": stats(lat), "parallel_scan_skipped_locked": second_scan_skipped})
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let so = scan.wait_with_output()?;
    let scan_ms = scan_t.elapsed().as_secs_f64() * 1000.0;
    let scan_json: Value = serde_json::from_slice(&so.stdout).unwrap_or(json!({}));
    let rss_scan = max_rss_kb();
    if mode == "scan-only" {
        let spooled = crate::journal::spool_backlog(home);
        return Ok(json!({"environment": info, "corpus": {"path": corpus, "files_walked": files, "bytes": corpus_bytes},
            "initial_scan": {"wall_ms": scan_ms.round(), "walked": scan_json["walked"], "files_per_s": (scan_json["walked"].as_f64().unwrap_or(0.0) / (scan_ms / 1000.0)).round()},
            "concurrent_4_sessions_during_initial_scan": conc, "spool_files_after": spooled, "peak_rss_scan_kb": rss_scan}));
    }
    // initial index
    let idx_t = Instant::now();
    let (_, idx_out, _) = run_timed(home, corpus, &["drain", "--json", "--budget-ms", "3600000"], "")?;
    let idx_ms = idx_t.elapsed().as_secs_f64() * 1000.0;
    let idx_json: Value = serde_json::from_str(&idx_out).unwrap_or(json!({}));
    let rss_index = max_rss_kb();
    // hook latency: whole hook process (small Write tool), includes targeted file capture
    let target = corpus.join("bench_hot.py");
    let mut hook_lat = vec![];
    let mut prompt_lat = vec![];
    run_timed(home, corpus, &["hook", "SessionStart"], &json!({"session_id": "bench", "hook_event_name": "SessionStart", "cwd": corpus, "source": "startup"}).to_string())?;
    for i in 0..reps {
        fs::write(&target, format!("def hot_{i}():\n    return {i}\n"))?;
        let p = json!({"session_id": "bench", "hook_event_name": "PostToolUse", "cwd": corpus, "tool_name": "Write", "tool_use_id": format!("b{i}"), "tool_input": {"file_path": target}, "tool_response": {"success": true}});
        hook_lat.push(run_timed(home, corpus, &["hook", "PostToolUse"], &p.to_string())?.0);
        if i % 4 == 0 {
            let p = json!({"session_id": "bench", "hook_event_name": "UserPromptSubmit", "cwd": corpus, "prompt": format!("change hot_{i} to return {i}")});
            prompt_lat.push(run_timed(home, corpus, &["hook", "UserPromptSubmit"], &p.to_string())?.0);
        }
    }
    let mut noop = vec![];
    for _ in 0..30 {
        noop.push(run_timed(home, Path::new("/"), &["hook", "PostToolUse"], "{\"cwd\":\"/\"}")?.0);
    }
    // in-process ACK cost
    let ack = ack_bench(home, reps.min(300))?;
    // exact lookup + lexical recall (process-level, includes process start)
    let st = crate::store::Store::open_at(home, 5000)?;
    let syms: Vec<String> = st.conn.prepare("SELECT s.name FROM symbols s WHERE EXISTS(SELECT 1 FROM current_files cf WHERE cf.object=s.object) ORDER BY s.id LIMIT 2000")?.query_map([], |r| r.get(0))?.flatten().collect();
    let id = crate::ident::resolve(&st, corpus)?.context("ident")?;
    let mut exact = vec![];
    let mut exact_inproc = vec![];
    let mut first_hit = 0;
    let n_exact = syms.len().min(60);
    for (i, s) in syms.iter().step_by((syms.len() / n_exact.max(1)).max(1)).take(n_exact).enumerate() {
        let t = Instant::now();
        let v = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: s, kind: Some("symbol"), scope: "project", as_of: None, budget: 1200, cursor: 0, limit: 5, lexical_only: true })?;
        exact_inproc.push(t.elapsed().as_secs_f64() * 1000.0);
        if v["results"][0]["title"].as_str().map(|t| t.starts_with(s.as_str())).unwrap_or(false) {
            first_hit += 1;
        }
        if i < 15 {
            exact.push(run_timed(home, corpus, &["search", s, "--type", "symbol", "--json"], "")?.0);
        }
    }
    let queries = ["retry backoff timeout", "gde smo rešili ponovno slanje", "parse buffer checksum", "0x1F2E", "upload session token", "merge sort filter", "invoice payment report", "flash sector"];
    let mut lex = vec![];
    let mut lex_first = vec![];
    for _ in 0..5 {
        for q in queries {
            let t = Instant::now();
            let v = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: q, kind: None, scope: "project", as_of: None, budget: 1200, cursor: 0, limit: 10, lexical_only: true })?;
            lex.push(t.elapsed().as_secs_f64() * 1000.0);
            let _ = v;
            let t = Instant::now();
            let _ = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: q, kind: None, scope: "project", as_of: None, budget: 100, cursor: 0, limit: 1, lexical_only: true })?;
            lex_first.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    drop(st);
    // time-to-searchable after editing one file
    let mut tts = vec![];
    for i in 0..10 {
        let tok = format!("zqxuniq{i}{}", now_ms() % 100000);
        let t = Instant::now();
        fs::write(&target, format!("def {tok}():\n    return 1\n"))?;
        let p = json!({"session_id": "bench", "hook_event_name": "PostToolUse", "cwd": corpus, "tool_name": "Write", "tool_use_id": format!("tts{i}"), "tool_input": {"file_path": target}, "tool_response": {}});
        run_timed(home, corpus, &["hook", "PostToolUse"], &p.to_string())?;
        run_timed(home, corpus, &["drain", "--budget-ms", "2000"], "")?;
        let (_, out, _) = run_timed(home, corpus, &["search", &tok, "--json"], "")?;
        let found = serde_json::from_str::<Value>(&out).ok().map(|v| v["results"].as_array().map(|a| !a.is_empty()).unwrap_or(false)).unwrap_or(false);
        if found {
            tts.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    // idle CPU of the worker over 10 s
    let mut w = Command::new(men()).arg("worker").current_dir(corpus).env("MEN_HOME", home).stderr(Stdio::null()).spawn()?;
    std::thread::sleep(std::time::Duration::from_secs(3)); // let initial reconcile settle
    let cpu = |pid: u32| -> f64 {
        let o = Command::new("ps").args(["-o", "time=", "-p", &pid.to_string()]).output().ok();
        let s = o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        // [[dd-]hh:]mm:ss.cc
        let parts: Vec<f64> = s.replace('-', ":").split(':').filter_map(|x| x.parse().ok()).collect();
        parts.iter().rev().enumerate().map(|(i, v)| v * 60f64.powi(i as i32)).sum()
    };
    let c0 = cpu(w.id());
    std::thread::sleep(std::time::Duration::from_secs(10));
    let c1 = cpu(w.id());
    let _ = w.kill();
    let _ = w.wait();
    // dedup + disk amplification
    let st = crate::store::Store::open_at(home, 5000)?;
    let (cur_files, cur_objs): (i64, i64) = st.conn.query_row("SELECT COUNT(*), COUNT(DISTINCT object) FROM current_files WHERE object IS NOT NULL", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let home_bytes = du(home);
    let db_bytes = fs::metadata(home.join("men.db")).map(|m| m.len()).unwrap_or(0) + fs::metadata(home.join("men.db-wal")).map(|m| m.len()).unwrap_or(0);
    let obj_bytes = du(&home.join("objects"));
    Ok(json!({
        "environment": info,
        "corpus": {"path": corpus, "files_walked": files, "bytes": corpus_bytes},
        "repetitions": reps,
        "commands": format!("men bench gen {} N SEED && men bench run {} {} {}", corpus.display(), corpus.display(), home.display(), reps),
        "cold_start_ms": (cold * 100.0).round() / 100.0,
        "warm_start_status_ms": stats(warm),
        "initial_scan": {"wall_ms": scan_ms.round(), "result": {"walked": scan_json["walked"], "changed": scan_json["changed"], "by_status": scan_json["by_status"]},
            "files_per_s": (scan_json["walked"].as_f64().unwrap_or(0.0) / (scan_ms / 1000.0)).round(), "mb_per_s": ((corpus_bytes as f64 / 1e6) / (scan_ms / 1000.0) * 10.0).round() / 10.0},
        "concurrent_4_sessions_during_initial_scan": conc,
        "initial_index": {"wall_ms": idx_ms.round(), "objects": idx_json["index"]["objects"], "symbols": idx_json["index"]["symbols"],
            "objects_per_s": (idx_json["index"]["objects"].as_f64().unwrap_or(0.0) / (idx_ms / 1000.0)).round()},
        "hook_process_ms": {"post_tool_use_write_capture": stats(hook_lat), "user_prompt_submit": stats(prompt_lat), "uninitialized_dir_noop": stats(noop)},
        "durable_ack_in_process": ack["durable_ack_ms"],
        "exact_symbol_lookup_ms": {"in_process": stats(exact_inproc), "cli_process": stats(exact), "first_result_accuracy": format!("{first_hit}/{n_exact}")},
        "lexical_recall_ms": {"full_top10_in_process": stats(lex), "first_result_in_process": stats(lex_first)},
        "time_to_searchable_after_edit_ms": stats(tts),
        "worker_idle_cpu_percent": ((c1 - c0) / 10.0 * 100.0 * 100.0).round() / 100.0,
        "peak_rss_kb": {"scan": rss_scan, "index_and_after": rss_index, "note": "RUSAGE_CHILDREN max — largest single process"},
        "dedup": {"current_files_with_content": cur_files, "distinct_objects": cur_objs},
        "disk": {"men_home_bytes": home_bytes, "db_bytes": db_bytes, "objects_bytes": obj_bytes, "amplification_vs_corpus": ((home_bytes as f64 / corpus_bytes.max(1) as f64) * 100.0).round() / 100.0},
    }))
}

// ---------------- quality evaluation ----------------

pub fn eval(action: &str, args: &[String], _cwd: &Option<PathBuf>) -> Result<()> {
    if action == "capture" {
        let llm = args.iter().any(|a| a == "--llm");
        let args: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
        let ds: Value = serde_json::from_str(&fs::read_to_string(args.first().context("men eval capture <fixture.json> [workdir] [--llm]")?)?)?;
        let work = PathBuf::from(args.get(1).cloned().unwrap_or_else(|| format!("/Volumes/WORK/MEN/bench/capture-{}", now_ms())));
        println!("{}", serde_json::to_string_pretty(&capture_run(&ds, &work, llm)?)?);
        return Ok(());
    }
    if action == "real" {
        // F8.3: questions made from your own memories, asked against a copy of your store. The report
        // stays on disk (it quotes your data): never commit it.
        let n: usize = args.iter().find(|a| !a.starts_with("--")).and_then(|x| x.parse().ok()).unwrap_or(150);
        let lexical = args.iter().any(|a| a == "--lexical");
        let v = real_eval(n, lexical)?;
        let out = PathBuf::from(format!("/Volumes/WORK/MEN/bench/eval-real-{}.json", now_ms()));
        fs::write(&out, serde_json::to_string_pretty(&v)?)?;
        let mut summary = v.clone();
        summary.as_object_mut().map(|o| o.remove("misses"));
        println!("{}", serde_json::to_string_pretty(&json!({"summary": summary, "report": out}))?);
        return Ok(());
    }
    if action == "longmem" {
        let lexical = args.iter().any(|a| a == "--lexical");
        let args: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
        let f = args.first().context("men eval longmem <longmemeval_s_cleaned.json> <workdir> [questions] [--lexical]")?;
        let work = PathBuf::from(args.get(1).context("workdir")?);
        let n: usize = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(usize::MAX);
        println!("{}", serde_json::to_string_pretty(&longmem(Path::new(f), &work, n, lexical)?)?);
        return Ok(());
    }
    if action != "run" {
        bail!("men eval longmem <file> <workdir> [n] [--lexical] | men eval run <dataset.json> [workdir] | men eval capture <fixture.json> [workdir] [--llm] | men eval real [n] [--lexical]");
    }
    let lexical = args.iter().any(|a| a == "--lexical");
    // --questions: with the questions a record answers (asked.rs); MEN_ASKED_CACHE=<file> repeats recorded ones
    let asked = args.iter().any(|a| a == "--questions");
    // --ask=<file>: another set of questions about the same project
    let ask = args.iter().find_map(|a| a.strip_prefix("--ask=").map(String::from));
    let args: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
    let mut ds: Value = serde_json::from_str(&fs::read_to_string(args.first().context("dataset")?)?)?;
    if let Some(f) = ask {
        ds["questions"] = serde_json::from_str(&fs::read_to_string(f)?)?;
    }
    let work = PathBuf::from(args.get(1).cloned().unwrap_or_else(|| format!("/Volumes/WORK/MEN/bench/eval-{}", now_ms())));
    let v = eval_run(&ds, &work, lexical, asked)?;
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}

fn sh(home: &Path, cwd: &Path, args: &[&str], stdin: &str, now: Option<i64>) -> Result<String> {
    let mut c = Command::new(men());
    c.args(args).current_dir(cwd).env("MEN_HOME", home).env("MEN_NO_BACKGROUND", "1").env_remove("MEN_IN_HOOK");
    if let Some(n) = now {
        c.env("MEN_FAKE_NOW_MS", n.to_string());
    }
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    ch.stdin.take().unwrap().write_all(stdin.as_bytes())?;
    let o = ch.wait_with_output()?;
    if !o.status.success() {
        bail!("men {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
    Ok(String::from_utf8_lossy(&o.stdout).to_string())
}

/// Plain FTS baseline: raw query terms OR'ed over code + memory FTS, bm25 only, no expansion/intent/authority.
fn baseline(st: &crate::store::Store, project: &str, q: &str) -> Result<Vec<String>> {
    let terms: Vec<String> = q.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|t| t.len() >= 2).map(|t| format!("\"{}\"", t)).collect();
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let m = terms.join(" OR ");
    let mut out: Vec<(f64, String)> = vec![];
    let mut s = st.conn.prepare(
        "SELECT (SELECT path FROM current_files cf WHERE cf.object=oi.object LIMIT 1), bm25(fts_code) FROM fts_code JOIN object_index oi ON oi.oid=fts_code.rowid WHERE fts_code MATCH ? AND oi.scope=? ORDER BY 2 LIMIT 10",
    )?;
    for r in s.query_map(params![m, project], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, f64>(1)?)))? {
        let (p, b) = r?;
        if let Some(p) = p {
            out.push((b, p));
        }
    }
    let mut s = st.conn.prepare("SELECT text, bm25(fts_mem) FROM fts_mem WHERE fts_mem MATCH ? AND (project=? OR project IS NULL) ORDER BY 2 LIMIT 10")?;
    for r in s.query_map(params![m, project], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))? {
        let (t, b) = r?;
        out.push((b, t));
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    Ok(out.into_iter().map(|x| x.1).collect())
}

fn eval_run(ds: &Value, work: &Path, lexical: bool, asked: bool) -> Result<Value> {
    if work.exists() {
        fs::remove_dir_all(work)?;
    }
    let home = work.join("home");
    let repo = work.join("repo");
    fs::create_dir_all(&repo)?;
    // fixture files (entries with "worktree": "other" exist only in the second worktree)
    let all_files = ds["files"].as_array().cloned().unwrap_or_default();
    let write_file = |root: &Path, f: &Value| -> Result<()> {
        let p = root.join(f["path"].as_str().unwrap());
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(p, f["content"].as_str().unwrap())?;
        Ok(())
    };
    for f in all_files.iter().filter(|f| f["worktree"] != "other") {
        write_file(&repo, f)?;
    }
    let g = |a: &[&str], d: &Path| Command::new("git").args(a).current_dir(d).stdout(Stdio::null()).stderr(Stdio::null()).status();
    g(&["init", "-q", "-b", "main"], &repo)?;
    g(&["-c", "user.email=e@example.invalid", "-c", "user.name=e", "add", "-A"], &repo)?;
    g(&["-c", "user.email=e@example.invalid", "-c", "user.name=e", "commit", "-qm", "eval"], &repo)?;
    let other = work.join("repo-wt2");
    g(&["worktree", "add", "-q", other.to_str().unwrap(), "-b", "other"], &repo)?;
    let other_files: Vec<&Value> = all_files.iter().filter(|f| f["worktree"] == "other").collect();
    for f in &other_files {
        write_file(&other, f)?;
    }
    let day = 86_400_000;
    let base = now_ms();
    sh(&home, &repo, &["init"], "", Some(base - 30 * day))?;
    sh(&home, &other, &["init"], "", Some(base - 30 * day))?;
    // knowledge timeline
    for m in ds["memories"].as_array().cloned().unwrap_or_default() {
        let at = base - m["days_ago"].as_i64().unwrap_or(0) * day;
        let cwd = if m["worktree"] == "other" { &other } else { &repo };
        let mut a: Vec<String> = vec!["remember".into(), m["kind"].as_str().unwrap().into(), m["text"].as_str().unwrap().into()];
        if let Some(sc) = m["scope"].as_str() {
            a.push("--scope".into());
            a.push(sc.into());
        }
        if let Some(r) = m["rationale"].as_str() {
            a.push("--rationale".into());
            a.push(r.into());
        }
        for alt in m["alternatives"].as_array().cloned().unwrap_or_default() {
            a.push("--alt".into());
            a.push(alt.as_str().unwrap().into());
        }
        for p in m["paths"].as_array().cloned().unwrap_or_default() {
            a.push("--path".into());
            a.push(p.as_str().unwrap().into());
        }
        if let Some(sup) = m["supersedes_text"].as_str() {
            let st = crate::store::Store::open_at(&home, 5000)?;
            let key: String = st.conn.query_row("SELECT key FROM memories WHERE title=? ORDER BY version DESC LIMIT 1", [sup], |r| r.get(0))?;
            let ver: i64 = st.conn.query_row("SELECT MAX(version) FROM memories WHERE key=?", [&key], |r| r.get(0))?;
            a.push("--key".into());
            a.push(key);
            a.push("--expected-version".into());
            a.push(ver.to_string());
        }
        let refs: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
        sh(&home, cwd, &refs, "", Some(at))?;
    }
    for ev in ds["events"].as_array().cloned().unwrap_or_default() {
        let at = base - ev["days_ago"].as_i64().unwrap_or(0) * day;
        let cwd = if ev["worktree"] == "other" { &other } else { &repo };
        let mut p = ev["payload"].clone();
        p["cwd"] = json!(cwd);
        p["hook_event_name"] = ev["event"].clone();
        sh(&home, cwd, &["hook", ev["event"].as_str().unwrap()], &p.to_string(), Some(at))?;
    }
    for f in ds["post_changes"].as_array().cloned().unwrap_or_default() {
        fs::write(repo.join(f["path"].as_str().unwrap()), f["content"].as_str().unwrap())?;
    }
    sh(&home, &repo, &["snapshot"], "", None)?;
    if !other_files.is_empty() {
        sh(&home, &other, &["snapshot"], "", None)?;
    }
    sh(&home, &repo, &["drain", "--budget-ms", "60000"], "", None)?;
    let mut st = crate::store::Store::open_at(&home, 5000)?;
    if asked {
        eprintln!("questions: {}", crate::asked::run(&mut st, 100, true)?);
    }
    let semantic = !lexical && crate::embed::installed(&home);
    if semantic {
        crate::embed::set_mode(crate::embed::Mode::Local);
        crate::embed::index_pending(&mut st, crate::embed::Mode::Local, usize::MAX, i64::MAX)?;
    }
    let mode = if semantic { "hybrid" } else { "lexical" };
    let id = crate::ident::resolve(&st, &repo)?.context("ident")?;
    let mut rows = vec![];
    let (mut exact_first, mut exact_n) = (0, 0);
    let (mut stale, mut wrong_wt, mut base_wrong_wt) = (0, 0, 0);
    let (mut stale_above, mut base_stale_above, mut stale_n, mut wt_n) = (0, 0, 0, 0);
    let (mut neg_n, mut neg_fp, mut base_neg_fp) = (0, 0, 0);
    let (mut pos_below, mut max_neg_score, mut min_ans_score) = (0, 0.0f64, f64::MAX);
    let mut tokens = vec![];
    let mut lat = vec![];
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    // per-kind accumulators: kind -> [n, men@1, men@5, men_rr, base@1, base@5, base_rr]
    let mut per: std::collections::BTreeMap<String, [f64; 7]> = Default::default();
    let str_list = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
            _ => vec![],
        }
    };
    for q in ds["questions"].as_array().cloned().unwrap_or_default() {
        let query = q["query"].as_str().unwrap();
        let kind = q["kind"].as_str().unwrap_or("other").to_string();
        let as_of = q["as_of_days_ago"].as_i64().map(|d| base - d * day + day / 2);
        let t = Instant::now();
        // a period named in the question narrows the results exactly as men_recall does
        let period = crate::recall::period_in_query(query, now_ms());
        let ra = crate::recall::RecallArgs { query, kind: q["type"].as_str(), scope: "project", as_of, budget: 1200, cursor: 0, limit: 5, lexical_only: !semantic };
        let v = match period {
            Some((a, b)) => crate::recall::recall_in_period(&st, &id, &ra, a, b)?,
            None => crate::recall::recall(&st, &id, &ra)?,
        };
        lat.push(t.elapsed().as_secs_f64() * 1000.0);
        let res = v["results"].as_array().cloned().unwrap_or_default();
        let hay = |r: &Value| format!("{} {} {} {}", r["title"].as_str().unwrap_or(""), r["snippet"].as_str().unwrap_or(""), r["path"].as_str().unwrap_or(""), r["id"].as_str().unwrap_or(""));
        let b = baseline(&st, &id.project_id, query)?;
        let top: Vec<Value> = res.iter().take(3).map(|r| json!(format!("{:.1} [{}] {}", r["score"].as_f64().unwrap_or(0.0), r["kind"].as_str().unwrap_or(""), trunc(r["title"].as_str().unwrap_or(""), 70)))).collect();
        tokens.push(v["tokens_used_est"].as_f64().unwrap_or(0.0));
        // negatives: correct = nothing confident returned
        if q["expect_none"] == true {
            neg_n += 1;
            let confident = res.iter().filter(|r| r["score"].as_f64().unwrap_or(0.0) >= crate::recall::CONFIDENT_SCORE).count();
            if confident > 0 {
                neg_fp += 1;
            }
            max_neg_score = res.iter().map(|r| r["score"].as_f64().unwrap_or(0.0)).fold(max_neg_score, f64::max);
            // the plain baseline has no calibrated score: any returned row is a false positive
            if !b.is_empty() {
                base_neg_fp += 1;
            }
            rows.push(json!({"query": query, "kind": kind, "expect_none": true, "confident_results": confident, "baseline_results": b.len().min(5), "top": top}));
            continue;
        }
        let expect = q["expect"].as_str().unwrap();
        let pos = res.iter().position(|r| hay(r).contains(expect));
        let bpos = b.iter().take(5).position(|x| x.contains(expect));
        let e = per.entry(kind.clone()).or_insert([0.0; 7]);
        e[0] += 1.0;
        if let Some(p) = pos {
            // the flip side of the negatives threshold: a correct answer that would be dismissed as "weak"
            let sc = res[p]["score"].as_f64().unwrap_or(0.0);
            min_ans_score = min_ans_score.min(sc);
            if sc < crate::recall::CONFIDENT_SCORE {
                pos_below += 1;
            }
            e[1] += (p == 0) as i32 as f64;
            e[2] += 1.0;
            e[3] += 1.0 / (p as f64 + 1.0);
        }
        if let Some(p) = bpos {
            e[4] += (p == 0) as i32 as f64;
            e[5] += 1.0;
            e[6] += 1.0 / (p as f64 + 1.0);
        }
        if kind == "exact_symbol" {
            exact_n += 1;
            if pos == Some(0) {
                exact_first += 1;
            }
        }
        let stale_texts = str_list(&q["stale"]);
        if !stale_texts.is_empty() {
            stale_n += 1;
            if res.iter().any(|r| stale_texts.iter().any(|s| hay(r).contains(s.as_str())) && r["freshness"] == "active") {
                stale += 1;
            }
            // comparable for both systems: an outdated version is ranked above the current one (or the current one is missing)
            let spos = res.iter().position(|r| stale_texts.iter().any(|s| hay(r).contains(s.as_str())));
            if spos.map(|s| pos.map(|p| s < p).unwrap_or(true)).unwrap_or(false) {
                stale_above += 1;
            }
            let bspos = b.iter().take(5).position(|x| stale_texts.iter().any(|s| x.contains(s.as_str())));
            if bspos.map(|s| bpos.map(|p| s < p).unwrap_or(true)).unwrap_or(false) {
                base_stale_above += 1;
            }
        }
        if kind == "worktree" {
            wt_n += 1;
            let traps = str_list(&q["trap"]);
            let upto = pos.unwrap_or(res.len());
            if res.iter().take(upto).any(|r| r["freshness"].as_str().unwrap_or("").contains("other worktree") || traps.iter().any(|t| hay(r).contains(t.as_str()))) {
                wrong_wt += 1;
            }
            let bupto = bpos.unwrap_or(b.len().min(5));
            if b.iter().take(bupto).any(|x| traps.iter().any(|t| x.contains(t.as_str()))) {
                base_wrong_wt += 1;
            }
        }
        rows.push(json!({"query": query, "kind": kind, "expect": expect, "rank": pos.map(|p| p + 1), "baseline_rank": bpos.map(|p| p + 1),
            "answer_score": pos.map(|p| r3(res[p]["score"].as_f64().unwrap_or(0.0))), "top": top}));
    }
    let n: f64 = per.values().map(|e| e[0]).sum();
    let sum = |i: usize| -> f64 { per.values().map(|e| e[i]).sum() };
    let frac = |a: f64, b: f64| format!("{}/{}", a as i64, b as i64);
    let (hit5, base_hit5) = (sum(2), sum(5));
    let per_kind: serde_json::Map<String, Value> = per
        .iter()
        .map(|(k, e)| {
            (k.clone(), json!({"n": e[0] as i64,
                "men": {"recall_at_1": frac(e[1], e[0]), "recall_at_5": frac(e[2], e[0]), "mrr": r3(e[3] / e[0])},
                "baseline": {"recall_at_1": frac(e[4], e[0]), "recall_at_5": frac(e[5], e[0]), "mrr": r3(e[6] / e[0])}}))
        })
        .collect();
    // handoff quality on the scripted task
    let mut id2 = id.clone();
    let mut st2 = crate::store::Store::open_at(&home, 5000)?;
    let h = crate::handoff::resume(&mut st2, &mut id2, crate::handoff::ResumeOpts { task: None, session: None, prompt: None, budget_tokens: 1200, record_delivery: false, bind: false })?;
    let hq = ds["handoff_expect"].clone();
    let count_in = |key: &str| -> (usize, usize) {
        let items: Vec<String> = hq[key].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
        (items.iter().filter(|x| h.text.contains(x.as_str())).count(), items.len())
    };
    let (open_ok, open_n) = count_in("open");
    let (chg_ok, chg_n) = count_in("changed");
    let evidence_ids: Vec<String> = h.text.split(|c: char| c == '[' || c == ']').filter(|s| s.starts_with("E-")).map(|s| s.to_string()).collect();
    let valid_ev = evidence_ids.iter().filter(|e| st.conn.query_row("SELECT COUNT(*) FROM events WHERE id=?", [e], |r| r.get::<_, i64>(0)).unwrap_or(0) == 1).count();
    Ok(json!({
        "dataset_version": ds["version"],
        "lexicon_version": crate::recall::LEXICON_VERSION,
        "questions": n as i64 + neg_n,
        "positive_questions": n as i64,
        "mode": mode,
        "recall_at_5": {"men": frac(hit5, n), "plain_fts_baseline": frac(base_hit5, n)},
        "recall_at_1": {"men": frac(sum(1), n), "plain_fts_baseline": frac(sum(4), n)},
        "mrr": {"men": r3(sum(3) / n.max(1.0)), "plain_fts_baseline": r3(sum(6) / n.max(1.0))},
        "per_kind": per_kind,
        "negatives": {"n": neg_n, "confident_score_threshold": crate::recall::CONFIDENT_SCORE,
            "men_false_positives": neg_fp, "men_correct": format!("{}/{}", neg_n - neg_fp, neg_n),
            "max_score_on_negatives": r3(max_neg_score), "min_correct_answer_score_on_positives": r3(min_ans_score),
            "correct_answers_below_threshold": pos_below,
            "baseline_false_positives": base_neg_fp, "baseline_correct": format!("{}/{}", neg_n - base_neg_fp, neg_n),
            "note": "MEN: false positive = at least one result with score >= threshold; the baseline has no calibrated score, so every returned row is a false positive"},
        "exact_symbol_first_result": format!("{exact_first}/{exact_n}"),
        "stale_fact_shown_as_active": stale,
        "stale_ranked_above_current": {"n": stale_n, "men": stale_above, "plain_fts_baseline": base_stale_above},
        "wrong_worktree_ranked_above_answer": wrong_wt,
        "wrong_worktree": {"n": wt_n, "men": wrong_wt, "plain_fts_baseline": base_wrong_wt},
        "recall_latency_ms": stats(lat),
        "context_tokens_used": stats(tokens),
        "semantic_mode": if semantic { crate::embed::model_id(&home).unwrap_or_default() } else { "off (lexical mode)".to_string() },
        "handoff": {"open_items_carried": format!("{open_ok}/{open_n}"), "changes_detected": format!("{chg_ok}/{chg_n}"), "evidence_ids_valid": format!("{valid_ev}/{}", evidence_ids.len()), "tokens": h.tokens_est},
        "rows": rows,
    }))
}

fn bench_queries(corpus: &Path, home: &Path, _reps: usize) -> Result<Value> {
    let st = crate::store::Store::open_at(home, 5000)?;
    let syms: Vec<String> = st.conn.prepare("SELECT s.name FROM symbols s WHERE EXISTS(SELECT 1 FROM current_files cf WHERE cf.object=s.object) ORDER BY s.id LIMIT 2000")?.query_map([], |r| r.get(0))?.flatten().collect();
    let id = crate::ident::resolve(&st, corpus)?.context("ident")?;
    let mut exact = vec![];
    let mut first_hit = 0;
    let n = syms.len().min(60);
    for s in syms.iter().step_by((syms.len() / n.max(1)).max(1)).take(n) {
        let t = Instant::now();
        let v = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: s, kind: Some("symbol"), scope: "project", as_of: None, budget: 1200, cursor: 0, limit: 5, lexical_only: true })?;
        exact.push(t.elapsed().as_secs_f64() * 1000.0);
        if v["results"][0]["title"].as_str().map(|t| t.starts_with(s.as_str())).unwrap_or(false) {
            first_hit += 1;
        }
    }
    let queries = ["retry backoff timeout", "gde smo rešili ponovno slanje", "parse buffer checksum", "0x1F2E", "upload session token", "merge sort filter", "invoice payment report", "flash sector"];
    let mut lex = vec![];
    let mut per_q = serde_json::Map::new();
    for _ in 0..5 {
        for q in queries {
            let t = Instant::now();
            let _ = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: q, kind: None, scope: "project", as_of: None, budget: 1200, cursor: 0, limit: 10, lexical_only: true })?;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            lex.push(ms);
            per_q.insert(q.to_string(), json!((ms * 10.0).round() / 10.0));
        }
    }
    let mut hook = vec![];
    let target = corpus.join("bench_hot.py");
    for i in 0..100 {
        fs::write(&target, format!("def hotq_{i}():\n    return {i}\n"))?;
        let p = json!({"session_id": "benchq", "hook_event_name": "PostToolUse", "cwd": corpus, "tool_name": "Write", "tool_use_id": format!("q{i}-{}", now_ms()), "tool_input": {"file_path": target}, "tool_response": {}});
        hook.push(run_timed(home, corpus, &["hook", "PostToolUse"], &p.to_string())?.0);
    }
    Ok(json!({"mode": "reuse", "exact_symbol_lookup_in_process_ms": stats(exact), "first_result_accuracy": format!("{first_hit}/{n}"),
        "lexical_recall_top10_in_process_ms": stats(lex), "last_ms_per_query": per_q, "hook_post_tool_use_write_ms": stats(hook)}))
}

/// F8.2 automatic memory: replay a session's user messages through the real hooks, then count how many
/// known facts ended up in memory by themselves (deterministic extraction; with `--llm` also after the
/// conversation consolidation) and check that no secret was stored anywhere in the database.
fn capture_run(ds: &Value, work: &Path, llm: bool) -> Result<Value> {
    if work.exists() {
        fs::remove_dir_all(work)?;
    }
    let home = work.join("home");
    let repo = work.join("repo");
    fs::create_dir_all(&repo)?;
    fs::write(repo.join("README.md"), "# export\n")?;
    for a in [&["init", "-q", "-b", "main"][..], &["add", "."], &["-c", "user.email=t@example.invalid", "-c", "user.name=t", "commit", "-qm", "init"]] {
        Command::new("git").args(a).current_dir(&repo).output()?;
    }
    sh(&home, &repo, &["init"], "", None)?;
    let sid = "capture";
    sh(&home, &repo, &["hook", "SessionStart"], &json!({"session_id": sid, "hook_event_name": "SessionStart", "cwd": repo, "source": "startup"}).to_string(), None)?;
    for (i, p) in ds["prompts"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let inp = json!({"session_id": sid, "hook_event_name": "UserPromptSubmit", "cwd": repo, "prompt": p, "prompt_id": format!("p{i}")});
        sh(&home, &repo, &["hook", "UserPromptSubmit"], &inp.to_string(), None)?;
    }
    let st = crate::store::Store::open_at(&home, 5000)?;
    let stored = |st: &crate::store::Store| -> Vec<(String, String, String)> {
        st.conn
            .prepare("SELECT title||' '||body||' '||COALESCE(rationale,''), origin, kind FROM memories WHERE tombstoned=0 AND status IN ('active','proposed')")
            .and_then(|mut q| q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get(2)?))).map(|r| r.flatten().collect()))
            .unwrap_or_default()
    };
    let facts = ds["facts"].as_array().cloned().unwrap_or_default();
    let score = |mems: &[(String, String, String)]| -> (usize, Vec<Value>) {
        let mut hit = 0;
        let mut rows = vec![];
        for f in &facts {
            let t = f["text"].as_str().unwrap_or("");
            let by = mems.iter().find(|m| m.0.to_lowercase().contains(&t.to_lowercase())).map(|m| format!("{} ({})", m.1, m.2));
            if by.is_some() {
                hit += 1;
            }
            rows.push(json!({"fact": t, "form": f["form"], "captured_by": by}));
        }
        (hit, rows)
    };
    let det = stored(&st);
    let (det_hit, det_rows) = score(&det);
    let mut out = json!({"fixture_version": ds["version"], "prompts": ds["prompts"].as_array().map(|a| a.len()), "facts": facts.len(),
        "deterministic": {"captured": format!("{det_hit}/{}", facts.len()), "share": (det_hit as f64 / facts.len().max(1) as f64 * 100.0).round(), "memories": det.len(), "rows": det_rows}});
    drop(st);
    if llm {
        let t = Instant::now();
        let (_, o, _) = run_timed(&home, &repo, &["consolidate", "--session", sid, "--final", "--json"], "")?;
        let st = crate::store::Store::open_at(&home, 5000)?;
        let all = stored(&st);
        let (hit, rows) = score(&all);
        out["with_llm"] = json!({"captured": format!("{hit}/{}", facts.len()), "share": (hit as f64 / facts.len().max(1) as f64 * 100.0).round(), "memories": all.len(),
            "seconds": t.elapsed().as_secs(), "consolidate": serde_json::from_str::<Value>(&o).unwrap_or(json!(o.trim())), "rows": rows});
    }
    // secrets: search every text column of every table
    let st = crate::store::Store::open_at(&home, 5000)?;
    let mut leaks = vec![];
    let tables: Vec<String> = st.conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '%_data' AND name NOT LIKE '%_idx' AND name NOT LIKE '%_docsize' AND name NOT LIKE '%_config' AND name NOT LIKE '%_content'")?.query_map([], |r| r.get(0))?.flatten().collect();
    for sec in ds["secrets"].as_array().cloned().unwrap_or_default() {
        let sec = sec.as_str().unwrap_or("");
        for t in &tables {
            let cols: Vec<String> = st.conn.prepare(&format!("SELECT name FROM pragma_table_info('{t}')"))?.query_map([], |r| r.get(0))?.flatten().collect();
            for c in cols {
                let n: i64 = st.conn.query_row(&format!("SELECT COUNT(*) FROM \"{t}\" WHERE CAST(\"{c}\" AS TEXT) LIKE '%'||?||'%'"), [sec], |r| r.get(0)).unwrap_or(0);
                if n > 0 {
                    leaks.push(json!({"secret": format!("{}…", &sec[..6.min(sec.len())]), "table": t, "column": c, "rows": n}));
                }
            }
        }
        // the object store (file snapshots) and the spool
        for dir in ["objects", "spool"] {
            for e in walkdir_files(&home.join(dir)) {
                if fs::read(&e).map(|b| String::from_utf8_lossy(&b).contains(sec)).unwrap_or(false) {
                    leaks.push(json!({"secret": format!("{}…", &sec[..6.min(sec.len())]), "file": e.strip_prefix(&home).unwrap_or(&e).display().to_string()}));
                }
            }
        }
    }
    out["secrets_stored"] = json!(leaks);
    Ok(out)
}

fn walkdir_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(rd) = fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walkdir_files(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Questions from real memories: the 3–5 most specific words of a memory's title, in a different order and
/// without the filler, must find that memory (or its current version) in the top 5 of its project.
/// LongMemEval (S): retrieval only. Every question has its own haystack of ~50 chat sessions, stored as one
/// project; each turn is one journal event, as MEN records a real session. A session counts as found at
/// the rank of its first turn. The 30 abstention questions have no answer session and are left out, as in
/// the paper. No model answers anything here: this says whether the evidence is found, not how it is used.
fn longmem(file: &Path, work: &Path, n: usize, lexical: bool) -> Result<Value> {
    let ds: Vec<Value> = serde_json::from_str(&fs::read_to_string(file)?)?;
    // MEN_LONGMEM_OUT=<file>: all 500 questions, and which sessions were found for each (a reader answers from them)
    let dump = std::env::var_os("MEN_LONGMEM_OUT");
    let unanswerable = |q: &Value| q["question_id"].as_str().unwrap_or("").ends_with("_abs");
    let qs: Vec<&Value> = ds.iter().filter(|q| dump.is_some() || !unanswerable(q)).take(n).collect();
    let mut picked = vec![];
    let fresh = !work.join("men.db").exists();
    fs::create_dir_all(work)?;
    let mut st = crate::store::Store::open_at(work, 5000)?;
    let t0 = Instant::now();
    if fresh {
        st.conn.execute_batch("PRAGMA synchronous=OFF;")?;
        let tx = st.conn.unchecked_transaction()?;
        for q in &qs {
            let p = q["question_id"].as_str().unwrap_or("");
            tx.execute("INSERT INTO projects(id,name,created_at) VALUES(?1,?1,'')", [p])?;
            tx.execute("INSERT INTO checkouts(id,project_id,root,kind,created_at,last_seen) VALUES(?1,?1,?2,'plain','','')", params![p, format!("/longmem/{p}")])?;
            tx.execute("INSERT INTO worktrees(id,checkout_id,project_id,root,created_at,last_seen) VALUES(?1,?1,?1,?2,'','')", params![p, format!("/longmem/{p}")])?;
            for ((sid, date), turns) in q["haystack_session_ids"].as_array().into_iter().flatten().zip(q["haystack_dates"].as_array().into_iter().flatten()).zip(q["haystack_sessions"].as_array().into_iter().flatten()) {
                let d = date.as_str().unwrap_or("").replace('/', "-");
                let ms = crate::util::parse_iso(&format!("{}T{}:00Z", d.get(..10).unwrap_or("2023-01-01"), d.get(d.len().saturating_sub(5)..).unwrap_or("00:00"))).unwrap_or(0);
                for (i, t) in turns.as_array().into_iter().flatten().enumerate() {
                    let id = format!("{p}|{}|{i}", sid.as_str().unwrap_or(""));
                    let kind = if t["role"] == "user" { "user_prompt" } else { "assistant_message" };
                    tx.execute(
                        "INSERT OR IGNORE INTO events(id,schema_ver,idem_key,project_id,checkout_id,worktree_id,session_id,kind,source,provenance,observed_at,accepted_at,observed_ms,summary)
                         VALUES(?1,1,?1,?2,?2,?2,?3,?4,'longmem','user',?5,?5,?6,?7)",
                        params![id, p, sid.as_str(), kind, d, ms, t["content"].as_str().unwrap_or("")],
                    )?;
                }
            }
        }
        tx.commit()?;
    }
    while crate::indexer::drain(&mut st, 60_000)?.events > 0 {}
    let semantic = !lexical && crate::embed::installed(&st.home);
    if semantic {
        crate::embed::set_mode(crate::embed::Mode::Local);
        crate::embed::index_pending(&mut st, crate::embed::Mode::Local, usize::MAX, i64::MAX)?;
    }
    let prepared = t0.elapsed().as_secs_f64();
    let mut per: std::collections::BTreeMap<String, [usize; 6]> = Default::default();
    let mut lat = vec![];
    // MEN_LONGMEM_CONTROL=1: every haystack is asked another question; the evidence should then not be found
    let control = std::env::var_os("MEN_LONGMEM_CONTROL").is_some();
    for (qi, q) in qs.iter().enumerate() {
        let asked = if control { qs[(qi + 7) % qs.len()] } else { q };
        let p = q["question_id"].as_str().unwrap_or("");
        let id = crate::ident::Ident {
            loc: crate::ident::Location { root: PathBuf::from(format!("/longmem/{p}")), git_dir: None, common_dir: None, head: None, branch: None },
            project_id: p.into(),
            checkout_id: p.into(),
            worktree_id: p.into(),
        };
        let t = Instant::now();
        let v = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: asked["question"].as_str().unwrap_or(""), kind: Some("event"), scope: "project", as_of: None, budget: 1_000_000, cursor: 0, limit: 50, lexical_only: !semantic })?;
        lat.push(t.elapsed().as_secs_f64() * 1000.0);
        let mut found: Vec<&str> = vec![];
        for r in v["results"].as_array().into_iter().flatten() {
            let s = r["id"].as_str().and_then(|x| x.split('|').nth(1)).unwrap_or("");
            if !found.contains(&s) {
                found.push(s);
            }
        }
        if dump.is_some() {
            picked.push(json!({"question_id": p, "sessions": found.iter().take(10).collect::<Vec<_>>()}));
            if unanswerable(q) {
                continue;
            }
        }
        let gold: Vec<&str> = q["answer_session_ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
        for k in ["all", q["question_type"].as_str().unwrap_or("")] {
            let e = per.entry(k.to_string()).or_default();
            e[0] += 1;
            for (i, n) in [(1, 1), (2, 5), (3, 10)] {
                e[i] += found.iter().take(n).any(|s| gold.contains(s)) as usize;
            }
            for (i, n) in [(4, 5), (5, 10)] {
                e[i] += gold.iter().all(|g| found.iter().take(n).any(|s| s == g)) as usize;
            }
        }
    }
    if let Some(f) = dump {
        fs::write(f, serde_json::to_string(&picked)?)?;
    }
    let pct = |a: usize, n: usize| (1000.0 * a as f64 / n.max(1) as f64).round() / 10.0;
    Ok(json!({"dataset": "LongMemEval-S (cleaned), retrieval of answer sessions", "mode": if semantic { "hybrid" } else { "lexical" }, "questions": qs.len(), "prepare_s": prepared.round(),
        "by_type": per.iter().map(|(k, e)| (k.clone(), json!({"n": e[0], "any@1": pct(e[1], e[0]), "any@5": pct(e[2], e[0]), "any@10": pct(e[3], e[0]), "all@5": pct(e[4], e[0]), "all@10": pct(e[5], e[0])}))).collect::<serde_json::Map<_, _>>(),
        "recall_latency_ms": stats(lat)}))
}

fn real_eval(n: usize, lexical: bool) -> Result<Value> {
    let live = crate::store::Store::open(5000)?;
    let work = PathBuf::from(format!("/Volumes/WORK/MEN/bench/eval-real-home-{}", now_ms()));
    fs::create_dir_all(&work)?;
    {
        let mut dst = rusqlite::Connection::open(work.join("men.db"))?;
        let b = rusqlite::backup::Backup::new(&live.conn, &mut dst)?;
        b.run_to_completion(1000, std::time::Duration::from_millis(0), None)?;
    }
    drop(live); // the copy finds the installation's model through the home pointer
    let mut st = crate::store::Store::open_at(&work, 5000)?;
    let semantic = !lexical && crate::embed::installed(&work);
    if semantic {
        crate::embed::set_mode(crate::embed::Mode::Local);
    }
    // a spread sample: newest first within each kind
    let mut q = st.conn.prepare(
        "SELECT m.id, m.key, m.title, m.kind, m.project_id, (SELECT w.id FROM worktrees w WHERE w.project_id=m.project_id ORDER BY w.last_seen DESC LIMIT 1)
         FROM memories m WHERE m.status='active' AND m.tombstoned=0 AND m.project_id IS NOT NULL AND length(m.title) >= 25
         ORDER BY substr(m.id, -6) LIMIT ?",
    )?;
    let rows: Vec<(String, String, String, String, String, Option<String>)> =
        q.query_map([n as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.flatten().collect();
    drop(q);
    let stop: std::collections::HashSet<&str> = ["the", "and", "for", "with", "from", "that", "this", "when", "into", "koji", "koja", "koje", "kada", "nije", "jeste", "samo", "preko", "posle", "zbog", "treba", "mora", "nema", "will", "must", "should", "uses", "used", "have", "has", "was", "were", "are", "its"].into_iter().collect();
    let (mut at1, mut at5, mut asked) = (0, 0, 0);
    let mut lat = vec![];
    let mut misses = vec![];
    let mut per_kind: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for (mid, key, title, kind, _proj, wt) in rows {
        let Some(wt) = wt else { continue };
        let Some(id) = crate::ident::ident_for_worktree(&st, &wt) else { continue };
        let mut words: Vec<String> = title
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '-'))
            .map(|w| w.trim_matches(|c: char| c == '.' || c == '-').to_string())
            .filter(|w| w.chars().count() >= 4 && !stop.contains(w.to_lowercase().as_str()))
            .collect();
        words.dedup();
        if words.len() < 3 {
            continue;
        }
        // the most specific words (longest), shuffled out of their original order
        words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
        words.truncate(4);
        words.reverse();
        let query = words.join(" ");
        asked += 1;
        let t = Instant::now();
        let v = crate::recall::recall(&st, &id, &crate::recall::RecallArgs { query: &query, kind: Some("memory"), scope: "project", as_of: None, budget: 1500, cursor: 0, limit: 5, lexical_only: !semantic })?;
        lat.push(t.elapsed().as_secs_f64() * 1000.0);
        let res = v["results"].as_array().cloned().unwrap_or_default();
        let pos = res.iter().position(|r| {
            let rid = r["id"].as_str().unwrap_or("");
            rid == mid || rid.split(".v").next() == Some(key.as_str())
        });
        let e = per_kind.entry(kind.clone()).or_default();
        e.0 += 1;
        match pos {
            Some(p) => {
                at5 += 1;
                e.1 += 1;
                if p == 0 {
                    at1 += 1;
                }
            }
            None => misses.push(json!({"query": query, "expected": trunc(&title, 120), "got": res.iter().take(2).map(|r| trunc(r["title"].as_str().unwrap_or(""), 80)).collect::<Vec<_>>()})),
        }
    }
    let _ = &mut st;
    drop(st);
    let _ = fs::remove_dir_all(&work);
    Ok(json!({"private": "built from your own memories — keep on this disk, never commit", "mode": if semantic { "hybrid" } else { "lexical" }, "asked": asked,
        "recall_at_1": format!("{at1}/{asked}"), "recall_at_5": format!("{at5}/{asked}"),
        "per_kind_at5": per_kind.iter().map(|(k, (n, h))| (k.clone(), json!(format!("{h}/{n}")))).collect::<serde_json::Map<_, _>>(),
        "latency_ms": stats(lat), "misses": misses}))
}

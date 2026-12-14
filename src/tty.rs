//! Terminal presentation for interactive commands (`men init`, `men forget project`): steps with a
//! spinner and a progress bar, colours, yes/no questions. Only when stdout is a terminal; otherwise the
//! commands print their plain text (scripts and tests read that).
use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub fn interactive() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_TTY").is_none() && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
}

fn color() -> bool {
    std::env::var_os("NO_COLOR").is_none()
}

fn paint(code: &str, s: &str) -> String {
    if color() { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
}
pub fn bold(s: &str) -> String {
    paint("1", s)
}
pub fn dim(s: &str) -> String {
    paint("2", s)
}
pub fn green(s: &str) -> String {
    paint("32", s)
}
pub fn red(s: &str) -> String {
    paint("31", s)
}
pub fn yellow(s: &str) -> String {
    paint("33", s)
}
pub fn cyan(s: &str) -> String {
    paint("36", s)
}

const LABEL_W: usize = 15;

fn label(l: &str) -> String {
    format!("{l:<LABEL_W$}")
}

/// A finished step: `✓ Label        detail`.
pub fn ok(l: &str, detail: &str) {
    println!("  {} {}{}", green("✓"), bold(&label(l)), detail);
}
pub fn warn(l: &str, detail: &str) {
    println!("  {} {}{}", yellow("!"), bold(&label(l)), detail);
}
pub fn fail(l: &str, detail: &str) {
    println!("  {} {}{}", red("✗"), bold(&label(l)), detail);
}
pub fn note(s: &str) {
    println!("  {}  {}", " ", dim(s));
}

/// Title line: `◆ MEN  project-name`
pub fn title(main: &str, sub: &str) {
    println!();
    println!("  {} {}  {}", cyan("◆"), bold(main), dim(sub));
    println!();
}

pub fn bar(done: usize, total: usize, width: usize) -> String {
    let f = if total == 0 { 0 } else { (done.min(total) * width) / total };
    format!("{}{}", cyan(&"█".repeat(f)), dim(&"░".repeat(width - f)))
}

pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn secs(ms: i64) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f64 / 1000.0) }
}

/// A running step: a spinner (and a progress bar when `progress` reports a total) redrawn in place.
pub struct Step {
    stop: Arc<AtomicBool>,
    h: Option<std::thread::JoinHandle<()>>,
    label: String,
    t0: Instant,
}

/// Progress of the work: (done, total); total 0 = unknown.
pub type Progress = fn() -> (usize, usize);

impl Step {
    pub fn start(l: &str, what: &str, progress: Option<Progress>) -> Step {
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, l2, w2) = (stop.clone(), l.to_string(), what.to_string());
        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let mut i = 0;
            while !s2.load(Ordering::SeqCst) {
                let mut line = format!("  {} {}{}", cyan(frames[i % frames.len()]), bold(&label(&l2)), w2);
                if let Some(p) = &progress {
                    let (d, t) = p();
                    if t > 0 {
                        line = format!("  {} {}{}  {} {}", cyan(frames[i % frames.len()]), bold(&label(&l2)), bar(d, t, 24), thousands(d), dim(&format!("/ {}", thousands(t))));
                    }
                }
                let el = t0.elapsed().as_secs();
                if el >= 2 {
                    line.push_str(&dim(&format!("  {el}s")));
                }
                print!("\r\x1b[2K{line}");
                let _ = std::io::stdout().flush();
                i += 1;
                std::thread::sleep(Duration::from_millis(80));
            }
        });
        Step { stop, h: Some(h), label: l.to_string(), t0 }
    }
    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
        print!("\r\x1b[2K");
        let _ = std::io::stdout().flush();
    }
    pub fn elapsed_ms(&self) -> i64 {
        self.t0.elapsed().as_millis() as i64
    }
    pub fn ok(mut self, detail: &str) {
        self.halt();
        ok(&self.label.clone(), detail);
    }
    pub fn fail(mut self, detail: &str) {
        self.halt();
        fail(&self.label.clone(), detail);
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        if self.h.is_some() {
            self.halt();
        }
    }
}

/// Ask a yes/no question on the terminal (default: no).
pub fn confirm(q: &str) -> bool {
    print!("  {} {} {} ", yellow("?"), q, dim("[y/N]"));
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    if std::io::stdin().read_line(&mut s).is_err() {
        return false;
    }
    matches!(s.trim().to_lowercase().as_str(), "y" | "yes" | "d" | "da")
}

/// Ask for a line of text.
pub fn ask(q: &str) -> String {
    print!("  {} {} ", yellow("?"), q);
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    s.trim().to_string()
}

/// A raw error turned into something a person can act on.
pub fn friendly(e: &anyhow::Error) -> String {
    let s = format!("{e:#}");
    if s.contains("database is locked") || s.contains("database is busy") {
        "the memory store is busy — another MEN process (a Claude session, the web interface) is writing right now. Run the command again in a moment; it continues where it stopped.".into()
    } else if s.contains("Permission denied") || s.contains("Operation not permitted") {
        format!("no permission to read or write here ({}). On macOS, check Full Disk Access for your terminal.", s.lines().next().unwrap_or(""))
    } else {
        s
    }
}

//! CLI commands.
use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use crate::backup;
use crate::handoff::{self, ResumeOpts};
use crate::ident::{self, Ident, short};
use crate::indexer;
use crate::integrate;
use crate::knowledge;
use crate::mcp;
use crate::objects;
use crate::recall;
use crate::snapshot;
use crate::store::{self, Store};
use crate::util::{iso, now_iso, now_ms, parse_when};

pub fn unified(a: &str, b: &str, la: &str, lb: &str) -> String {
    let d = similar::TextDiff::from_lines(a, b);
    d.unified_diff().context_radius(3).header(la, lb).to_string()
}

#[derive(Parser)]
#[command(name = "men", version, about = "MEN — local persistent memory for Claude Code")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
    /// Working directory (default: current)
    #[arg(long, global = true)]
    pub cwd: Option<PathBuf>,
    /// JSON output
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Initialize MEN for this directory/repo (idempotent)
    Init {
        /// Store to use. Becomes the default for every session only when there is none yet, or with --make-default
        #[arg(long)]
        home: Option<PathBuf>,
        /// Make --home the default store of every session (~/.config/men/home); only in your own terminal
        #[arg(long)]
        make_default: bool,
        #[arg(long)]
        name: Option<String>,
        /// Link this checkout to an existing project (ID or name)
        #[arg(long)]
        link: Option<String>,
        #[arg(long)]
        no_scan: bool,
        /// Only initialize: do not connect this folder to Claude Code (hooks, MCP, CLAUDE.md block)
        #[arg(long)]
        no_integrate: bool,
        /// Record the folder even if it looks like a folder of projects (home, Desktop, ~/Projects…)
        #[arg(long)]
        force: bool,
    },
    /// Add MCP, hooks and the CLAUDE.md block (shows a diff); initializes the folder first if needed
    Integrate {
        #[arg(default_value = "claude")]
        target: String,
        #[arg(long)]
        dry_run: bool,
        /// Hooks in .claude/settings.json instead of settings.local.json
        #[arg(long)]
        shared: bool,
        /// For every Claude session: hooks in ~/.claude/settings.json, user-scope MCP, block in ~/.claude/CLAUDE.md;
        /// a git repo initializes itself on its first session (opt out: a .nomen file in the repo, or --no-auto-init)
        #[arg(long)]
        global: bool,
        /// With --global: do not initialize new repos automatically
        #[arg(long)]
        no_auto_init: bool,
        /// With --global: do not download the search-by-meaning model
        #[arg(long)]
        no_vectors: bool,
        /// With --global: do not start the web interface (nor start it with each session)
        #[arg(long)]
        no_ui: bool,
    },
    /// One command for everything: MEN in every Claude session, search by meaning, the web interface
    /// (= men integrate claude --global)
    Setup {
        /// Show what would change, change nothing
        #[arg(long)]
        dry_run: bool,
        /// Do not initialize new git repos automatically on their first session
        #[arg(long)]
        no_auto_init: bool,
        /// Do not download the search-by-meaning model
        #[arg(long)]
        no_vectors: bool,
        /// Do not start the web interface (nor start it with each session)
        #[arg(long)]
        no_ui: bool,
    },
    /// Remove only MEN entries
    Unintegrate {
        #[arg(default_value = "claude")]
        target: String,
        #[arg(long)]
        dry_run: bool,
        /// Remove the global integration (~/.claude)
        #[arg(long)]
        global: bool,
    },
    /// Store state, index backlog, hooks, last backup
    Status {
        /// Also list all projects in the store
        #[arg(long)]
        all: bool,
    },
    /// Health checks (store, database, hooks, MCP, PATH)
    Doctor,
    /// Read-only: what is already stored that today's secret rules would not let through (paths and kinds, never values)
    Audit {
        /// All projects in the store (default: this project)
        #[arg(long)]
        all: bool,
        /// Secrets the vault knows that old records still hold in clear text (the whole store; counts only)
        #[arg(long)]
        mask: bool,
        /// With --mask: replace them by their reference (the values stay in the vault)
        #[arg(long, requires = "mask")]
        apply: bool,
        /// With --mask: leave this entry alone (V-…; repeatable)
        #[arg(long, requires = "mask")]
        skip: Vec<String>,
    },
    /// Search (code, symbols, decisions, events)
    Search {
        query: Vec<String>,
        #[arg(long = "type")]
        kind: Option<String>,
        #[arg(long, default_value = "project")]
        scope: String,
        #[arg(long)]
        as_of: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        cursor: usize,
        #[arg(long, default_value_t = 2000)]
        budget: usize,
    },
    /// Show a record by ID (E-…, D-…, T-…, C-…, S-…, file:…, symbol:…)
    Show {
        id: String,
        #[arg(long, default_value_t = 50000)]
        max_bytes: usize,
    },
    /// Version history of a file
    History { path: String },
    /// Diff a file between two points (S-…, C-…, S#n, date, now), or a decision vs now
    Diff {
        path: Option<String>,
        #[arg(long, default_value = "last")]
        from: String,
        #[arg(long, default_value = "now")]
        to: String,
        #[arg(long)]
        decision: Option<String>,
    },
    /// Record a checkpoint of the current task (done / tried / open / next step)
    Checkpoint {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        done: Vec<String>,
        #[arg(long)]
        tried: Vec<String>,
        #[arg(long)]
        open: Vec<String>,
        #[arg(long)]
        next: Option<String>,
    },
    /// Reconciliation snapshot of the working tree; --show ID for the manifest; restore into a new directory
    Snapshot {
        #[arg(long)]
        show: Option<String>,
        #[arg(long)]
        restore: Option<String>,
        #[arg(long)]
        into: Option<PathBuf>,
        #[arg(long)]
        pause_after: Option<usize>,
    },
    /// Write the Markdown export (Memory/)
    Export,
    /// Consistent incremental backup to a destination directory
    Backup { dest: PathBuf },
    /// Restore a backup into an empty directory
    Restore {
        src: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        tombstones: Option<PathBuf>,
    },
    /// Verify database integrity and stored objects
    Verify,
    /// Give back disk space: repeated rows of older versions, index leftovers (history is kept; needs free space about the size of the store)
    Compact,
    /// Rebuild derived indexes from stored sources (--path for a partial reindex)
    Reindex {
        #[arg(long)]
        path: Option<String>,
    },
    /// Forget permanently: memory|event|path|text|project <target>  (without --yes: preview of the consequences only)
    Forget {
        kind: String,
        target: String,
        #[arg(long)]
        yes: bool,
        /// Add the path to exclude so it is no longer recorded
        #[arg(long)]
        exclude: bool,
    },
    /// Handoff for continuing work (what still holds, what changed, what is open, next step)
    Resume {
        #[arg(long)]
        task: Option<String>,
        #[arg(long, default_value_t = 1200)]
        budget: usize,
    },
    /// Changes between two points (snapshot, checkpoint, date)
    Changes {
        from: String,
        #[arg(default_value = "now")]
        to: String,
    },
    /// Remember (as the user; from an agent's shell as a model claim)
    Remember {
        kind: String,
        text: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        rationale: Option<String>,
        #[arg(long = "alt")]
        alternatives: Vec<String>,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        expected_version: Option<i64>,
        #[arg(long, default_value = "project")]
        scope: String,
        #[arg(long)]
        path: Vec<String>,
    },
    /// Rules: list | add <text> | confirm <KEY> | edit <KEY> <text> | retract <KEY>
    Rule { action: String, args: Vec<String> },
    /// Tasks: list | new <title> | done <ID> | reopen <ID> | abandon <ID>
    Task { action: String, args: Vec<String> },
    /// Project configuration: get | set <key> <value>
    Config { action: String, args: Vec<String> },
    /// Import a Claude Code transcript (.jsonl)
    ImportTranscript {
        path: PathBuf,
        /// <path> is ~/.claude/projects: take only Claude's answers, for the sessions MEN already knows
        #[arg(long)]
        answers: bool,
    },
    /// Import work recorded by another agent (JSON lines: id, ask, steps[{cmd,rc,out}], diff)
    ImportEpisodes { path: PathBuf },
    /// How a similar task was handled before (a request E-…, a recipe RC-…, or a description)
    Replay {
        what: Vec<String>,
        /// only list the closest earlier requests with their similarity (for tuning)
        #[arg(long)]
        candidates: bool,
    },
    /// What MEN would add to a prompt right now (records nothing; for tests and benchmarks)
    Preview {
        prompt: Vec<String>,
        /// the text is the output of a failed command: what would be shown at that moment
        #[arg(long)]
        failure: bool,
    },
    /// Choose the records that matter for a request (internal; --ask <file> only prints the choice)
    #[command(hide = true)]
    Judge {
        #[arg(long)]
        job: Option<PathBuf>,
        #[arg(long)]
        ask: Option<PathBuf>,
        /// the text is a command: what it goes against
        #[arg(long)]
        action: bool,
        /// a search as `men_recall` does it, checked by the model
        #[arg(long)]
        check: Option<String>,
    },
    /// Parts of MEN that can be switched on and off
    Feature {
        name: Option<String>,
        /// on | off
        state: Option<String>,
    },
    /// Does memory help? Results of the quiet trial; --hold-back N keeps memory out of N% of prompts (0 = off)
    Impact {
        #[arg(long)]
        hold_back: Option<i64>,
        /// All projects (default: this one)
        #[arg(long)]
        all: bool,
    },
    /// Take another MEN store's knowledge (events, memories, tasks, checkpoints, entities, vault) into this one
    ImportStore { path: PathBuf },
    /// Remove unreferenced objects older than the grace period
    Gc {
        #[arg(long, default_value_t = 86400)]
        grace_secs: u64,
    },
    /// Claude Code hook (reads JSON from stdin)
    Hook {
        event: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// MCP server over stdio
    Mcp {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// Long-running watcher/indexer
    Worker,
    /// Bounded background work (spool replay, scan, index, export)
    Drain {
        #[arg(long)]
        scan: bool,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        tool_use_id: Option<String>,
        #[arg(long, default_value_t = 5000)]
        budget_ms: i64,
        #[arg(long)]
        export: bool,
    },
    /// Local web interface (127.0.0.1 only)
    Ui {
        #[arg(long, default_value_t = 7777)]
        port: u16,
        /// Open in the browser
        #[arg(long)]
        open: bool,
        /// on | off — at Claude session start a hook brings the interface up on this port if it is not running
        #[arg(long)]
        autostart: Option<String>,
    },
    /// Connect this machine to a MEN Hub on a server (add | remove | sync | status)
    #[command(subcommand)]
    Remote(crate::remote::RemoteCmd),
    /// Run this store as a MEN Hub: shared memory for all your machines (sync API, MCP over HTTP, web UI)
    Server {
        /// Address to listen on (put HTTPS in front: Caddy, nginx or Tailscale)
        #[arg(long, default_value = "127.0.0.1:7777")]
        bind: String,
        /// Mark the login cookie Secure even without X-Forwarded-Proto (when TLS terminates in front)
        #[arg(long)]
        secure_cookies: bool,
        #[command(subcommand)]
        cmd: Option<crate::remote::ServerCmd>,
    },
    /// Consolidation ("sleep"): extract durable knowledge from conversations (--session ID | --pending | --recent N)
    Consolidate {
        #[arg(long)]
        session: Option<String>,
        /// the session has ended (do not wait for more content)
        #[arg(long = "final")]
        final_run: bool,
        /// even over the daily limit / when disabled
        #[arg(long)]
        force: bool,
        /// all idle sessions with unconsolidated conversation
        #[arg(long)]
        pending: bool,
        /// the last N sessions (including ones older than 3 days)
        #[arg(long)]
        recent: Option<usize>,
        #[arg(long)]
        cwd_hint: Option<String>,
    },
    /// Knowledge maintenance: entities, importance, consolidation of leftover sessions
    Maintain,
    /// Automatic review of extracted entries: status | run | restore <key>
    Review { action: Option<String>, key: Option<String> },
    /// Vectors for semantic search: status | build | install (downloads the 500 MB multilingual model once)
    Vectors { action: String, args: Vec<String> },
    /// Entities (people, servers, devices…): without a name a list, with a name its card
    Entity {
        name: Vec<String>,
        #[arg(long = "type")]
        typ: Option<String>,
    },
    /// What MEN knows about you personally (+ brief of the current project)
    Profile,
    /// What was done: yesterday | "last week" | "dec 10" | 2026-12-01 (--all for every project)
    Timeline {
        when: Vec<String>,
        #[arg(long)]
        all: bool,
    },
    /// Global settings: get | set llm_consolidation on|off | set llm_daily_limit N | set auto_backup_hours N | set auto_backup_dest2 <path> (a second backup destination; "" turns it off)
    Settings { action: String, args: Vec<String> },
    /// Vault: passwords, keys and tokens MEN has seen, encrypted (key in the macOS Keychain).
    /// list | find <words…> | get <V-…> [--copy] | add <name> [--note …] (value from stdin) | note <V-…> <text>
    /// | rm <V-…> | import | log | reveal [prompt|always|never] | key export|import | status
    Vault {
        #[arg(default_value = "list")]
        action: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Benchmark: gen <dir> --files N | run <dir>
    Bench { action: String, args: Vec<String> },
    /// Write down which questions memories and used files answer (normally done in the background, a batch at a time)
    Questions {
        /// at most this many model calls
        #[arg(long, default_value_t = 1)]
        calls: usize,
        /// every current file, not only those sessions worked with
        #[arg(long)]
        all_files: bool,
    },
    /// Quality evaluation: run <dataset.json> [workdir] [--lexical]
    Eval {
        action: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

fn cwd(c: &Option<PathBuf>) -> PathBuf {
    c.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

pub fn open_id(c: &Option<PathBuf>) -> Result<(Store, Ident)> {
    let st = Store::open(5000)?;
    let d = cwd(c);
    let mut id = ident::resolve(&st, &d)?.ok_or_else(|| anyhow!("NOT_INITIALIZED: {} is not initialized (men init)", d.display()))?;
    ident::refresh_head(&mut id);
    crate::vault::enter(&st, &id, std::env::var("MEN_SESSION_ID").ok().as_deref(), if agent_shell() { "men CLI (Claude)" } else { "men CLI" });
    Ok((st, id))
}

fn print(json_mode: bool, v: &Value, text: impl FnOnce() -> String) {
    if json_mode {
        println!("{}", serde_json::to_string_pretty(v).unwrap());
    } else {
        print!("{}", text());
    }
}

/// True when this process was started from an agent's shell: Claude Code sets `CLAUDECODE=1` in
/// every command the model runs. There the caller is the model, not the user, so the CLI must not
/// grant user authority (rule confirmation, forgetting, …). `MEN_TRUST_SHELL=1` is the explicit
/// escape hatch for the user and the test suite (the PreToolUse hook denies setting it from Bash).
pub fn agent_shell() -> bool {
    let nonempty = |k: &str| std::env::var_os(k).map(|v| !v.is_empty()).unwrap_or(false);
    // Codex, Gemini CLI and Cursor mark the shells they start too
    (nonempty("CLAUDECODE") || nonempty("CODEX_THREAD_ID") || nonempty("CODEX_SANDBOX") || nonempty("GEMINI_CLI") || nonempty("CURSOR_AGENT")) && std::env::var_os("MEN_TRUST_SHELL").map(|v| v != "1").unwrap_or(true)
}

/// "user" in the user's own terminal, "model" in an agent's shell.
fn shell_caller() -> &'static str {
    if agent_shell() { "model-cli" } else { "user" }
}

pub const USER_ONLY_HINT: &str = "in their own terminal (outside Claude Code) or in the MEN web interface (http://men.localhost)";

/// Refuse a user-only action requested from an agent's shell. Exit code 3, nothing is changed.
fn refuse_agent(json_mode: bool, what: &str) -> Result<i32> {
    let msg = format!("REFUSED: {what} can only be done by the user personally, {USER_ONLY_HINT}. The command was run from an agent's shell (CLAUDECODE), so nothing was changed.");
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&json!({"ok": false, "error": "USER_ONLY", "message": msg})).unwrap());
    }
    eprintln!("men: {msg}");
    Ok(3)
}

fn exe() -> String {
    std::env::current_exe().ok().and_then(|p| fs::canonicalize(p).ok()).map(|p| p.to_string_lossy().to_string()).unwrap_or("men".into())
}

/// A folder that holds projects rather than being one: home, Desktop/Documents/Downloads, the filesystem
/// root, or a folder with several project folders directly inside. `None` = fine to record as one project.
pub fn broad_folder(d: &Path) -> Option<String> {
    let d = fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf());
    if ident::locate(&d).map(|l| l.git_dir.is_some()).unwrap_or(false) {
        return None; // inside a git repo: the repo is the project
    }
    let home = std::env::var("HOME").ok().map(PathBuf::from).and_then(|h| fs::canonicalize(h).ok());
    if d.parent().is_none() {
        return Some("the root of the disk".into());
    }
    if let Some(h) = &home {
        if &d == h {
            return Some("your home folder".into());
        }
        if d.parent() == Some(h.as_path()) {
            let n = d.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            if ["Desktop", "Documents", "Downloads", "Library", "Pictures", "Movies", "Music", "Applications"].contains(&n.as_str()) {
                return Some(format!("your {n} folder"));
            }
        }
    }
    let projects = project_subfolders(&d, 4);
    if projects.len() >= 3 {
        return Some(format!("a folder of projects ({}, …)", projects.join(", ")));
    }
    None
}

/// Up to `max`+1 direct subfolders that look like projects of their own.
fn project_subfolders(d: &Path, max: usize) -> Vec<String> {
    const MARKS: &[&str] = &[".git", ".men-id", "package.json", "Cargo.toml", "pyproject.toml", "go.mod", "CMakeLists.txt", "Makefile", "pom.xml", "build.gradle", "composer.json", "Gemfile", "requirements.txt"];
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && MARKS.iter().any(|m| p.join(m).exists()) {
                out.push(e.file_name().to_string_lossy().to_string());
                if out.len() > max {
                    break;
                }
            }
        }
    }
    out.sort();
    out
}

/// `men init` on a terminal: steps, a progress bar, questions instead of surprises, readable errors.
fn init_interactive(d: &Path, name: Option<&str>, link: Option<&str>, no_scan: bool, no_integrate: bool, force: bool) -> Result<i32> {
    use crate::tty;
    let folder = d.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| d.display().to_string());
    crate::tty::title("MEN", &format!("init · {}", d.display()));
    let mut st = match Store::open(30_000) {
        Ok(s) => s,
        Err(e) => {
            crate::tty::fail("Memory store", &crate::tty::friendly(&e));
            return Ok(1);
        }
    };
    let existing = ident::resolve(&st, d)?;
    if existing.is_none() && !force {
        if let Some(why) = broad_folder(d) {
            crate::tty::warn("Careful", &format!("{} is {why}.", crate::tty::bold(&folder)));
            crate::tty::note("MEN works best per project: run `men init` inside the project folder you mean.");
            println!();
            if !crate::tty::confirm(&format!("Record the whole {} folder as ONE project anyway?", crate::tty::bold(&folder))) {
                println!();
                crate::tty::note("Nothing was changed.");
                println!();
                return Ok(0);
            }
            println!();
        }
    }
    let out = match ident::init(&st, d, name, link) {
        Ok(o) => o,
        Err(e) => {
            crate::tty::fail("Project", &crate::tty::friendly(&e));
            return Ok(1);
        }
    };
    let mut id = out.ident.clone();
    ident::refresh_head(&mut id);
    let pname: String = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&id.project_id], |r| r.get(0)).unwrap_or_default();
    let canon_d = fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf());
    if out.created {
        crate::tty::ok("Project", &format!("{} {}", crate::tty::bold(&pname), crate::tty::dim(&format!("· new · {}", if id.loc.git_dir.is_some() { format!("git, {}", id.loc.branch.as_deref().unwrap_or("detached")) } else { "folder without git".into() }))));
    } else if id.loc.root != canon_d {
        crate::tty::ok("Project", &format!("{} {}", crate::tty::bold(&pname), crate::tty::dim("· already set up")));
        crate::tty::note(&format!("this folder is part of it — the project starts at {}", id.loc.root.display()));
    } else {
        crate::tty::ok("Project", &format!("{} {}", crate::tty::bold(&pname), crate::tty::dim("· already set up — checking for changes")));
    }
    if let Some(parent) = existing.as_ref().filter(|x| x.project_id != id.project_id) {
        let pn: String = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&parent.project_id], |r| r.get(0)).unwrap_or_default();
        crate::tty::note(&format!("{} above is a separate project; this folder is now its own and is left out of it", parent.loc.root.display()));
        if broad_folder(&parent.loc.root).is_some() {
            crate::tty::warn("Note", &format!("{} looks like a folder of projects — if recording it was a mistake: {}", crate::tty::bold(&pn), crate::tty::bold(&format!("men forget project \"{pn}\""))));
        }
    }
    for (p, r) in &out.clone_hint {
        crate::tty::note(&format!("same history as project {p} ({r}); if this is a clone of it: men init --link {p}"));
    }
    let cfg = snapshot::policy_for(&st, &id)?.1;
    integrate::git_exclude(&id.loc.root, &cfg.export_dir, true)?;
    if !no_integrate {
        if integrate::status(&id.loc.root)["global"] == true {
            crate::tty::ok("Claude Code", &format!("connected {}", crate::tty::dim("· global, every folder")));
        } else {
            let r = integrate::plan(&id.loc.root, &exe(), true, false).and_then(|p| {
                let bdir = st.home.join("integrations").join(&id.worktree_id).join(now_ms().to_string());
                p.apply(&bdir)
            });
            match r {
                Ok(n) if n > 0 => {
                    crate::tty::ok("Claude Code", &format!("connected {}", crate::tty::dim("· hooks, MCP, CLAUDE.md block")));
                    crate::tty::note("on first start Claude Code asks you to approve the MCP server 'men'");
                }
                Ok(_) => crate::tty::ok("Claude Code", &format!("connected {}", crate::tty::dim("· already"))),
                Err(e) => crate::tty::fail("Claude Code", &crate::tty::friendly(&e)),
            }
        }
    }
    if !no_scan {
        let step = crate::tty::Step::start("Reading files", "looking around…", Some(snapshot::scan_progress));
        match snapshot::scan(&mut st, &id, "init", None, None) {
            Ok(sc) if sc.skipped_locked => step.ok(&crate::tty::dim("another scan of this folder is running; it finishes in the background")),
            Ok(sc) => {
                let get = |k: &str| sc.by_status.get(k).copied().unwrap_or(0) as usize;
                let kept = get("captured") + get("redacted");
                let mut extra = vec![];
                if get("redacted") > 0 {
                    extra.push(format!("{} with secrets removed", crate::tty::thousands(get("redacted"))));
                }
                if get("excluded") + get("metadata_only") > 0 {
                    extra.push(format!("{} skipped (ignored, binary or large)", crate::tty::thousands(get("excluded") + get("metadata_only"))));
                }
                let what = if sc.changed == 0 { "nothing changed".to_string() } else { format!("{} files remembered", crate::tty::thousands(kept)) };
                step.ok(&format!("{what} {}", crate::tty::dim(&format!("· {}{}", crate::tty::secs(sc.millis), if extra.is_empty() { String::new() } else { format!(" · {}", extra.join(" · ")) }))));
            }
            Err(e) => {
                step.fail(&crate::tty::friendly(&e));
                return Ok(1);
            }
        }
        let step = crate::tty::Step::start("Indexing", "making it searchable…", None);
        match indexer::drain(&mut st, 120_000) {
            Ok(_) => {
                let ms = step.elapsed_ms();
                step.ok(&format!("searchable {}", crate::tty::dim(&format!("· {}", crate::tty::secs(ms)))));
            }
            Err(e) => step.fail(&crate::tty::friendly(&e)),
        }
    }
    println!();
    println!("  {} {}", crate::tty::green("Ready."), "Open Claude Code here and work as usual — MEN remembers.");
    crate::tty::note(&format!("see it: http://127.0.0.1:7777 · undo: men forget project \"{pname}\""));
    println!();
    Ok(0)
}

/// `men forget project <name|id>`: preview, then (with --yes, or a typed confirmation on a terminal) remove it.
fn forget_project_cmd(target: &str, yes: bool, j: bool) -> Result<i32> {
    use crate::tty;
    let mut st = Store::open(30_000)?;
    let p = backup::project_plan(&st, target)?;
    let size = if p.bytes >= 1 << 20 { format!("{:.1} MB", p.bytes as f64 / 1048576.0) } else { format!("{} KB", p.bytes / 1024) };
    let tty_mode = !j && crate::tty::interactive();
    if tty_mode {
        crate::tty::title("MEN", &format!("forget project · {}", p.name));
        for r in &p.roots {
            crate::tty::note(&r.display().to_string());
        }
        println!();
        println!("  {}  {} files · {} events · {} entries of knowledge · {} stored", crate::tty::red("●"), crate::tty::thousands(p.files as usize), crate::tty::thousands(p.events as usize), crate::tty::thousands(p.memories as usize), size);
        println!("     {}", crate::tty::dim("removed for good; your files on disk are not touched; personal knowledge stays"));
        println!();
    } else if !j {
        println!("Forget project {} ({}): {} files, {} events, {} knowledge entries, {size} stored; folders: {}", p.name, p.id, p.files, p.events, p.memories, p.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", "));
    }
    let go = if yes {
        true
    } else if tty_mode {
        if agent_shell() {
            false
        } else {
            let t = crate::tty::ask(&format!("Type {} to confirm:", crate::tty::bold(&p.name)));
            t == p.name
        }
    } else {
        false
    };
    if !go {
        if tty_mode {
            println!();
            crate::tty::note("Nothing was changed.");
            println!();
        } else if !j {
            println!("Preview only. Repeat with --yes to execute.");
        } else {
            println!("{}", json!({"preview": true, "project": p.id, "name": p.name, "files": p.files, "events": p.events, "memories": p.memories, "bytes": p.bytes}));
        }
        return Ok(0);
    }
    if agent_shell() {
        return refuse_agent(j, "permanent deletion of a project (men forget project … --yes)");
    }
    if tty_mode {
        let step = crate::tty::Step::start("Forgetting", "removing records, indexes and stored files…", None);
        match backup::forget_project(&mut st, &p) {
            Ok(()) => step.ok(&format!("{} is gone", crate::tty::bold(&p.name))),
            Err(e) => {
                step.fail(&crate::tty::friendly(&e));
                return Ok(1);
            }
        }
        println!();
    } else {
        backup::forget_project(&mut st, &p)?;
        if j {
            println!("{}", json!({"ok": true, "forgotten": p.id, "name": p.name}));
        } else {
            println!("project {} forgotten", p.name);
        }
    }
    Ok(0)
}

fn integrate_global(install: bool, dry_run: bool, no_auto_init: bool, vectors: bool, ui: bool) -> Result<i32> {
    let st = Store::open(5000)?;
    let claude_dir = PathBuf::from(std::env::var("HOME").context("HOME is not set")?).join(".claude");
    let p = integrate::plan_global(&claude_dir, &exe(), install)?;
    print!("{}", p.diff());
    if dry_run {
        println!("(dry-run) MCP: would {} the user-scope server 'men' via `claude mcp`", if install { "register" } else { "remove" });
        return Ok(0);
    }
    let bdir = st.home.join("integrations").join("global").join(now_ms().to_string());
    let n = p.apply(&bdir)?;
    println!("applied ({n} file(s)); backups: {}", bdir.display());
    match integrate::mcp_user(&exe(), install) {
        Ok(m) => println!("{m}"),
        Err(e) => println!("MCP not configured: {e:#}"),
    }
    if install {
        st.conn.execute("INSERT OR REPLACE INTO meta(k,v) VALUES('auto_init',?)", [if no_auto_init { "off" } else { "git" }])?;
        println!(
            "MEN is enabled for every Claude session (new sessions; restart open ones). {}",
            if no_auto_init { "New repos are NOT initialized automatically: run `men init` manually." } else { "A git repo initializes itself on its first session; to opt out a single repo, put an empty `.nomen` file in its root." }
        );
        println!("Projects with their own MEN integration (men integrate claude) keep using it; global hooks do not duplicate it there.");
        // the rest of a working setup, so that this is the only command to type
        if vectors {
            if crate::embed::installed(&st.home) {
                println!("Search by meaning: model already installed.");
            } else {
                crate::hooks::spawn_background(&["vectors", "install"]);
                println!("Search by meaning: downloading the model in the background (~500 MB, once); until then search uses words only.");
            }
        }
        if ui {
            let port = st.meta_get("ui_autostart_port")?.and_then(|p| p.parse::<u16>().ok()).unwrap_or(7777);
            st.meta_set("ui_autostart_port", &port.to_string())?;
            crate::hooks::ensure_ui(&st);
            println!("Web interface: http://127.0.0.1:{port} (starts by itself with every Claude session).");
        }
    } else {
        println!("Global MEN integration removed; project integrations were not touched.");
    }
    Ok(0)
}

fn read_secret_input(prompt: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut stdin.lock(), &mut s)?;
        return Ok(s.trim_end_matches(['\n', '\r']).to_string());
    }
    eprint!("{prompt}");
    // no echo while typing
    let fd = 0;
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    let have = unsafe { libc::tcgetattr(fd, &mut t) } == 0;
    let old = t;
    if have {
        t.c_lflag &= !libc::ECHO;
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) };
    }
    let mut line = String::new();
    let r = stdin.lock().read_line(&mut line);
    if have {
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
    }
    eprintln!();
    r?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

fn vault_cmd(c: &Option<PathBuf>, j: bool, action: &str, args: &[String]) -> Result<i32> {
    let flag = |f: &str| args.iter().any(|a| a == f);
    let j = j || flag("--json");
    let opt = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let positional: Vec<String> = {
        let mut v = vec![];
        let mut skip = false;
        for a in args {
            if skip {
                skip = false;
                continue;
            }
            if a == "--note" {
                skip = true;
                continue;
            }
            if a.starts_with("--") {
                continue;
            }
            v.push(a.clone());
        }
        v
    };
    // the project of the current directory, when there is one
    let here = Store::open(5000).ok().and_then(|st| {
        let id = ident::resolve(&st, &cwd(c)).ok().flatten()?;
        crate::vault::enter(&st, &id, std::env::var("MEN_SESSION_ID").ok().as_deref(), if agent_shell() { "men vault (Claude)" } else { "men vault" });
        Some((st, id))
    });
    let pid = here.as_ref().map(|(_, id)| id.project_id.clone());
    let render = |v: &[Value]| -> String {
        if v.is_empty() {
            return "Nothing in the vault matches.\n".into();
        }
        let mut o = String::new();
        for e in v {
            o.push_str(&format!(
                "{}  {}{}\n      {} · {} · {} · seen {}× · last {}{}\n",
                crate::tty::bold(e["id"].as_str().unwrap_or("")),
                e["title"].as_str().or(e["name"].as_str()).unwrap_or(""),
                if e["current"] == false { crate::tty::dim(" (older value)") } else { String::new() },
                e["name"].as_str().unwrap_or(""),
                e["project"].as_str().unwrap_or("no project"),
                e["source"].as_str().unwrap_or(""),
                e["seen"],
                &e["last_seen"].as_str().unwrap_or("")[..10.min(e["last_seen"].as_str().unwrap_or("").len())],
                e["note"].as_str().map(|n| format!("\n      note: {n}")).or_else(|| e["context"].as_str().map(|x| format!("\n      {}", crate::tty::dim(&crate::util::trunc(x, 110))))).unwrap_or_default()
            ));
        }
        o.push_str(&crate::tty::dim("Value: men vault get <V-…> --copy (to the clipboard) or without --copy (printed).\n"));
        o
    };
    match action {
        "list" | "ls" => {
            let all = flag("--all") || pid.is_none();
            let v = crate::vault::list(if all { None } else { pid.as_deref() }, flag("--old"), 500)?;
            print(j, &json!({"entries": v}), || {
                let mut s = render(&v);
                if !all {
                    s.push_str(&crate::tty::dim("This project only; --all for every project.\n"));
                }
                s
            });
        }
        "find" | "search" => {
            let q = positional.join(" ");
            let v = crate::vault::find(&q, pid.as_deref(), flag("--old"), 20)?;
            print(j, &json!({"entries": v}), || render(&v));
        }
        "get" | "show" => {
            let id = positional.first().ok_or_else(|| anyhow!("usage: men vault get <V-…> [--copy]"))?;
            let who = if agent_shell() { "model" } else { "user" };
            if who == "model" {
                let sess = std::env::var("MEN_SESSION_ID").ok().or_else(|| std::env::var("CLAUDE_CODE_SESSION_ID").ok());
                let (st, wt) = match &here {
                    Some((st, id)) => (Some(&st.conn), Some(id.worktree_id.clone())),
                    None => (None, None),
                };
                let here_dir = cwd(c).to_string_lossy().to_string();
                let ok = crate::vault::may_reveal("model", st, sess.as_deref(), wt.as_deref(), Some(&here_dir));
                if let Err(e) = ok {
                    eprintln!("men: {e}");
                    return Ok(3);
                }
            }
            let (meta, value) = crate::vault::reveal(id, who, std::env::var("MEN_SESSION_ID").ok().as_deref(), if flag("--copy") { "cli copy" } else { "cli" })?;
            if flag("--copy") {
                use std::io::Write;
                let mut ch = std::process::Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn().context("pbcopy")?;
                ch.stdin.take().unwrap().write_all(value.as_bytes())?;
                ch.wait()?;
                println!("{} {} copied to the clipboard.", meta["id"].as_str().unwrap_or(""), meta["name"].as_str().unwrap_or(""));
            } else if j {
                println!("{}", serde_json::to_string_pretty(&json!({"entry": meta, "value": value}))?);
            } else {
                println!("{value}");
            }
        }
        "add" | "put" => {
            let name = positional.first().ok_or_else(|| anyhow!("usage: men vault add <name> [--note …]  (the value is read from stdin)"))?;
            let value = read_secret_input(&format!("Value for {name} (not shown): "))?;
            if value.is_empty() {
                bail!("empty value, nothing stored");
            }
            let ctx = match &here {
                Some((st, id)) => {
                    let n: Option<String> = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&id.project_id], |r| r.get(0)).ok();
                    crate::vault::context_from(id, n, None, if agent_shell() { "added by Claude" } else { "added by the user" })
                }
                None => crate::vault::VCtx { source: "added by the user".into(), ..Default::default() },
            };
            let id = crate::vault::put(name, &value, opt("--note").as_deref(), ctx)?;
            print(j, &json!({"id": id}), || format!("Stored as {id} ({name}).\n"));
        }
        "note" => {
            let (id, text) = (positional.first(), positional[1.min(positional.len())..].join(" "));
            let id = id.ok_or_else(|| anyhow!("usage: men vault note <V-…> <text>"))?;
            if !crate::vault::set_note(id, &text)? {
                bail!("no vault entry {id}");
            }
            println!("Note saved.");
        }
        "rm" | "remove" | "delete" => {
            if agent_shell() {
                return refuse_agent(j, "removing a vault entry (men vault rm)");
            }
            let id = positional.first().ok_or_else(|| anyhow!("usage: men vault rm <V-…>"))?;
            if !crate::vault::remove(id)? {
                bail!("no vault entry {id}");
            }
            println!("{id} removed from the vault (text elsewhere in MEN keeps only the reference).");
        }
        "import" => {
            let st = match here {
                Some((st, _)) => st,
                None => Store::open(5000)?,
            };
            let v = crate::vault::backfill(&st, flag("--files"))?;
            print(j, &v, || {
                format!(
                    "Sensitive files: {} values from {} files. Earlier text (events, memories): {} values.\nVault: {} entries ({} current).\n",
                    v["file_values"], v["files"], v["text_values"], v["vault"]["entries"], v["vault"]["current"]
                )
            });
        }
        "log" => {
            let v = crate::vault::reveals(50)?;
            print(j, &json!({"reveals": v}), || {
                if v.is_empty() {
                    return "No value has been read yet.\n".into();
                }
                v.iter()
                    .map(|r| format!("{}  {} {} · {} ({})\n", &r["at"].as_str().unwrap_or("")[..16.min(r["at"].as_str().unwrap_or("").len())], r["id"].as_str().unwrap_or(""), r["name"].as_str().unwrap_or(""), r["who"].as_str().unwrap_or(""), r["how"].as_str().unwrap_or("")))
                    .collect()
            });
        }
        "reveal" => match positional.first().map(|s| s.as_str()) {
            None => println!("reveal = {} (prompt: Claude reads values only when your own message asks for credentials; always; never)", crate::vault::stats()["reveal"].as_str().unwrap_or("prompt")),
            Some(m @ ("prompt" | "always" | "never")) => {
                if agent_shell() {
                    return refuse_agent(j, "changing who may read vault values (men vault reveal)");
                }
                crate::vault::set_setting("reveal", m)?;
                println!("reveal = {m}");
            }
            Some(x) => bail!("unknown mode {x}: prompt | always | never"),
        },
        "key" => {
            if agent_shell() {
                return refuse_agent(j, "exporting/importing the vault key (men vault key)");
            }
            match positional.first().map(|s| s.as_str()) {
                Some("export") => {
                    println!("{}", crate::vault::export_key()?);
                    eprintln!("Keep this key somewhere safe (a password manager). With it, `men vault key import` on another computer opens a restored vault.");
                }
                Some("import") => {
                    let k = read_secret_input("Vault key (64 hex characters, not shown): ")?;
                    crate::vault::import_key(&k)?;
                    println!("Key imported.");
                }
                _ => bail!("usage: men vault key export | import"),
            }
        }
        "status" => {
            let v = crate::vault::stats();
            print(j, &v, || format!("Vault: {} entries ({} current) in {} projects · key: {} · Claude reads values: {} · reads in 24 h: {}\n", v["entries"], v["current"], v["projects"], v["keystore"].as_str().unwrap_or(""), v["reveal"].as_str().unwrap_or(""), v["reveals_24h"]));
        }
        x => bail!("unknown vault action {x}: list | find | get | add | note | rm | import | log | reveal | key | status"),
    }
    Ok(0)
}

pub fn run(cli: Cli) -> Result<i32> {
    let j = cli.json;
    match cli.cmd {
        Cmd::ImportEpisodes { path } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let v = crate::replay::import_episodes(&mut st, &id, &path)?;
            println!("{}", serde_json::to_string(&v)?);
        }
        Cmd::Replay { what, candidates: true } => {
            let (st, id) = open_id(&cli.cwd)?;
            crate::embed::set_mode(crate::embed::Mode::RemoteThenLocal);
            let root = id.loc.root.to_string_lossy().to_string();
            for (e, cos) in crate::replay::similar(&st, &id, &what.join(" "), None, 40, 0.2)? {
                let t = crate::replay::trail(&st, &id.project_id, &root, &e)?;
                let sid: Option<String> = st.conn.query_row("SELECT session_id FROM events WHERE id=?", [&e], |r| r.get(0)).ok();
                println!("{}", json!({"id": e, "session": sid, "cos": cos, "changed": t.changed, "useful": t.useful()}));
            }
        }
        Cmd::Replay { what, .. } => {
            let (st, id) = open_id(&cli.cwd)?;
            crate::embed::set_mode(crate::embed::Mode::RemoteThenLocal);
            let v = crate::replay::replay(&st, &id, &what.join(" "))?;
            if j {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                for k in ["text", "path"] {
                    if let Some(t) = v[k].as_str() {
                        println!("{t}\n");
                    }
                }
                for p in v["paths"].as_array().into_iter().flatten() {
                    println!("{}\n", p.as_str().unwrap_or(""));
                }
            }
        }
        Cmd::Judge { job, ask, action, check } => {
            if let Some(q) = check {
                let (st, id) = open_id(&cli.cwd)?;
                crate::embed::set_mode(crate::embed::Mode::RemoteThenLocal);
                let a = recall::RecallArgs { query: &q, kind: None, scope: "project", as_of: None, budget: 1200, cursor: 0, limit: 10, lexical_only: false };
                let find = |a: &recall::RecallArgs| recall::recall(&st, &id, a);
                println!("{}", crate::judge::checked(&st, &id, &a, find(&a)?, find)?);
            } else if let Some(p) = job {
                crate::judge::run_job(&p)?;
            } else if let Some(p) = ask {
                let (st, id) = open_id(&cli.cwd)?;
                let v: Value = serde_json::from_slice(&fs::read(p)?)?;
                let before = v["before"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
                let t = now_ms();
                let q = crate::judge::Ask { prompt: v["prompt"].as_str().unwrap_or(""), before, at: v["at"].as_i64() };
                let picks = if action { json!(crate::judge::against(&st, &id, &q)?) } else { json!(crate::judge::choose(&st, &id, &q)?) };
                println!("{}", json!({"picks": picks, "ms": now_ms() - t}));
            }
        }
        Cmd::Preview { prompt, failure } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            if failure {
                print!("{}", crate::hooks::failure_text(&st, &id, &prompt.join(" "))?.map(|x| x.1).unwrap_or_default());
                return Ok(0);
            }
            crate::embed::set_mode(crate::embed::Mode::RemoteThenLocal);
            print!("{}", crate::hooks::delta(&mut st, &id, "preview", &prompt.join(" "), true, crate::hooks::Part::All)?);
        }
        Cmd::Feature { name, state } => {
            let st = Store::open(5000)?;
            if let Some(n) = name {
                match state.as_deref() {
                    Some("on") => crate::hooks::set_feature(&st, &n, true)?,
                    Some("off") => crate::hooks::set_feature(&st, &n, false)?,
                    None => {}
                    _ => bail!("men feature {n} on|off"),
                }
            }
            let off: Vec<String> = crate::hooks::features_off(&st).split(',').map(String::from).collect();
            for (n, what) in crate::hooks::FEATURES {
                println!("{:<9} {:<3} {what}", n, if off.iter().any(|x| x == n) { "off" } else { "on" });
            }
        }
        Cmd::Impact { hold_back, all } => return impact(&cli.cwd, hold_back, all, j),
        Cmd::Hook { event, rest } => {
            let (out, code) = crate::hooks::run(&event, rest.iter().any(|r| r == "--global"), rest.iter().position(|r| r == "--agent").and_then(|i| rest.get(i + 1)).map(|s| s.as_str()).unwrap_or("claude"));
            if !out.is_empty() {
                println!("{out}");
            }
            return Ok(code);
        }
        Cmd::Mcp { .. } => {
            let d = std::env::var("CLAUDE_PROJECT_DIR").map(PathBuf::from).unwrap_or_else(|_| cwd(&cli.cwd));
            mcp::serve(&d)?;
        }
        Cmd::Init { home, make_default, name, link, no_scan, no_integrate, force } => {
            if let Some(h) = &home {
                fs::create_dir_all(h)?;
                let h = fs::canonicalize(h)?;
                let pf = store::pointer_file();
                let current = fs::read_to_string(&pf).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                // The pointer decides where EVERY session records. A trial store (a temp folder, a store
                // made from Claude's shell) must not take that over silently.
                let set = match &current {
                    Some(c) if Path::new(c) == h => false,
                    None => !store::is_temp_dir(&h),
                    Some(_) => make_default && !agent_shell(),
                };
                if set {
                    fs::create_dir_all(pf.parent().unwrap())?;
                    fs::write(&pf, format!("{}\n", h.display()))?;
                } else if current.as_deref().map(|c| Path::new(c) != h).unwrap_or(true) {
                    eprintln!(
                        "men: {} is used for this command only; the default store {}. To use it in a shell: export MEN_HOME={}{}",
                        h.display(),
                        current.as_deref().map(|c| format!("stays {c}")).unwrap_or_else(|| "is not changed (a temporary folder is never made the default)".into()),
                        h.display(),
                        if make_default && agent_shell() { " — making it the default is for the user, in their own terminal" } else { "; to make it the default: men init --home <dir> --make-default" }
                    );
                }
                unsafe { std::env::set_var("MEN_HOME", &h) };
            }
            if !j && crate::tty::interactive() {
                return init_interactive(&cwd(&cli.cwd), name.as_deref(), link.as_deref(), no_scan, no_integrate, force);
            }
            // an interactive session waits for a busy store instead of failing after 5 s
            let mut st = Store::open(30_000)?;
            let inst = st.installation_id()?;
            let d = cwd(&cli.cwd);
            if !force && ident::resolve(&st, &d)?.is_none() {
                if let Some(why) = broad_folder(&d) {
                    bail!("{} is {why} — not one project. Run `men init` inside one of them, or `men init --force` to record the whole folder as one project.", d.display());
                }
            }
            let out = ident::init(&st, &d, name.as_deref(), link.as_deref())?;
            let mut id = out.ident.clone();
            ident::refresh_head(&mut id);
            let cfg = snapshot::policy_for(&st, &id)?.1;
            integrate::git_exclude(&id.loc.root, &cfg.export_dir, true)?;
            // one command per folder: init also connects it to Claude Code (before the scan, so the files it
            // writes are in the first snapshot), unless the global integration already covers every folder
            let integ_msg = if no_integrate {
                None
            } else if integrate::status(&id.loc.root)["global"] == true {
                Some("Claude Code: connected (global integration covers every folder).".to_string())
            } else {
                let p = integrate::plan(&id.loc.root, &exe(), true, false)?;
                let bdir = st.home.join("integrations").join(&id.worktree_id).join(now_ms().to_string());
                let n = p.apply(&bdir)?;
                Some(if n > 0 {
                    format!("Claude Code: connected — hooks, MCP and the CLAUDE.md block ({n} file(s); backups: {}).\nOn first start Claude Code asks you to approve the project MCP server 'men'.", bdir.display())
                } else {
                    "Claude Code: already connected.".to_string()
                })
            };
            let scan = if no_scan { None } else { Some(snapshot::scan(&mut st, &id, "init", None, None)?) };
            let idx = if no_scan { None } else { Some(indexer::drain(&mut st, 120_000)?) };
            let v = json!({"home": st.home, "installation": inst, "project": id.project_id, "checkout": id.checkout_id, "worktree": id.worktree_id,
                "root": id.loc.root, "git": id.loc.git_dir.is_some(), "head": id.loc.head, "branch": id.loc.branch, "created": out.created,
                "clone_candidates": out.clone_hint, "scan": scan, "index": idx});
            print(j, &v, || {
                let mut s = format!(
                    "MEN {} · store {}\nproject {} · checkout {} · worktree {}\nroot {} ({}) {}@{}\n",
                    if out.created { "initialized" } else { "already initialized" },
                    st.home.display(),
                    id.project_id,
                    id.checkout_id,
                    id.worktree_id,
                    id.loc.root.display(),
                    if id.loc.git_dir.is_some() { "git" } else { "no Git" },
                    id.loc.branch.as_deref().unwrap_or("detached"),
                    short(&id.loc.head)
                );
                if let Some(sc) = &scan {
                    s.push_str(&format!("snapshot {}: {} files, {} stored, statuses {:?}, {} ms\n", sc.snap_id, sc.walked, sc.changed, sc.by_status, sc.millis));
                }
                for (p, r) in &out.clone_hint {
                    s.push_str(&format!("note: same root commit as project {p} ({r}); if this is a clone of the same project: men init --link {p} (in the new clone)\n"));
                }
                s
            });
            if let Some(m) = integ_msg {
                if !j {
                    println!("{m}");
                }
            }
        }
        Cmd::Setup { dry_run, no_auto_init, no_vectors, no_ui } => return integrate_global(true, dry_run, no_auto_init, !no_vectors, !no_ui),
        Cmd::Integrate { target, dry_run, .. } if crate::agents::AGENTS.contains(&target.as_str()) => return other_agent(&target, true, dry_run),
        Cmd::Unintegrate { target, dry_run, .. } if crate::agents::AGENTS.contains(&target.as_str()) => {
            if !dry_run && agent_shell() {
                return refuse_agent(j, "removing the MEN integration (men unintegrate)");
            }
            return other_agent(&target, false, dry_run);
        }
        Cmd::Integrate { target, dry_run, shared, global, no_auto_init, no_vectors, no_ui } => {
            if target != "claude" {
                bail!("supported: claude, codex, gemini, cursor");
            }
            if global {
                return integrate_global(true, dry_run, no_auto_init, !no_vectors, !no_ui);
            }
            let (st, id) = match open_id(&cli.cwd) {
                Ok(x) => x,
                Err(e) if format!("{e}").starts_with("NOT_INITIALIZED") && !dry_run => {
                    // one command per folder: integrate initializes it first
                    let mut st = Store::open(5000)?;
                    let out = ident::init(&st, &cwd(&cli.cwd), None, None)?;
                    let mut id = out.ident.clone();
                    ident::refresh_head(&mut id);
                    let cfg = snapshot::policy_for(&st, &id)?.1;
                    integrate::git_exclude(&id.loc.root, &cfg.export_dir, true)?;
                    let sc = snapshot::scan(&mut st, &id, "init", None, None)?;
                    indexer::drain(&mut st, 120_000)?;
                    println!("MEN initialized {} ({} files)", id.loc.root.display(), sc.walked);
                    (st, id)
                }
                Err(e) => return Err(e),
            };
            let p = integrate::plan(&id.loc.root, &exe(), true, shared)?;
            print!("{}", p.diff());
            if !dry_run {
                let bdir = st.home.join("integrations").join(&id.worktree_id).join(now_ms().to_string());
                let n = p.apply(&bdir)?;
                println!("applied ({n} file(s)); backups: {}", bdir.display());
                println!("Note: on first start Claude Code will ask you to approve the project MCP server 'men' (it is not approved automatically).");
            }
        }
        Cmd::Unintegrate { target, dry_run, global } => {
            if target != "claude" {
                bail!("supported: claude, codex, gemini, cursor");
            }
            if !dry_run && agent_shell() {
                return refuse_agent(j, "removing the MEN integration (men unintegrate)");
            }
            if global {
                return integrate_global(false, dry_run, false, false, false);
            }
            let (st, id) = open_id(&cli.cwd)?;
            let mut p = integrate::plan(&id.loc.root, &exe(), false, false)?;
            let p2 = integrate::plan(&id.loc.root, &exe(), false, true)?;
            for f in p2.files {
                if !p.files.iter().any(|x| x.0 == f.0) {
                    p.files.push(f);
                }
            }
            print!("{}", p.diff());
            if !dry_run {
                let bdir = st.home.join("integrations").join(&id.worktree_id).join(format!("undo-{}", now_ms()));
                p.apply(&bdir)?;
                // the ignore line `men integrate` added for the Markdown export goes too
                let cfg = snapshot::policy_for(&st, &id)?.1;
                let _ = integrate::git_exclude(&id.loc.root, &cfg.export_dir, false);
                println!("MEN entries removed; other hooks and rules were not touched.");
            }
        }
        Cmd::Status { all } => {
            let v = status(&cli.cwd, all)?;
            print(j, &v, || render_status(&v));
        }
        Cmd::Audit { mask: true, apply, skip, .. } => {
            let mut st = Store::open(20000)?;
            let v = crate::mask::run(&mut st, &skip, apply)?;
            print(j, &v, || {
                let mut o = format!("{} secrets of the vault compared with every record\n", v["known_secrets"]);
                for f in v["found"].as_array().into_iter().flatten() {
                    o.push_str(&format!("  {} · {} · {} time(s)\n", f["id"].as_str().unwrap_or(""), f["title"].as_str().unwrap_or(""), f["times"]));
                }
                o.push_str(&format!("places: {}\n{}\n", v["places"], if apply { "Replaced by their references. Older backups still hold them." } else { "Nothing changed. To replace them: men audit --mask --apply" }));
                o
            });
        }
        Cmd::Audit { all, .. } => {
            let (st, id) = open_id(&cli.cwd)?;
            let v = audit_secrets(&st, if all { None } else { Some(id.project_id.as_str()) })?;
            print(j, &v, || {
                let mut o = String::new();
                let files = v["files"].as_array().cloned().unwrap_or_default();
                if files.is_empty() && v["events"].as_i64() == Some(0) && v["memories"].as_i64() == Some(0) {
                    return "Nothing stored contains text that today's secret rules would redact.\n".into();
                }
                o.push_str(&format!("Stored under older rules; today's rules would redact it (values are not shown):\n\nFiles ({}):\n", files.len()));
                for f in &files {
                    o.push_str(&format!("  {} · {} · {} version(s) · rules: {}\n", f["project"].as_str().unwrap_or(""), f["path"].as_str().unwrap_or(""), f["versions"], f["rules"].as_str().unwrap_or("")));
                }
                o.push_str(&format!("\nEvents (prompts, commands, outputs): {}\nMemories: {}\n", v["events"], v["memories"]));
                o.push_str("\nRemoval (also deletes that file's version history): men forget path <path> --yes, then men snapshot.\nFor text in events/memories: men forget text \"<secret>\" --yes\n");
                o
            });
        }
        Cmd::Doctor => {
            let v = doctor(&cli.cwd)?;
            print(j, &v, || {
                let mut s = String::new();
                for c in v["checks"].as_array().unwrap() {
                    s.push_str(&format!("[{}] {} — {}\n", c["status"].as_str().unwrap_or(""), c["name"].as_str().unwrap_or(""), c["detail"].as_str().unwrap_or("")));
                }
                s
            });
        }
        Cmd::Search { query, kind, scope, as_of, limit, cursor, budget } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let _ = crate::journal::replay_spool(&mut st);
            let _ = indexer::drain_events(&mut st, 20_000);
            let q = query.join(" ");
            let as_of = match as_of {
                Some(w) => Some(parse_when(&w).ok_or_else(|| anyhow!("as_of: {w}"))?),
                None => None,
            };
            // an interactive search may load the model itself when no resident encoder answers (~1 s)
            crate::embed::set_mode(crate::embed::Mode::RemoteThenLocal);
            let v = recall::recall(&st, &id, &recall::RecallArgs { query: &q, kind: kind.as_deref(), scope: &scope, as_of, budget, cursor, limit, lexical_only: false })?;
            print(j, &v, || recall::render_text(&v));
        }
        Cmd::Show { id: rid, max_bytes } => {
            let (st, id) = open_id(&cli.cwd)?;
            let v = mcp::read(&st, &id, &rid, max_bytes, 0)?;
            print(j, &v, || {
                if let Some(c) = v["content"].as_str() {
                    let mut s = String::new();
                    if let Some(p) = v["path"].as_str() {
                        s.push_str(&format!("# {} · {} · {}\n", p, v["version"]["snap_id"].as_str().or(v["snapshot"].as_str()).unwrap_or(""), v["note"].as_str().unwrap_or("")));
                    }
                    s.push_str(c);
                    if !c.ends_with('\n') {
                        s.push('\n');
                    }
                    if let Some(d) = v["diff_to_now"].as_str() {
                        s.push_str("\n--- diff against today's code ---\n");
                        s.push_str(d);
                    }
                    s
                } else {
                    format!("{}\n", serde_json::to_string_pretty(&v).unwrap())
                }
            });
        }
        Cmd::History { path } => {
            let (st, id) = open_id(&cli.cwd)?;
            let rel = snapshot::rel_path(&id, &path).ok_or_else(|| anyhow!("path outside the project"))?;
            let h = snapshot::history(&st, &id.worktree_id, &rel)?;
            let v = json!(h);
            print(j, &v, || {
                let mut s = format!("History of {rel}:\n");
                for x in &h {
                    s.push_str(&format!(
                        "  {} {} S#{} {} {} {}\n",
                        &x.created_at[..19],
                        x.snap_id,
                        x.snap_seq,
                        x.status,
                        x.object.as_deref().map(|o| &o[..12]).unwrap_or("-"),
                        x.session_id.as_deref().map(|s| format!("session {s}")).unwrap_or_default()
                    ));
                }
                s
            });
        }
        Cmd::Diff { path, from, to, decision } => {
            let (st, id) = open_id(&cli.cwd)?;
            if let Some(k) = decision {
                let m = knowledge::get_memory(&st.conn, &k)?.ok_or_else(|| anyhow!("no decision {k}"))?;
                let paths: Vec<String> = m.revalidate["paths"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
                for p in paths {
                    let a = m.worktree_id.as_ref().and_then(|w| snapshot::file_at(&st, w, &p, m.valid_snap, None).ok().flatten());
                    let b = snapshot::file_at(&st, &id.worktree_id, &p, None, None)?;
                    let get = |v: &Option<snapshot::FileVersion>| v.as_ref().and_then(|x| x.object.clone()).and_then(|o| objects::get(&st.home, &id.project_id, &o).ok()).map(|d| String::from_utf8_lossy(&d).to_string()).unwrap_or_default();
                    print!("{}", unified(&get(&a), &get(&b), &format!("{p} (at decision {k})"), &format!("{p} (now)")));
                }
                return Ok(0);
            }
            let path = path.ok_or_else(|| anyhow!("give a path or --decision"))?;
            let rel = snapshot::rel_path(&id, &path).ok_or_else(|| anyhow!("path outside the project"))?;
            let at = |r: &str| -> Result<Option<snapshot::FileVersion>> {
                match r {
                    "now" => snapshot::file_at(&st, &id.worktree_id, &rel, None, None),
                    "last" => {
                        let cp: Option<i64> = st.conn.query_row("SELECT snap_seq FROM checkpoints WHERE worktree_id=? ORDER BY created_ms DESC LIMIT 1", [&id.worktree_id], |r| r.get(0)).optional()?.flatten();
                        snapshot::file_at(&st, &id.worktree_id, &rel, cp, None)
                    }
                    x if x.starts_with("S#") => {
                        snapshot::check_snap_owner(&st, x, &id.worktree_id)?;
                        snapshot::file_at(&st, &id.worktree_id, &rel, x[2..].parse().ok(), None)
                    }
                    x if x.starts_with("S-") || x.starts_with("C-") => {
                        snapshot::check_snap_owner(&st, x, &id.worktree_id)?;
                        snapshot::file_at(&st, &id.worktree_id, &rel, Some(snapshot::resolve_snap(&st, x)?), None)
                    }
                    x => snapshot::file_at(&st, &id.worktree_id, &rel, None, Some(parse_when(x).ok_or_else(|| anyhow!("time: {x}"))?)),
                }
            };
            let (a, b) = (at(&from)?, at(&to)?);
            let get = |v: &Option<snapshot::FileVersion>| v.as_ref().and_then(|x| x.object.clone()).map(|o| objects::get_verified(&st.home, &id.project_id, &o).map(|d| String::from_utf8_lossy(&d).to_string())).transpose();
            let (sa, sb) = (get(&a)?.unwrap_or_default(), get(&b)?.unwrap_or_default());
            let la = a.as_ref().map(|x| format!("{rel}@{} ({})", x.snap_id, &x.created_at[..16])).unwrap_or(format!("{rel}@{from} (none)"));
            let lb = b.as_ref().map(|x| format!("{rel}@{} ({})", x.snap_id, &x.created_at[..16])).unwrap_or(format!("{rel}@{to} (none)"));
            print!("{}", unified(&sa, &sb, &la, &lb));
        }
        Cmd::Checkpoint { task, done, tried, open, next } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let r = knowledge::checkpoint(&mut st, &id, knowledge::CheckpointArgs { task, done, tried, open, next_step: next, ..Default::default() })?;
            let v = serde_json::to_value(&r)?;
            print(j, &v, || format!("checkpoint {} (task {}, S#{:?}, {})\n", r.id, r.task_id, r.snap_seq, short(&r.git_head)));
        }
        Cmd::Snapshot { show, restore, into, pause_after } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            if let Some(s) = show {
                let v = mcp::read(&st, &id, &s, 50000, 0)?;
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else if let Some(r) = restore {
                let dest = into.ok_or_else(|| anyhow!("--into <new directory>"))?;
                snapshot::check_snap_owner(&st, &r, &id.worktree_id)?;
                let seq = snapshot::resolve_snap(&st, &r)?;
                let v = snapshot::restore(&st, &id.worktree_id, seq, &id.project_id, &dest)?;
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                let r = snapshot::scan(&mut st, &id, "cli", None, pause_after)?;
                let v = serde_json::to_value(&r)?;
                print(j, &v, || format!("snapshot {} (S#{}): walked {}, changed {}, deleted {}, {:?}{}{} {} ms\n", r.snap_id, r.snap_seq, r.walked, r.changed, r.deleted, r.by_status,
                    if r.resumed { " [resumed]" } else { "" }, if r.skipped_locked { " [another process is already scanning]" } else { "" }, r.millis));
            }
        }
        Cmd::Export => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let e = crate::export::export(&mut st, &id)?;
            crate::export::export_now(&mut st, &id)?;
            let v = json!({"dir": e.dir, "written": e.written, "unchanged": e.unchanged, "conflicts": e.conflicts, "notes_imported": e.notes_imported});
            print(j, &v, || format!("export {}: {} pages written, {} unchanged, {} notes imported{}\n", e.dir.display(), e.written, e.unchanged, e.notes_imported,
                if e.conflicts.is_empty() { String::new() } else { format!("\nconflicts (your version was kept): {}", e.conflicts.join(", ")) }));
        }
        Cmd::Backup { dest } => {
            let mut st = Store::open(5000)?;
            let v = backup::backup(&mut st, &dest)?;
            print(j, &v, || format!("backup {} → {} (through event #{}, {} new objects)\n", v["backup_id"], dest.display(), v["last_event_seq"], v["objects_copied"]));
        }
        Cmd::Restore { src, into, tombstones } => {
            let v = backup::restore(&src, &into, tombstones.as_deref())?;
            print(j, &v, || format!("restored into {} · verify ok={} · deletions re-applied: {}\nUse: MEN_HOME={} men status\n", into.display(), v["verify"]["ok"], v["tombstones_reapplied"], into.display()));
        }
        Cmd::Verify => {
            let st = Store::open(5000)?;
            let v = backup::verify(&st)?;
            print(j, &v, || format!("{}\n", serde_json::to_string_pretty(&v).unwrap()));
            if !v["ok"].as_bool().unwrap_or(false) {
                return Ok(2);
            }
        }
        Cmd::Compact => {
            let mut st = Store::open(20_000)?;
            let v = crate::compact::run(&mut st)?;
            print(j, &v, || format!("{:.0} MB → {:.0} MB · {} repeated rows removed · integrity: {}\n", v["bytes_before"].as_f64().unwrap_or(0.0) / 1e6, v["bytes_after"].as_f64().unwrap_or(0.0) / 1e6, v["repeated_rows_removed"], v["check"].as_str().unwrap_or("")));
        }
        Cmd::Reindex { path } => {
            if let Some(p) = path {
                let (mut st, id) = open_id(&cli.cwd)?;
                let rel = snapshot::rel_path(&id, &p).unwrap_or(p);
                let d = indexer::rebuild_partial(&mut st, &id.project_id, &rel)?;
                println!("partial reindex {rel}: {} objects, {} symbols", d.objects, d.symbols);
                return Ok(0);
            }
            let mut st = Store::open(5000)?;
            let d = indexer::rebuild(&mut st)?;
            let v = serde_json::to_value(&d)?;
            print(j, &v, || format!("reindex: {} objects, {} symbols, {} events\n", d.objects, d.symbols, d.events));
        }
        Cmd::Forget { kind, target, yes, exclude: _ } if kind == "project" => return forget_project_cmd(&target, yes, j),
        Cmd::Forget { kind, target, yes, exclude } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let target = if kind == "path" { snapshot::rel_path(&id, &target).unwrap_or(target) } else { target };
            let p = backup::forget_plan(&st, &id.project_id, &kind, &target)?;
            println!("Consequences of forgetting {}:", p.target);
            println!("  events: {}  memories: {}  file states: {}  objects to delete: {}  FTS rows: {}", p.events.len(), p.memories.len(), p.file_states, p.objects_to_delete.len(), p.fts_rows);
            println!("  spool files (will be scrubbed): {}  export pages: {:?}", p.spool_files, p.export_pages);
            if !p.backups.is_empty() {
                println!("  EXISTING BACKUPS still contain the data: {:?}", p.backups);
                println!("  (on restore MEN re-applies the deletion from the ledger: men restore … --tombstones {}/tombstones-ledger.json)", st.home.display());
            }
            if !yes {
                println!("Preview only. Repeat with --yes to execute.");
                return Ok(0);
            }
            if agent_shell() {
                return refuse_agent(j, "permanent deletion from memory (men forget … --yes)");
            }
            backup::apply_forget_target(&mut st, &kind, &target, Some(&id.project_id), "user_forget")?;
            if exclude && kind == "path" {
                config_set(&st, &id, "exclude", &target)?;
            }
            let _ = crate::export::export(&mut st, &id);
            println!("forgotten; a tombstone prevents resurrection on replay/import/restore.");
        }
        Cmd::Resume { task, budget } => {
            let (mut st, mut id) = open_id(&cli.cwd)?;
            let h = handoff::resume(&mut st, &mut id, ResumeOpts { task: task.as_deref(), session: None, prompt: None, budget_tokens: budget, record_delivery: false, bind: false })?;
            let mut h = h;
            let mut text = h.text.clone();
            crate::desk::add(&st, &id, &h, None, &mut text, crate::desk::HOOK_LIMIT);
            h.text = text;
            let v = serde_json::to_value(&h)?;
            print(j, &v, || h.text.clone());
        }
        Cmd::Changes { from, to } => {
            let (st, id) = open_id(&cli.cwd)?;
            let v = handoff::changes(&st, &id, &from, &to)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Remember { kind, text, body, rationale, alternatives, key, expected_version, scope, path } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let caller = shell_caller();
            let r = knowledge::remember(
                &mut st,
                &id,
                knowledge::RememberArgs { kind, title: text, body: body.unwrap_or_default(), rationale, alternatives, scope, key, expected_version, revalidate_paths: path, caller: caller.into(), ..Default::default() },
            )?;
            let v = serde_json::to_value(&r)?;
            print(j, &v, || format!("{} {} v{} ({}){}\n", r.id, r.status, r.version, r.provenance, r.note.as_ref().map(|n| format!(" — {n}")).unwrap_or_default()));
            if caller != "user" {
                // stderr: keeps --json stdout parseable
                eprintln!("men: note — run from an agent's shell (CLAUDECODE): recorded as a model claim, not the user's.");
            }
        }
        Cmd::Rule { action, args } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            match action.as_str() {
                "list" => {
                    for r in knowledge::active_rules(&st.conn, &id.project_id)? {
                        println!("{} [{}] {}", r.key, r.status, r.title);
                    }
                }
                "add" => {
                    let caller = shell_caller();
                    let r = knowledge::remember(&mut st, &id, knowledge::RememberArgs { kind: "instruction".into(), title: args.join(" "), caller: caller.into(), ..Default::default() })?;
                    if caller == "user" {
                        println!("{} active (confirmed by a user command)", r.key);
                    } else if r.status == "proposed" {
                        println!("{} PROPOSED (not active): the command was run from an agent's shell. {}", r.key, agent_rule_hint(&r.key));
                    } else {
                        // identical text already recorded: nothing changed
                        println!("{} [{}] already exists; nothing changed.", r.key, r.status);
                    }
                }
                "confirm" => {
                    if agent_shell() {
                        return refuse_agent(j, "rule confirmation (men rule confirm)");
                    }
                    let k = args.first().ok_or_else(|| anyhow!("men rule confirm <KEY>"))?;
                    let m = knowledge::confirm_rule(&mut st, k, "cli")?;
                    println!("{} is now active: {}", m.key, m.title);
                }
                "edit" => {
                    let k = args.first().ok_or_else(|| anyhow!("men rule edit <KEY> <text>"))?.clone();
                    let cur = knowledge::get_memory(&st.conn, &k)?.ok_or_else(|| anyhow!("no {k}"))?;
                    let caller = shell_caller();
                    let r = knowledge::remember(&mut st, &id, knowledge::RememberArgs { kind: "instruction".into(), title: args[1..].join(" "), key: Some(cur.key), expected_version: Some(cur.version), caller: caller.into(), ..Default::default() })?;
                    if caller == "user" {
                        println!("{} v{} {} (replaces v{})", r.key, r.version, r.status, cur.version);
                    } else {
                        // the model can only propose: v{cur} stays in force until the user confirms
                        println!("{} v{} PROPOSED (v{} stays in force): the command was run from an agent's shell. {}", r.key, r.version, cur.version, agent_rule_hint(&r.key));
                    }
                }
                "retract" => {
                    if agent_shell() {
                        return refuse_agent(j, "rule retraction (men rule retract)");
                    }
                    let k = args.first().ok_or_else(|| anyhow!("men rule retract <KEY>"))?;
                    st.conn.execute("UPDATE memories SET status='retracted', superseded_ms=? WHERE key=? AND status IN ('active','proposed')", params![now_ms(), k])?;
                    println!("{k} retracted");
                }
                _ => bail!("actions: list|add|confirm|edit|retract"),
            }
        }
        Cmd::Task { action, args } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            match action.as_str() {
                "list" => {
                    for t in knowledge::tasks_in_worktree(&st.conn, &id.worktree_id, false)? {
                        println!("{} [{}] {} · {}", t.id, t.status, t.title, iso(t.updated_ms));
                    }
                }
                "new" => {
                    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    let t = knowledge::create_task(&tx, &id, &args.join(" "), None)?;
                    tx.commit()?;
                    println!("{t}");
                }
                "done" | "reopen" | "abandon" => {
                    let t = args.first().ok_or_else(|| anyhow!("task ID"))?;
                    let s = match action.as_str() {
                        "done" => "done",
                        "reopen" => "open",
                        _ => "abandoned",
                    };
                    st.conn.execute("UPDATE tasks SET status=?, updated_ms=? WHERE id=? AND project_id=?", params![s, now_ms(), t, id.project_id])?;
                    println!("{t} → {s}");
                }
                _ => bail!("actions: list|new|done|reopen|abandon"),
            }
        }
        Cmd::Config { action, args } => {
            let (st, id) = open_id(&cli.cwd)?;
            match action.as_str() {
                "get" => {
                    let cfg = snapshot::policy_for(&st, &id)?.1;
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                }
                "set" => {
                    if args.len() < 2 {
                        bail!("men config set <key> <value>");
                    }
                    if args[0] == "strict" && agent_shell() {
                        return refuse_agent(j, "changing strict mode (men config set strict)");
                    }
                    config_set(&st, &id, &args[0], &args[1..].join(" "))?;
                    println!("ok");
                }
                _ => bail!("actions: get|set"),
            }
        }
        Cmd::ImportStore { path } => {
            let mut st = Store::open(30_000)?;
            let v = crate::merge::import_store(&mut st, &path, agent_shell())?;
            // index what came in, now
            let _ = crate::worker::drain(&cwd(&cli.cwd), crate::worker::DrainOpts { scan: false, session: None, tool_use_id: None, budget_ms: 600_000, export: false });
            print(j, &v, || {
                format!(
                    "Taken over from {}:\n  projects matched {}, added {}\n  {}\n  sessions {}, objects {}, vault entries {} new\n{}",
                    v["from"].as_str().unwrap_or(""),
                    v["projects_matched"],
                    v["projects_added"].as_array().map(|a| a.len()).unwrap_or(0),
                    v["rows"].as_object().map(|o| o.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    v["sessions"], v["objects"], v["vault_added"],
                    if v["rules_made_proposals"].as_i64().unwrap_or(0) > 0 { format!("  {} confirmed rules came in as proposals (confirm them yourself: men rule)\n", v["rules_made_proposals"]) } else { String::new() }
                )
            });
        }
        Cmd::ImportTranscript { path, answers: true } => {
            let mut st = Store::open(20000)?;
            println!("{}", serde_json::to_string_pretty(&crate::transcript::answers(&mut st, &path)?)?);
        }
        Cmd::ImportTranscript { path, .. } => {
            let (mut st, id) = open_id(&cli.cwd)?;
            let v = crate::transcript::import(&mut st, &id, &path)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Gc { grace_secs } => {
            let st = Store::open(5000)?;
            let (r, y) = objects::gc(&st.home, &st.conn, grace_secs)?;
            println!("gc: removed {r}, kept {y} younger than the grace period");
        }
        Cmd::Worker => crate::worker::run(cli.cwd.as_deref())?,
        Cmd::Consolidate { session, final_run, force, pending, recent, cwd_hint: _ } => {
            if force && agent_shell() {
                return refuse_agent(j, "forced consolidation over the limit (men consolidate --force)");
            }
            let mut st = Store::open(5000)?;
            crate::embed::set_mode(crate::embed::Mode::Remote);
            let mut sessions: Vec<String> = vec![];
            if let Some(s) = session {
                sessions.push(s);
            }
            if pending {
                sessions.extend(crate::consolidate::pending_sessions(&st, 10 * 60_000, 50)?);
            }
            if let Some(n) = recent {
                let mut q = st.conn.prepare(
                    "SELECT session_id FROM events WHERE session_id IS NOT NULL AND kind='user_prompt' GROUP BY session_id ORDER BY MAX(observed_ms) DESC LIMIT ?",
                )?;
                sessions.extend(q.query_map([n as i64], |r| r.get::<_, String>(0))?.flatten());
            }
            let mut out = vec![];
            for s in sessions {
                let r = crate::consolidate::run_session(&mut st, &s, final_run || pending || recent.is_some(), force);
                let v = match r {
                    Ok(v) => json!({"session": s, "result": v}),
                    Err(e) => json!({"session": s, "error": format!("{e:#}")}),
                };
                if !j {
                    println!("{}", v);
                }
                out.push(v);
            }
            if j {
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
        }
        Cmd::Review { action, key } => {
            let mut st = Store::open(5000)?;
            crate::embed::set_mode(crate::embed::Mode::Remote);
            let v = match action.as_deref().unwrap_or("status") {
                "status" => crate::review::recent(&st),
                "run" => crate::review::run(&mut st)?,
                "restore" => crate::review::restore(&mut st, key.as_deref().unwrap_or(""))?,
                _ => bail!("men review status|run|restore <key>"),
            };
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Maintain => {
            let mut st = Store::open(5000)?;
            let v = crate::maintain::tick(&mut st)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Vectors { action, args } => {
            let mut st = Store::open(5000)?;
            match action.as_str() {
                "status" => println!("{}", serde_json::to_string_pretty(&crate::embed::status(&st))?),
                "build" => {
                    let n = crate::embed::index_pending(&mut st, crate::embed::Mode::RemoteThenLocal, usize::MAX, i64::MAX)?;
                    println!("vectors added: {n}");
                }
                "install" => {
                    let name = args.first().map(|s| s.as_str()).unwrap_or(crate::embed::MODEL_NAME);
                    let d = crate::embed::install_named(&st.home, name)?;
                    println!("model installed: {}\nto use it: men vectors use {name}", d.display());
                }
                "use" => {
                    let Some(name) = args.first() else { bail!("men vectors use <{}>", crate::embed::KNOWN_MODELS.iter().map(|m| m.0).collect::<Vec<_>>().join("|")) };
                    if agent_shell() {
                        return refuse_agent(j, "switching the embedding model (men vectors use)");
                    }
                    let d = crate::embed::use_model(&st.home, name)?;
                    println!("active model: {} — existing vectors are re-embedded in the background (or now: men vectors build)", d.display());
                }
                _ => bail!("men vectors status|build|install [model]|use <model>"),
            }
        }
        Cmd::Entity { name, typ } => {
            let st = Store::open(5000)?;
            let n = name.join(" ");
            let v = if n.trim().is_empty() {
                json!({"entities": crate::entities::list(&st, typ.as_deref(), None, 200)?})
            } else {
                crate::entities::card(&st, &n)?.unwrap_or_else(|| json!({"found": false, "candidates": crate::entities::list(&st, None, Some(&n), 10).unwrap_or_default()}))
            };
            print(j, &v, || {
                if let Some(a) = v["entities"].as_array() {
                    a.iter().map(|e| format!("{:<10} {:<34} {:>4}×  {}\n", e["type"].as_str().unwrap_or(""), e["name"].as_str().unwrap_or(""), e["mentions"], crate::util::one_line(e["summary"].as_str().unwrap_or(""), 70))).collect()
                } else if v["found"] == false {
                    format!("unknown; similar: {}\n", v["candidates"].as_array().map(|a| a.iter().filter_map(|e| e["name"].as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default())
                } else {
                    let mut s = crate::entities::card_line(&v);
                    s.push('\n');
                    for m in v["memories"].as_array().cloned().unwrap_or_default() {
                        s.push_str(&format!("   {} {}: {}\n", m["key"].as_str().unwrap_or(""), m["kind"].as_str().unwrap_or(""), m["title"].as_str().unwrap_or("")));
                    }
                    s
                }
            });
        }
        Cmd::Profile => {
            let (st, id) = open_id(&cli.cwd)?;
            let v = json!({"personal": crate::context::profile(&st, 200)?, "project_brief": crate::context::brief(&st, &id.project_id, 60)?});
            print(j, &v, || crate::context::session_text(&st, &id.project_id, 3000).unwrap_or_default());
        }
        Cmd::Timeline { when, all } => {
            let (st, id) = open_id(&cli.cwd)?;
            let w = when.join(" ");
            let (a, b) = crate::context::range_of(&w, now_ms()).ok_or_else(|| anyhow!("cannot parse time: {w}"))?;
            let v = crate::context::timeline(&st, if all { None } else { Some(&id.project_id) }, a, b, None, 2000)?;
            print(j, &v, || {
                let mut s = String::new();
                for d in v["days"].as_array().cloned().unwrap_or_default() {
                    s.push_str(&format!("{}\n", d["day"].as_str().unwrap_or("")));
                    for it in d["items"].as_array().cloned().unwrap_or_default() {
                        s.push_str(&format!("  {} {:<11} {}\n", &it["at"].as_str().unwrap_or("")[11..], it["kind"].as_str().unwrap_or(""), crate::util::one_line(it["text"].as_str().unwrap_or(""), 140)));
                    }
                }
                s
            });
        }
        Cmd::Vault { action, args } => return vault_cmd(&cli.cwd, j, &action, &args),
        Cmd::Settings { action, args } => {
            let st = Store::open(5000)?;
            const KEYS: &[&str] = &["llm_consolidation", "llm_daily_limit", "judge_model", "judge_daily_limit", "auto_backup_hours", "auto_backup_dest", "auto_backup_dest2", "auto_review", "llm_model", "llm_effort", "review_model", "review_effort"];
            match action.as_str() {
                "get" => {
                    let mut o = serde_json::Map::new();
                    for k in KEYS {
                        o.insert(k.to_string(), json!(st.meta_get(k)?));
                    }
                    o.insert("llm_calls_today".into(), json!(crate::consolidate::calls_today(&st)));
                    o.insert("semantic".into(), crate::embed::status(&st));
                    println!("{}", serde_json::to_string_pretty(&Value::Object(o))?);
                }
                "set" => {
                    if args.len() != 2 || !KEYS.contains(&args[0].as_str()) {
                        bail!("men settings set <{}> <value>", KEYS.join("|"));
                    }
                    if agent_shell() {
                        return refuse_agent(j, "changing global settings (men settings set)");
                    }
                    let v = args[1].as_str();
                    let valid = match args[0].as_str() {
                        "llm_model" | "review_model" | "judge_model" => crate::consolidate::MODELS.contains(&v) || v.starts_with("claude-"),
                        "llm_effort" | "review_effort" => crate::consolidate::EFFORTS.contains(&v),
                        "llm_consolidation" | "auto_review" => ["on", "off"].contains(&v),
                        "llm_daily_limit" => v.parse::<i64>().map(|n| (1..=500).contains(&n)).unwrap_or(false),
                        "judge_daily_limit" => v.parse::<i64>().map(|n| (0..=5000).contains(&n)).unwrap_or(false),
                        _ => true,
                    };
                    if !valid {
                        bail!("invalid value for {}: {v}", args[0]);
                    }
                    st.meta_set(&args[0], v)?;
                    println!("ok");
                }
                _ => bail!("men settings get|set"),
            }
        }
        Cmd::Drain { scan, session, tool_use_id, budget_ms, export } => {
            let v = crate::worker::drain(&cwd(&cli.cwd), crate::worker::DrainOpts { scan, session, tool_use_id, budget_ms, export })?;
            if j {
                println!("{}", serde_json::to_string_pretty(&v)?);
            }
        }
        Cmd::Remote(c) => return crate::remote::run_remote(c, cli.json, agent_shell()),
        Cmd::Server { bind, secure_cookies, cmd } => match cmd {
            Some(crate::remote::ServerCmd::Token(t)) => return crate::remote::run_token(t, cli.json, agent_shell()),
            None => crate::remote::serve_hub(&bind, secure_cookies)?,
        },
        Cmd::Ui { port, open, autostart } => {
            if let Some(a) = autostart {
                let st = Store::open(5000)?;
                match a.as_str() {
                    "on" => {
                        st.meta_set("ui_autostart_port", &port.to_string())?;
                        println!("The interface will start itself on http://127.0.0.1:{port} when a Claude session starts (if it is not already running).");
                    }
                    "off" => {
                        st.meta_set("ui_autostart_port", "")?;
                        println!("Interface autostart disabled.");
                    }
                    _ => bail!("--autostart on|off"),
                }
                return Ok(0);
            }
            crate::ui::serve(port, open)?
        }
        Cmd::Bench { action, args } => crate::bench::run(&action, &args)?,
        Cmd::Questions { calls, all_files } => {
            let mut st = Store::open(5000)?;
            println!("{}", serde_json::to_string_pretty(&crate::asked::run(&mut st, calls, all_files)?)?);
        }
        Cmd::Eval { action, args } => crate::bench::eval(&action, &args, &cli.cwd)?,
    }
    Ok(0)
}

fn agent_rule_hint(key: &str) -> String {
    format!("The user confirms it personally: `men rule confirm {key}` {USER_ONLY_HINT}, or `men confirm {key}` in their prompt.")
}

pub fn config_set(st: &Store, id: &Ident, key: &str, val: &str) -> Result<()> {
    let cur: String = st.conn.query_row("SELECT config FROM projects WHERE id=?", [&id.project_id], |r| r.get(0))?;
    let mut v: Value = serde_json::from_str(&cur).unwrap_or(json!({}));
    let parsed: Value = serde_json::from_str(val).unwrap_or(Value::String(val.to_string()));
    match key {
        "exclude" | "include" | "metadata_only" | "share_with" => {
            let arr = v.as_object_mut().unwrap().entry(key).or_insert(json!([]));
            if let Some(a) = parsed.as_array() {
                *arr = json!(a);
            } else if !arr.as_array().unwrap().contains(&parsed) {
                arr.as_array_mut().unwrap().push(parsed);
            }
        }
        _ => {
            v[key] = parsed;
        }
    }
    let test: crate::policy::ProjectConfig = serde_json::from_value(v.clone()).context("invalid configuration")?;
    let _ = test;
    st.conn.execute("UPDATE projects SET config=? WHERE id=?", params![v.to_string(), id.project_id])?;
    Ok(())
}

pub fn status(c: &Option<PathBuf>, all: bool) -> Result<Value> {
    let home = store::home();
    if !Store::exists(&home) {
        return Ok(json!({"initialized": false, "home": home}));
    }
    let st = Store::open(5000)?;
    let d = cwd(c);
    let id = ident::resolve(&st, &d)?;
    let last: Option<(i64, String, String)> = st.conn.query_row("SELECT seq, id, accepted_at FROM events ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let searchable = indexer::cursor(&st, "fts_events")?;
    let backlog = indexer::backlog(&st)?;
    let spool = crate::journal::spool_backlog(&home);
    let degraded = fs::read_to_string(home.join("DEGRADED")).ok();
    let last_backup: Option<(String, String, i64)> = st.conn.query_row("SELECT dest, created_at, last_seq FROM backups WHERE ok=1 ORDER BY created_ms DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let mut v = json!({"initialized": true, "home": home, "schema": store::SCHEMA_VERSION,
        "last_durable_event": last.as_ref().map(|l| json!({"seq": l.0, "id": l.1, "at": l.2})),
        "last_searchable_event_seq": searchable,
        "lag_events": last.as_ref().map(|l| l.0 - searchable).unwrap_or(0),
        "code_index_backlog_objects": backlog, "spool_backlog_files": spool, "degraded": degraded,
        "last_backup": last_backup.as_ref().map(|b| json!({"dest": b.0, "at": b.1, "covers_through_seq": b.2, "events_not_covered": last.as_ref().map(|l| l.0 - b.2).unwrap_or(0)})),
        "dedup_note": "UserPromptSubmit without prompt_id: deduplicated by hash of the raw stdin (approximate)"});
    if let Some(mut id) = id {
        ident::refresh_head(&mut id);
        let mut s = st.conn.prepare("SELECT status, COUNT(*) FROM current_files WHERE worktree_id=? GROUP BY status")?;
        let by: serde_json::Map<String, Value> = s.query_map([&id.worktree_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.flatten().map(|(k, n)| (k, json!(n))).collect();
        let last_snap: Option<(String, String, String, i64)> = st.conn.query_row("SELECT id, created_at, stats, complete FROM snapshots WHERE worktree_id=? AND kind IN ('initial','incremental') ORDER BY seq DESC LIMIT 1", [&id.worktree_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
        let pname: String = st.conn.query_row("SELECT name FROM projects WHERE id=?", [&id.project_id], |r| r.get(0))?;
        let active_tasks = knowledge::tasks_in_worktree(&st.conn, &id.worktree_id, true)?.len();
        v["active"] = json!({"project": id.project_id, "project_name": pname, "checkout": id.checkout_id, "worktree": id.worktree_id, "root": id.loc.root,
            "branch": id.loc.branch, "head": id.loc.head, "files_by_status": by, "open_tasks": active_tasks,
            "last_scan": last_snap.map(|s| json!({"id": s.0, "at": s.1, "complete": s.3 == 1, "excluded_dirs": serde_json::from_str::<Value>(&s.2).ok().and_then(|x| x.get("excluded_dirs").cloned())})),
            "hooks": integrate::status(&id.loc.root)});
    } else {
        v["active"] = json!(null);
        v["note"] = json!(format!("{} is not initialized for MEN", d.display()));
    }
    if all {
        let mut s = st.conn.prepare("SELECT p.id, p.name, w.root FROM projects p JOIN worktrees w ON w.project_id=p.id ORDER BY p.name")?;
        let rows: Vec<Value> = s.query_map([], |r| Ok(json!({"project": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "worktree": r.get::<_, String>(2)?})))?.collect::<Result<Vec<_>, _>>()?;
        v["projects"] = json!(rows);
    }
    let m = |k: &str| st.meta_get(k).ok().flatten();
    v["judge"] = json!({"on": crate::judge::enabled(&st), "model": crate::judge::model(&st), "calls_today": crate::judge::calls_today(&st), "daily_limit": crate::judge::daily_limit(&st), "last_answer": m("judge_ok"), "last_error": m("judge_error")});
    Ok(v)
}

fn render_status(v: &Value) -> String {
    if v["initialized"] == false {
        return format!("MEN is not initialized (store {}). Run: men init\n", v["home"].as_str().unwrap_or(""));
    }
    let mut s = format!("MEN store: {} (schema v{})\n", v["home"].as_str().unwrap_or(""), v["schema"]);
    if let Some(a) = v["active"].as_object() {
        s.push_str(&format!(
            "project: {} ({}) · worktree {} · {} @ {}\nroot: {}\nfiles: {}\nopen tasks: {}\n",
            a["project_name"].as_str().unwrap_or(""),
            a["project"].as_str().unwrap_or(""),
            a["worktree"].as_str().unwrap_or(""),
            a["branch"].as_str().unwrap_or("detached"),
            a["head"].as_str().map(|h| &h[..8.min(h.len())]).unwrap_or("∅"),
            a["root"].as_str().unwrap_or(""),
            a["files_by_status"].as_object().map(|o| o.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", ")).filter(|x| !x.is_empty()).unwrap_or_else(|| "not scanned yet".into()),
            a["open_tasks"]
        ));
        let hk = &a["hooks"];
        let n = hk["hooks_local"].as_array().map(|x| x.len()).unwrap_or(0) + hk["hooks_shared"].as_array().map(|x| x.len()).unwrap_or(0);
        if hk["global"] == true {
            s.push_str(&format!(
                "integration: global (all Claude sessions) · hooks ✓ · MCP {} · CLAUDE.md block {}\n",
                if hk["global_mcp"]["command"].is_string() { "✓" } else { "✗" },
                if hk["global_claude_md_block"] == true { "✓" } else { "✗" }
            ));
        } else { s.push_str(&format!(
            "integration: {} hooks {} · MCP {} · CLAUDE.md block {}\n",
            n,
            if n >= integrate::HOOKS.len() { "✓" } else { "✗ (men integrate claude)" },
            if hk["mcp"]["command"].is_string() { "✓" } else { "✗" },
            if hk["claude_md_block"] == true { "✓" } else { "✗" }
        )); }
    } else if let Some(n) = v["note"].as_str() {
        s.push_str(&format!("{n}\n"));
    }
    s.push_str(&format!(
        "last durable event: {} · searchable through #{} · backlog: {} events, {} objects to index, {} spool files\n",
        match (v["last_durable_event"]["seq"].as_i64(), v["last_durable_event"]["at"].as_str()) {
            (Some(q), Some(at)) => format!("#{q} ({})", crate::util::parse_iso(at).map(crate::util::local_minute).unwrap_or_default()),
            _ => "none yet".to_string(),
        },
        v["last_searchable_event_seq"],
        v["lag_events"],
        v["code_index_backlog_objects"],
        v["spool_backlog_files"]
    ));
    s.push_str(&format!(
        "last backup: {}\n",
        match v["last_backup"].as_object() {
            None => "NEVER (men backup <destination on another disk>)".to_string(),
            Some(b) => format!(
                "{}{} → {} (covers through #{}; {} later events are not backed up)",
                if b["at"].as_str().and_then(crate::util::parse_iso).map(|t| crate::util::now_ms() - t > 48 * 3_600_000).unwrap_or(false) { "LATE (> 48 h) — " } else { "" },
                b["at"].as_str().and_then(crate::util::parse_iso).map(crate::util::local_minute).unwrap_or_default(),
                b["dest"].as_str().unwrap_or(""),
                b["covers_through_seq"],
                b["events_not_covered"]
            ),
        }
    ));
    let g = &v["judge"];
    if g.is_object() {
        let when = |k: &str| g[k].as_str().and_then(|t| t.split(' ').next()).and_then(crate::util::parse_iso);
        let why = if g["calls_today"].as_i64() >= g["daily_limit"].as_i64() { " (the daily limit is reached: men settings set judge_daily_limit N)" } else if g["on"] == true { "" } else { " (men feature judge on)" };
        s.push_str(&format!("decisions chosen by a model: {}{why} · {} of {} calls today\n", if g["on"] == true { "on" } else { "OFF, words only" }, g["calls_today"], g["daily_limit"]));
        if when("last_error") > when("last_answer") {
            s.push_str(&format!("WARNING the last question to it failed, search answered instead: {}\n", g["last_error"].as_str().unwrap_or("")));
        }
    }
    if let Some(d) = v["degraded"].as_str() {
        s.push_str(&format!("WARNING degraded: {d}\n"));
    }
    s
}

pub fn doctor(c: &Option<PathBuf>) -> Result<Value> {
    let mut checks = vec![];
    let mut add = |name: &str, ok: bool, detail: String| checks.push(json!({"name": name, "status": if ok { "ok" } else { "FAIL" }, "detail": detail}));
    let home = store::home();
    add("store", Store::exists(&home), home.display().to_string());
    // every session records wherever the default points: a temporary folder loses it all
    let tmp = store::is_temp_dir(&home);
    add(
        "store location",
        !tmp,
        if tmp { format!("{} is a temporary folder (cleared by the system) — point the default back: men init --home <your store> --make-default, then men import-store {}", home.display(), home.display()) } else { "permanent folder".into() },
    );
    let st = Store::open(5000);
    add("database", st.is_ok(), st.as_ref().err().map(|e| e.to_string()).unwrap_or("open".into()));
    if let Ok(st) = &st {
        let jm: String = st.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap_or_default();
        add("WAL", jm == "wal", jm);
        let ic: String = st.conn.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap_or_default();
        add("integrity (quick_check)", ic == "ok", ic);
        let fts = st.conn.query_row("SELECT count(*) FROM fts_mem", [], |r| r.get::<_, i64>(0)).is_ok();
        add("FTS5", fts, "fts5 + trigram tokenizer".into());
        let stuck: Vec<(String, i64)> = st.conn.prepare("SELECT worktree_id, owner_pid FROM scan_state WHERE status='running'").and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect())).unwrap_or_default();
        add("scan", stuck.is_empty(), if stuck.is_empty() { "nothing unfinished".into() } else { format!("unfinished (will resume): {stuck:?}") });
        let sp = crate::journal::spool_backlog(&home);
        add("spool", sp == 0, format!("{sp} file(s) awaiting replay"));
        // how long one durable write takes where the store is: it is part of every hook
        let probe = home.join("tmp").join(format!("probe-{}", std::process::id()));
        let _ = fs::create_dir_all(home.join("tmp"));
        let t = std::time::Instant::now();
        let wrote = fs::write(&probe, [0u8; 4096]).and_then(|_| fs::File::open(&probe)).and_then(|f| f.sync_all()).is_ok();
        let ms = t.elapsed().as_millis();
        let _ = fs::remove_file(&probe);
        add("disk", wrote, format!("a durable write takes {ms} ms{}", if ms > 150 { " — slow: hooks may use the spool on the internal disk (docs/OPERATIONS.md)" } else { "" }));
        add("hook server", true, if std::os::unix::net::UnixStream::connect(crate::daemon::sock_path(&home)).is_ok() { "hooks are answered by the running men ui".into() } else { "not running; hooks work by themselves, a little slower".into() });
        let asked: (i64, i64) = st.conn.query_row("SELECT COUNT(*) FILTER (WHERE kind='memory'), COUNT(*) FILTER (WHERE kind='file') FROM asked", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
        add("written questions", true, format!("for {} memories and {} files", asked.0, asked.1));
        let vs = crate::vault::stats();
        let ve = vs["entries"].as_i64().unwrap_or(0);
        add("vault", ve == 0 || crate::vault::key(false).is_some(), if ve == 0 { format!("empty (key: {})", vs["keystore"].as_str().unwrap_or("")) } else { format!("{ve} entries · key {} · Claude reads: {}", if crate::vault::key(false).is_some() { "available" } else { "NOT available (Keychain locked? men vault key import)" }, vs["reveal"].as_str().unwrap_or("")) });
        add("degraded", !home.join("DEGRADED").exists(), fs::read_to_string(home.join("DEGRADED")).unwrap_or("none".into()));
        if let Ok(Some(id)) = ident::resolve(st, &cwd(c)) {
            let hs = integrate::status(&id.loc.root);
            if hs["global"] == true {
                let gn = hs["global_hooks"].as_array().map(|a| a.len()).unwrap_or(0);
                add("hooks", true, format!("global: {gn}/{} (~/.claude/settings.json)", integrate::HOOKS.len()));
                let cmd = hs["global_mcp"]["command"].as_str().unwrap_or("").to_string();
                add("MCP configuration", !cmd.is_empty() && Path::new(&cmd).exists(), if cmd.is_empty() { "no user-scope 'men' server (men integrate claude --global)".into() } else { format!("user scope: {cmd}") });
                add("CLAUDE.md block", hs["global_claude_md_block"] == true, "~/.claude/CLAUDE.md".into());
            } else {
            let n = hs["hooks_local"].as_array().map(|a| a.len()).unwrap_or(0) + hs["hooks_shared"].as_array().map(|a| a.len()).unwrap_or(0);
            add("hooks", n >= integrate::HOOKS.len(), format!("{n}/{} MEN hook events", integrate::HOOKS.len()));
            let cmd = hs["mcp"]["command"].as_str().unwrap_or("").to_string();
            add("MCP configuration", !cmd.is_empty() && Path::new(&cmd).exists(), if cmd.is_empty() { "no men entry in .mcp.json".into() } else { cmd.clone() });
            let md = fs::read_to_string(id.loc.root.join("CLAUDE.md")).unwrap_or_default();
            let begin = if md.contains(integrate::MD_BEGIN) { integrate::MD_BEGIN } else { integrate::MD_BEGIN_LEGACY };
            let lines = md.split(begin).nth(1).and_then(|x| x.split(integrate::MD_END).next()).map(|x| x.trim().lines().count()).unwrap_or(0);
            add("CLAUDE.md block", lines > 0 && lines <= 10, format!("{lines} lines"));
            }
        }
    }
    let git = std::process::Command::new("git").arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    add("git", git.is_ok(), git.unwrap_or_else(|e| e.to_string()));
    let cl = std::process::Command::new("claude").arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    add("claude", cl.is_ok(), cl.unwrap_or_else(|_| "not found in PATH (live integration unverified)".into()));
    let which = std::process::Command::new("sh").args(["-c", "command -v men"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    add("men in PATH", !which.is_empty(), if which.is_empty() { "not in PATH (hooks use an absolute path)".into() } else { which });
    let ok = checks.iter().all(|c| c["status"] == "ok");
    Ok(json!({"ok": ok, "checks": checks, "at": now_iso()}))
}

/// Read-only audit: stored content that the CURRENT redaction rules would still change. Reports
/// where (project, path, rule names, counts) — never the matched values.
pub fn audit_secrets(st: &Store, project: Option<&str>) -> Result<Value> {
    use std::collections::BTreeMap;
    let pfilter = project.unwrap_or("%");
    let mut files: BTreeMap<(String, String), (usize, std::collections::BTreeSet<String>)> = BTreeMap::new();
    {
        let mut s = st.conn.prepare(
            "SELECT DISTINCT w.project_id, p.name, f.path, f.object FROM file_states f JOIN worktrees w ON w.id=f.worktree_id JOIN projects p ON p.id=w.project_id
             WHERE f.object IS NOT NULL AND w.project_id LIKE ?",
        )?;
        let rows: Vec<(String, String, String, String)> = s.query_map([pfilter], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
        for (pid, pname, path, obj) in rows {
            let Ok(data) = crate::objects::get(&st.home, &pid, &obj) else { continue };
            let Ok(text) = String::from_utf8(data) else { continue };
            let reds = crate::policy::scan(&text);
            if !reds.is_empty() {
                let e = files.entry((pname, path)).or_default();
                e.0 += 1;
                e.1.extend(reds.into_iter().map(|r| r.rule));
            }
        }
    }
    let count = |sql: &str| -> Result<i64> {
        let mut s = st.conn.prepare(sql)?;
        let rows: Vec<String> = s.query_map([pfilter], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter(|t| !crate::policy::scan(t).is_empty()).count() as i64)
    };
    let events = count("SELECT summary || ' ' || payload FROM events WHERE tombstoned=0 AND COALESCE(project_id,'') LIKE ?")?;
    let memories = count("SELECT title || ' ' || body || ' ' || COALESCE(rationale,'') FROM memories WHERE tombstoned=0 AND COALESCE(project_id,'') LIKE ?")?;
    let files: Vec<Value> = files
        .into_iter()
        .map(|((project, path), (n, rules))| json!({"project": project, "path": path, "versions": n, "rules": rules.into_iter().collect::<Vec<_>>().join(", ")}))
        .collect();
    Ok(json!({"files": files, "events": events, "memories": memories}))
}

fn impact(cwd: &Option<PathBuf>, hold_back: Option<i64>, all: bool, json_out: bool) -> Result<i32> {
    let (st, id) = open_id(cwd)?;
    if let Some(p) = hold_back {
        if !(0..=50).contains(&p) {
            bail!("--hold-back takes 0 to 50 (percent of prompts)");
        }
        crate::trial::set_percent(&st, p)?;
    }
    let v = crate::trial::report(&st, if all { None } else { Some(&id.project_id) })?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }
    println!("Held back in {}% of prompts (rules, personal knowledge and handoffs are never held back)", v["held_back_percent"]);
    println!("Turns with memory: {} · without: {}", v["turns_with_memory"], v["turns_without"]);
    for m in v["measures"].as_array().into_iter().flatten() {
        let ci = m["difference_95"].as_array().map(|c| format!("  difference {:+.2} … {:+.2} (95%)", c[0].as_f64().unwrap_or(0.0), c[1].as_f64().unwrap_or(0.0))).unwrap_or_default();
        println!(" - {:<22} {:>6.2} with · {:>6.2} without{ci} → {}", m["measure"].as_str().unwrap_or(""), m["with_memory"].as_f64().unwrap_or(0.0), m["without"].as_f64().unwrap_or(0.0), m["verdict"].as_str().unwrap_or(""));
    }
    println!("Added {} times, ~{} tokens in all; recipes shown at the moment of a failure: {}; memories that lost priority: {}", v["added"]["times"], v["added"]["tokens"], v["added"]["recipes_at_failure"], v["demoted"]);
    Ok(0)
}

/// Hooks, MCP server and guide for another agent (user level: every project of that agent).
fn other_agent(agent: &str, install: bool, dry_run: bool) -> Result<i32> {
    let p = crate::agents::plan(agent, &exe(), install)?;
    print!("{}", p.diff());
    if dry_run {
        return Ok(0);
    }
    let st = Store::open(5000)?;
    let bdir = st.home.join("integrations").join(format!("{agent}-{}{}", if install { "" } else { "undo-" }, now_ms()));
    if agent == "codex" {
        println!("{}", crate::agents::codex_mcp(&exe(), install)?);
    }
    let n = p.apply(&bdir)?;
    println!("{n} file(s) changed; backups: {}", bdir.display());
    if install && agent == "codex" {
        println!("One step is yours: in Codex type /hooks and trust the MEN hooks. Until then Codex skips them.");
    }
    Ok(0)
}

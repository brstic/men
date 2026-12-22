//! Hooks through the resident process (`men ui`): it keeps the store, its caches and the encoder in memory,
//! so the short-lived hook process only hands over the event and prints the answer. Same code, same
//! durability (the answer comes after the same synced commit). If nobody answers, or the answer is
//! late, the hook does the work itself; events carry idempotency keys, so doing it twice records it once.
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::store::Store;

static SERVING: AtomicBool = AtomicBool::new(false);
const MAX_MSG: usize = 9 * 1024 * 1024;
const MAX_CONNS: usize = 64;
const POOL: usize = 6;

pub fn serving() -> bool {
    SERVING.load(Ordering::Relaxed)
}

thread_local! {
    static ANSWERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// This thread is answering a hook.
pub fn answering() -> bool {
    ANSWERING.with(|a| a.get())
}

pub fn sock_path(home: &Path) -> PathBuf {
    home.join("locks").join("hook.sock")
}

/// Identity of a men binary: after an update, a still running older process must not answer.
fn build_id() -> String {
    static B: OnceLock<String> = OnceLock::new();
    B.get_or_init(|| {
        use std::os::unix::fs::MetadataExt;
        std::env::current_exe().and_then(std::fs::metadata).map(|m| format!("{}:{}:{}", m.len(), m.mtime(), m.mtime_nsec())).unwrap_or_default()
    })
    .clone()
}

fn send(s: &mut UnixStream, b: &[u8]) -> std::io::Result<()> {
    let mut m = Vec::with_capacity(b.len() + 4);
    m.extend_from_slice(&(b.len() as u32).to_le_bytes());
    m.extend_from_slice(b);
    s.write_all(&m)
}

fn receive(s: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut l = [0u8; 4];
    s.read_exact(&mut l)?;
    let n = u32::from_le_bytes(l) as usize;
    if n > MAX_MSG {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b)?;
    Ok(b)
}

/// Settings that change how a hook behaves are read from its own environment: such a hook runs in place.
fn special_env() -> bool {
    std::env::vars_os().any(|(k, _)| {
        let k = k.to_string_lossy();
        k.starts_with("MEN_") && !matches!(k.as_ref(), "MEN_HOME" | "MEN_VAULT_KEYSTORE" | "MEN_SESSION_ID" | "MEN_TIMING")
    })
}

/// Client side. `None`: do it yourself.
pub fn ask(home: &Path, event: &str, global: bool, agent: &str, project_dir: Option<&str>, raw: &str) -> Option<(String, i32)> {
    if special_env() {
        return None;
    }
    let r = request(home, event, global, agent, project_dir, raw);
    if !matches!(r, Ok(Some(_))) {
        HANDED.store(false, std::sync::atomic::Ordering::SeqCst); // it did not take it: our work again
    }
    match r {
        Ok(r) => r,
        Err(e) => {
            if std::env::var("MEN_TIMING").is_ok() {
                eprintln!("resident process: {e}");
            }
            None
        }
    }
}

static HANDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The resident process has this event and has not declined it.
pub fn handed_over() -> bool {
    HANDED.load(std::sync::atomic::Ordering::SeqCst)
}

fn request(home: &Path, event: &str, global: bool, agent: &str, project_dir: Option<&str>, raw: &str) -> std::io::Result<Option<(String, i32)>> {
    let mut s = UnixStream::connect(sock_path(home))?;
    s.set_write_timeout(Some(Duration::from_millis(500)))?;
    // normally milliseconds; a disk busy with something else can hold a flush for seconds, and doing the
    // same work here would only add to its queue
    s.set_read_timeout(Some(Duration::from_secs(if event == "SessionStart" { 12 } else { 7 })))?;
    let req = json!({"build": build_id(), "event": event, "global": global, "agent": agent, "project_dir": project_dir, "raw": raw});
    send(&mut s, req.to_string().as_bytes())?;
    HANDED.store(true, std::sync::atomic::Ordering::SeqCst);
    let v: Value = serde_json::from_slice(&receive(&mut s)?)?;
    if v["declined"].as_bool().unwrap_or(false) {
        return Ok(None);
    }
    Ok(v["out"].as_str().zip(v["code"].as_i64()).map(|(o, c)| (o.to_string(), c as i32)))
}

/// One durable flush shared by everybody who is waiting for one. Commits of the pooled connections only
/// write their WAL frames; before a hook is answered the WAL is flushed (F_FULLFSYNC on macOS), so what
/// was answered survives a power loss exactly as with a flush per commit, but a hook pays for one flush
/// instead of several, and sessions working at the same time share it.
struct Flusher {
    state: Mutex<Flushes>,
    cv: Condvar,
    file: Mutex<Option<(u64, std::fs::File)>>, // inode, WAL
}
struct Flushes {
    asked: u64,
    done: u64,
    failed: u64,
    running: bool,
}
static FLUSH: Flusher = Flusher { state: Mutex::new(Flushes { asked: 0, done: 0, failed: 0, running: false }), cv: Condvar::new(), file: Mutex::new(None) };

fn flush_file(home: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let p = Store::db_path(home).with_extension("db-wal");
    let ino = std::fs::metadata(&p)?.ino();
    let mut f = FLUSH.file.lock().unwrap();
    // the WAL has no locks of its own (they are on the -shm file), so a second descriptor is safe
    if f.as_ref().map(|x| x.0) != Some(ino) {
        *f = Some((ino, std::fs::OpenOptions::new().read(true).write(true).open(&p)?));
    }
    // std's sync_all is F_FULLFSYNC on macOS
    f.as_ref().unwrap().1.sync_all()
}

thread_local! {
    static AHEAD: std::cell::RefCell<Option<std::thread::JoinHandle<bool>>> = const { std::cell::RefCell::new(None) };
}

/// The event of this hook is committed: start its flush now and search meanwhile. What the hook commits
/// after this call (which records were shown) may be lost in a power failure; it is then shown again.
pub fn flush_ahead(home: &Path) {
    if answering() {
        let home = home.to_path_buf();
        let h = std::thread::spawn(move || sync_wal(&home));
        AHEAD.with(|a| *a.borrow_mut() = Some(h));
    }
}

/// Returns when everything committed before the call is on the disk; false if the disk refused.
fn sync_wal(home: &Path) -> bool {
    let mut g = FLUSH.state.lock().unwrap();
    g.asked += 1;
    let mine = g.asked;
    loop {
        if g.done >= mine {
            return g.failed < mine;
        }
        if g.running {
            g = FLUSH.cv.wait(g).unwrap();
            continue;
        }
        g.running = true;
        let upto = g.asked; // all of these committed before this flush starts
        drop(g);
        let ok = flush_file(home).is_ok();
        g = FLUSH.state.lock().unwrap();
        g.running = false;
        g.done = upto;
        if !ok {
            g.failed = upto;
        }
        FLUSH.cv.notify_all();
    }
}

/// macOS grants folder access per application: this process may be refused where the session is not.
fn reachable(raw: &Value) -> bool {
    let denied = |p: &Path| matches!(std::fs::File::open(p), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied);
    if let Some(c) = raw["cwd"].as_str() {
        if matches!(std::fs::read_dir(c), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied) {
            return false;
        }
    }
    !["file_path", "notebook_path"].iter().filter_map(|k| raw["tool_input"][k].as_str()).any(|p| denied(Path::new(p)))
}

/// The hook does its own work; why is worth a line in the server's log.
fn declined(why: &str) -> Value {
    eprintln!("hook handed back: {why}");
    json!({"declined": true})
}

fn answer(home: &Path, pool: &Mutex<Vec<Store>>, req: &Value) -> Value {
    let raw = req["raw"].as_str().unwrap_or("").to_string();
    if req["build"].as_str() != Some(build_id().as_str()) {
        return declined("another version of men (restart `men ui` after an update)");
    }
    if !reachable(&serde_json::from_str(&raw).unwrap_or(Value::Null)) {
        return declined("no access to the session's folder from this process");
    }
    let t0 = std::time::Instant::now();
    crate::util::mark("resident: begin");
    let mut st = pool.lock().unwrap().pop();
    if st.is_none() {
        st = match Store::open_at(home, 150) {
            Ok(s) => Some(s),
            Err(e) => return declined(&format!("store: {e:#}")),
        };
        if let Some(s) = &mut st {
            let _ = s.group_commits();
            s.conn.set_prepared_statement_cache_capacity(256);
            let _ = s.conn.execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA mmap_size=2147483648;");
        }
    }
    let ev = req["event"].as_str().unwrap_or("").to_string();
    let pd = req["project_dir"].as_str().map(PathBuf::from);
    let agent = req["agent"].as_str().unwrap_or("claude").to_string();
    let global = req["global"].as_bool().unwrap_or(false);
    ANSWERING.with(|a| a.set(true)); // the thread serves one hook and ends
    let before = st.as_ref().map(|s| s.conn.total_changes()).unwrap_or(0);
    let r = crate::vault::isolated(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::hooks::handle(home, &mut st, &ev, global, &agent, pd, raw))));
    match r {
        Ok((out, code)) => {
            let work = t0.elapsed().as_millis();
            crate::util::mark("resident: work done");
            let wrote = st.as_ref().map(|s| s.conn.total_changes() != before).unwrap_or(true);
            // not durable: the hook does it again by itself, and falls back to the spool if it must
            let durable = match AHEAD.with(|a| a.borrow_mut().take()) {
                Some(h) => h.join().unwrap_or(false),
                None => !wrote || sync_wal(home),
            };
            if !durable {
                return declined("the disk refused a flush");
            }
            crate::util::mark("resident: flushed");
            if t0.elapsed().as_millis() > 1000 {
                eprintln!("slow hook: {ev} took {} ms ({} ms of it waiting for the disk)", t0.elapsed().as_millis(), t0.elapsed().as_millis() - work);
            }
            if let Some(s) = st {
                let mut p = pool.lock().unwrap();
                // a connection left inside a transaction is not reused
                if s.conn.is_autocommit() && p.len() < POOL {
                    p.push(s);
                }
            }
            json!({"out": out, "code": code})
        }
        Err(_) => declined("internal error"),
    }
}

/// Server side: started by the resident process; returns at once.
pub fn serve(home: PathBuf) {
    let p = sock_path(&home);
    let _ = build_id(); // the binary this process was started from, before any update
    if UnixStream::connect(&p).is_ok() {
        return; // another resident process already serves this store
    }
    let _ = std::fs::remove_file(&p);
    let Ok(l) = UnixListener::bind(&p) else { return };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    SERVING.store(true, Ordering::Relaxed);
    let pool: Arc<Mutex<Vec<Store>>> = Arc::new(Mutex::new(vec![]));
    let live = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            if live.fetch_add(1, Ordering::SeqCst) >= MAX_CONNS {
                live.fetch_sub(1, Ordering::SeqCst);
                continue; // closed at once: that hook does its own work
            }
            let (home, pool, live2) = (home.clone(), pool.clone(), live.clone());
            let r = std::thread::Builder::new().spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = c.set_write_timeout(Some(Duration::from_secs(5)));
                if let Ok(b) = receive(&mut c) {
                    let v = serde_json::from_slice::<Value>(&b).map(|q| answer(&home, &pool, &q)).unwrap_or(json!({"declined": true}));
                    let _ = send(&mut c, v.to_string().as_bytes());
                }
                live2.fetch_sub(1, Ordering::SeqCst);
            });
            if r.is_err() {
                live.fetch_sub(1, Ordering::SeqCst);
            }
        }
    });
}

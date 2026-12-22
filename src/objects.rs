//! Content-addressed object store. Objects are published atomically and durably
//! (tmp → fsync → rename → fsync dir) BEFORE any transaction references them.
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::store::{FileLock, fsync_dir};
use crate::util::{crash_point, now_iso, rand_u64, sha256_hex};

pub fn obj_path(home: &Path, scope: &str, hash: &str) -> PathBuf {
    home.join("objects").join(scope).join(&hash[..2]).join(&hash[2..])
}

/// Shared lock held by writers from object publish until the referencing commit.
/// GC takes the exclusive lock, so it never collects an object whose reference is in flight.
pub fn writer_guard(home: &Path) -> Result<FileLock> {
    FileLock::lock(&home.join("locks").join("gc.lock"), false)
}

/// Publish bytes; returns sha256 hex. Idempotent. Fully durable on return.
pub fn put(home: &Path, scope: &str, data: &[u8]) -> Result<String> {
    put_opts(home, scope, data, true)
}

pub fn plain_fsync(f: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    if unsafe { libc::fsync(f.as_raw_fd()) } != 0 {
        bail!("fsync: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

/// Device-level durability barrier for a batch of objects published with `put_opts(sync=false)`:
/// fsync every touched directory, then one F_FULLFSYNC (macOS: flushes the drive cache for all
/// data previously fsync'ed). On Linux, fsync already implies a cache flush.
pub fn barrier(home: &Path, scope: &str, hashes: &[String]) -> Result<()> {
    let mut dirs: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    for h in hashes {
        if let Some(d) = obj_path(home, scope, h).parent() {
            dirs.insert(d.to_path_buf());
        }
    }
    for d in &dirs {
        let f = File::open(d)?;
        plain_fsync(&f)?;
    }
    if !hashes.is_empty() {
        let f = File::open(obj_path(home, scope, &hashes[0]))?;
        f.sync_all()?; // F_FULLFSYNC on macOS
    }
    crash_point("barrier_done");
    Ok(())
}

pub fn put_opts(home: &Path, scope: &str, data: &[u8], sync: bool) -> Result<String> {
    let hash = sha256_hex(data);
    let p = obj_path(home, scope, &hash);
    if let Ok(m) = fs::metadata(&p) {
        if m.len() == data.len() as u64 {
            return Ok(hash);
        }
        // size mismatch = damaged object; rewrite it
    }
    let dir = p.parent().unwrap();
    fs::create_dir_all(dir)?;
    let tmpdir = home.join("objects").join(scope).join("tmp");
    fs::create_dir_all(&tmpdir)?;
    let tmp = tmpdir.join(format!("{}-{:x}", std::process::id(), rand_u64()));
    {
        if std::env::var("MEN_SIMULATE_DISK_FULL").is_ok() {
            bail!("No space left on device (simulated)");
        }
        let mut f = File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        let r = f.write_all(data).map_err(anyhow::Error::from).and_then(|_| if sync { f.sync_all().map_err(anyhow::Error::from) } else { plain_fsync(&f) });
        if let Err(e) = r {
            let _ = fs::remove_file(&tmp);
            return Err(e).context("write object (disk full?)");
        }
    }
    crash_point("obj_after_tmp_write");
    fs::rename(&tmp, &p)?;
    if sync {
        fsync_dir(dir)?;
    }
    crash_point("obj_after_rename");
    Ok(hash)
}

pub fn get(home: &Path, scope: &str, hash: &str) -> Result<Vec<u8>> {
    let p = obj_path(home, scope, hash);
    let data = fs::read(&p).with_context(|| format!("object {hash} is missing"))?;
    Ok(data)
}

pub fn get_verified(home: &Path, scope: &str, hash: &str) -> Result<Vec<u8>> {
    let d = get(home, scope, hash)?;
    if sha256_hex(&d) != hash {
        bail!("object {hash} is corrupt (hash mismatch)");
    }
    Ok(d)
}

pub fn register(conn: &Connection, scope: &str, hash: &str, size: usize, redacted: bool, binary: bool) -> Result<()> {
    conn.prepare_cached("INSERT OR IGNORE INTO objects(scope,hash,size,created_at,redacted,binary) VALUES(?,?,?,?,?,?)")?
        .execute(params![scope, hash, size as i64, now_iso(), redacted as i64, binary as i64])?;
    Ok(())
}

/// Garbage-collect unreferenced objects older than `grace_secs`. Returns (removed, kept_young).
pub fn gc(home: &Path, conn: &Connection, grace_secs: u64) -> Result<(usize, usize)> {
    let _x = FileLock::lock(&home.join("locks").join("gc.lock"), true)?;
    let mut removed = 0;
    let mut young = 0;
    let root = home.join("objects");
    let now = std::time::SystemTime::now();
    let Ok(scopes) = fs::read_dir(&root) else { return Ok((0, 0)) };
    for sc in scopes.flatten() {
        let scope = sc.file_name().to_string_lossy().to_string();
        for pre in fs::read_dir(sc.path())?.flatten() {
            let pre_name = pre.file_name().to_string_lossy().to_string();
            for o in fs::read_dir(pre.path())?.flatten() {
                let age = o.metadata().and_then(|m| m.modified()).ok().and_then(|m| now.duration_since(m).ok()).map(|d| d.as_secs()).unwrap_or(0);
                if pre_name == "tmp" {
                    if age > grace_secs {
                        let _ = fs::remove_file(o.path());
                        removed += 1;
                    }
                    continue;
                }
                let hash = format!("{pre_name}{}", o.file_name().to_string_lossy());
                let referenced: i64 = conn.query_row(
                    "SELECT (SELECT COUNT(*) FROM file_states WHERE object=?1) + (SELECT COUNT(*) FROM objects WHERE hash=?1 AND scope=?2)",
                    params![hash, scope],
                    |r| r.get(0),
                )?;
                if referenced == 0 {
                    if age > grace_secs {
                        fs::remove_file(o.path())?;
                        removed += 1;
                    } else {
                        young += 1;
                    }
                }
            }
        }
    }
    Ok((removed, young))
}

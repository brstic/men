//! Store layout, SQLite connection, schema migrations, file locks.
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SCHEMA_VERSION: i64 = 9;
pub const EVENT_SCHEMA: i64 = 1;

pub fn pointer_file() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".config"));
    base.join("men").join("home")
}

/// A folder that the system or a tool may clear (macOS /private/tmp, /var/folders, $TMPDIR).
pub fn is_temp_dir(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let tmp = std::env::var("TMPDIR").ok().filter(|t| !t.is_empty()).map(|t| t.trim_end_matches('/').to_string());
    ["/tmp/", "/private/tmp/", "/var/folders/", "/private/var/folders/"].iter().any(|t| s.starts_with(t) || s == t.trim_end_matches('/'))
        || tmp.is_some_and(|t| s.starts_with(&t))
}

/// MEN_HOME env > ~/.config/men/home pointer > ~/.men
pub fn home() -> PathBuf {
    if let Ok(h) = std::env::var("MEN_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    if let Ok(s) = fs::read_to_string(pointer_file()) {
        let s = s.trim();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".men")
}

static HOOK_BUSY_MS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(150);

fn hook_busy(retries: i32) -> bool {
    if retries * 2 >= HOOK_BUSY_MS.load(std::sync::atomic::Ordering::Relaxed) {
        return false; // give up → caller falls back to the durable spool
    }
    std::thread::sleep(Duration::from_millis(2));
    true
}

pub fn durability() -> String {
    std::env::var("MEN_DURABILITY").unwrap_or_else(|_| "full".into())
}

pub struct Store {
    pub home: PathBuf,
    pub conn: Connection,
    /// Commits skip their own fsync because the caller syncs the WAL once before it answers (daemon.rs).
    pub group: bool,
}

impl Store {
    pub fn db_path(home: &Path) -> PathBuf {
        home.join("men.db")
    }
    pub fn spool_dir(&self) -> PathBuf {
        self.home.join("spool")
    }
    pub fn objects_dir(&self) -> PathBuf {
        self.home.join("objects")
    }
    pub fn locks_dir(&self) -> PathBuf {
        self.home.join("locks")
    }

    pub fn exists(home: &Path) -> bool {
        Self::db_path(home).exists()
    }

    /// Open (and migrate) the store. `busy_ms` bounds how long a writer waits for the lock;
    /// hooks use a short value and fall back to the spool.
    pub fn open_at(home: &Path, busy_ms: u64) -> Result<Store> {
        Store::open_with(home, busy_ms, true)
    }

    /// For hooks: they have seconds, and an upgrade copies the whole database first. Until something else
    /// has upgraded the store (they start it in the background) their events wait in the spool.
    pub fn open_for_hook(home: &Path, busy_ms: u64) -> Result<Store> {
        Store::open_with(home, busy_ms, false)
    }

    fn open_with(home: &Path, busy_ms: u64, upgrade: bool) -> Result<Store> {
        for d in ["", "spool", "objects", "locks", "tmp"] {
            fs::create_dir_all(home.join(d)).with_context(|| format!("create {}", home.join(d).display()))?;
        }
        if std::env::var("MEN_SIMULATE_DISK_FULL").is_ok() {
            bail!("database or disk is full (simulated)");
        }
        let mut conn = Connection::open(Self::db_path(home)).context("open men.db")?;
        if busy_ms <= 500 {
            // Hook path: SQLite's default busy handler backs off up to 100 ms per sleep and can sleep
            // through the short windows between a scanner's batches. Poll every 2 ms instead, so a
            // waiting hook takes the write lock as soon as it is free (still bounded by busy_ms).
            // The resident process serves many hooks at once, so its writers queue behind each other: they
            // may wait longer (the client allows it) instead of giving up while the queue is moving.
            let wait = if crate::daemon::serving() { busy_ms.max(2000) } else { busy_ms };
            HOOK_BUSY_MS.store(wait as i32, std::sync::atomic::Ordering::Relaxed);
            conn.busy_handler(Some(hook_busy))?;
        } else {
            conn.busy_timeout(Duration::from_millis(busy_ms))?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-32000; PRAGMA journal_size_limit=8388608;",
        )?;
        // macOS fsync() does not flush the drive cache; F_FULLFSYNC does. Default = full durability.
        // MEN_DURABILITY=fast keeps synchronous=FULL but skips F_FULLFSYNC (documented trade-off).
        if cfg!(target_os = "macos") && durability() == "full" {
            conn.execute_batch("PRAGMA fullfsync=ON; PRAGMA checkpoint_fullfsync=ON;")?;
        }
        // Short-lived processes (every hook is one) must not checkpoint the WAL and delete it on exit:
        // that is a second full fsync per hook. Checkpoints still happen automatically (every ~4 MB of
        // WAL) and in the resident UI/maintenance processes.
        conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        let mut st = Store { home: home.to_path_buf(), conn, group: false };
        st.migrate(upgrade)?;
        Ok(st)
    }

    /// Run `f` with commits that skip the fsync (synchronous=NORMAL; WAL keeps them atomic and ordered).
    /// Only for writes that are either made durable by a FULL commit right after them (WAL frames are
    /// flushed in order) or harmless to lose (a delivery note, an access counter).
    pub fn relaxed<T>(&mut self, f: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        let r = f(self);
        self.conn.pragma_update(None, "synchronous", if self.group { "NORMAL" } else { "FULL" })?;
        r
    }

    /// From now on commits on this connection are made durable by `daemon::sync_wal`, not one by one.
    pub fn group_commits(&mut self) -> Result<()> {
        self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        self.group = true;
        Ok(())
    }

    pub fn open(busy_ms: u64) -> Result<Store> {
        Self::open_at(&home(), busy_ms)
    }

    pub fn meta_get(&self, k: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT v FROM meta WHERE k=?", [k], |r| r.get(0)).optional()?)
    }
    pub fn meta_set(&self, k: &str, v: &str) -> Result<()> {
        self.conn.execute("INSERT INTO meta(k,v) VALUES(?,?) ON CONFLICT(k) DO UPDATE SET v=excluded.v", params![k, v])?;
        Ok(())
    }

    pub fn installation_id(&self) -> Result<String> {
        if let Some(v) = self.meta_get("installation_id")? {
            return Ok(v);
        }
        let id = crate::util::new_id("I");
        self.conn.execute("INSERT OR IGNORE INTO meta(k,v) VALUES('installation_id',?)", [&id])?;
        Ok(self.meta_get("installation_id")?.unwrap_or(id))
    }

    fn migrate(&mut self, upgrade: bool) -> Result<()> {
        // Read-only fast path: no DDL (and therefore no write lock) when the schema is current.
        let exists: bool = self.conn.query_row("SELECT COUNT(*)>0 FROM sqlite_master WHERE type='table' AND name='schema_migrations'", [], |r| r.get(0))?;
        if exists {
            let cur: i64 = self.conn.query_row("SELECT COALESCE(MAX(version),0) FROM schema_migrations", [], |r| r.get(0))?;
            if cur == SCHEMA_VERSION {
                return Ok(());
            }
            if cur > 0 && cur < SCHEMA_VERSION && !upgrade {
                bail!("{NEEDS_UPGRADE} (v{cur} → v{SCHEMA_VERSION})");
            }
        }
        // one process upgrades, the others wait for it and look again
        let _one = FileLock::lock(&self.locks_dir().join("upgrade.lock"), true)?;
        self.conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);")?;
        let cur: i64 = self.conn.query_row("SELECT COALESCE(MAX(version),0) FROM schema_migrations", [], |r| r.get(0))?;
        if cur > SCHEMA_VERSION {
            bail!("database has schema v{cur}, this men supports up to v{SCHEMA_VERSION}; upgrade men");
        }
        if cur == SCHEMA_VERSION {
            return Ok(());
        }
        // An existing store gets a full copy of its database before any schema change (F0).
        if cur > 0 && std::env::var("MEN_NO_PREMIGRATION_COPY").is_err() {
            let dir = self.home.join("backups").join("pre-migration");
            let _ = std::fs::create_dir_all(&dir);
            let dest = dir.join(format!("men-v{cur}-to-v{SCHEMA_VERSION}-{}.db", crate::util::now_ms()));
            // an interrupted copy never looks like a finished one
            let part = dest.with_extension("partial");
            for p in std::fs::read_dir(&dir)?.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "partial").unwrap_or(false)) {
                let _ = std::fs::remove_file(p);
            }
            let copy = || -> Result<()> {
                let mut dst = Connection::open(&part)?;
                let b = rusqlite::backup::Backup::new(&self.conn, &mut dst)?;
                b.run_to_completion(1024, std::time::Duration::from_millis(0), None)?;
                drop(b);
                drop(dst);
                std::fs::File::open(&part)?.sync_all()?;
                std::fs::rename(&part, &dest)?;
                fsync_dir(&dir)
            };
            copy().with_context(|| format!("copy of the database before migrating v{cur} → v{SCHEMA_VERSION} ({})", dest.display()))?;
            // keep the three most recent copies
            let mut old: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "db").unwrap_or(false)).collect()).unwrap_or_default();
            old.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
            for p in old.iter().rev().skip(3) {
                let _ = std::fs::remove_file(p);
            }
        }
        for (v, sql) in MIGRATIONS.iter() {
            if *v > cur {
                let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                tx.execute_batch(sql).with_context(|| format!("migration v{v}"))?;
                tx.execute("INSERT INTO schema_migrations(version, applied_at) VALUES(?,?)", params![v, crate::util::now_iso()])?;
                tx.commit()?;
            }
        }
        Ok(())
    }
}

/// Start of the error a hook gets from a store of an earlier version.
pub const NEEDS_UPGRADE: &str = "the store is waiting for its upgrade";

const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        r#"
CREATE TABLE meta(k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at TEXT NOT NULL, config TEXT NOT NULL DEFAULT '{}');
CREATE TABLE checkouts(id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), root TEXT NOT NULL,
  git_common_dir TEXT, kind TEXT NOT NULL, root_commit TEXT, created_at TEXT NOT NULL, last_seen TEXT NOT NULL);
CREATE TABLE worktrees(id TEXT PRIMARY KEY, checkout_id TEXT NOT NULL REFERENCES checkouts(id), project_id TEXT NOT NULL REFERENCES projects(id),
  root TEXT NOT NULL, git_dir TEXT, created_at TEXT NOT NULL, last_seen TEXT NOT NULL);
CREATE TABLE sessions(id TEXT PRIMARY KEY, worktree_id TEXT REFERENCES worktrees(id), project_id TEXT, started_at TEXT NOT NULL,
  last_seen TEXT NOT NULL, source TEXT, transcript_path TEXT, context_epoch INTEGER NOT NULL DEFAULT 0, active_task TEXT,
  parent_session TEXT, agent_id TEXT, strict_ok INTEGER NOT NULL DEFAULT 0);

CREATE TABLE events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  schema_ver INTEGER NOT NULL,
  idem_key TEXT NOT NULL UNIQUE,
  installation_id TEXT, project_id TEXT, checkout_id TEXT, worktree_id TEXT, session_id TEXT, agent_id TEXT, task_id TEXT,
  kind TEXT NOT NULL, source TEXT NOT NULL, provenance TEXT NOT NULL,
  observed_at TEXT NOT NULL, accepted_at TEXT NOT NULL, observed_ms INTEGER NOT NULL,
  git_head TEXT, snap_seq INTEGER,
  summary TEXT NOT NULL DEFAULT '', payload TEXT NOT NULL DEFAULT '{}', refs TEXT NOT NULL DEFAULT '[]',
  coverage TEXT NOT NULL DEFAULT 'complete', redactions TEXT NOT NULL DEFAULT '[]', tombstoned INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX ev_wt ON events(worktree_id, seq);
CREATE INDEX ev_task ON events(task_id, seq);
CREATE INDEX ev_sess ON events(session_id, seq);
CREATE INDEX ev_kind ON events(project_id, kind, seq);

CREATE TABLE tool_calls(tool_use_id TEXT PRIMARY KEY, session_id TEXT, worktree_id TEXT, task_id TEXT, tool_name TEXT,
  start_seq INTEGER, end_seq INTEGER, started_ms INTEGER, ended_ms INTEGER, outcome TEXT NOT NULL DEFAULT 'running',
  command TEXT, is_test INTEGER NOT NULL DEFAULT 0, error TEXT, snap_seq INTEGER, git_head TEXT, files TEXT NOT NULL DEFAULT '[]');
CREATE INDEX tc_wt ON tool_calls(worktree_id, started_ms);

CREATE TABLE objects(scope TEXT NOT NULL, hash TEXT NOT NULL, size INTEGER NOT NULL, created_at TEXT NOT NULL,
  redacted INTEGER NOT NULL DEFAULT 0, binary INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(scope, hash));

CREATE TABLE snapshots(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, worktree_id TEXT NOT NULL REFERENCES worktrees(id),
  kind TEXT NOT NULL, parent_seq INTEGER, git_head TEXT, git_branch TEXT, created_at TEXT NOT NULL, created_ms INTEGER NOT NULL,
  atomic INTEGER NOT NULL DEFAULT 0, trigger TEXT, session_id TEXT, tool_use_id TEXT, stats TEXT NOT NULL DEFAULT '{}', complete INTEGER NOT NULL DEFAULT 0);
CREATE INDEX snap_wt ON snapshots(worktree_id, seq);

CREATE TABLE file_states(worktree_id TEXT NOT NULL, path TEXT NOT NULL, snap_seq INTEGER NOT NULL, status TEXT NOT NULL,
  object TEXT, size INTEGER, mtime_ns INTEGER, mode INTEGER, ftype TEXT NOT NULL DEFAULT 'file', link_target TEXT, reason TEXT,
  attribution TEXT NOT NULL DEFAULT '{}', PRIMARY KEY(worktree_id, path, snap_seq));
CREATE INDEX fs_obj ON file_states(object);
CREATE INDEX fs_snap ON file_states(worktree_id, snap_seq);

CREATE TABLE current_files(worktree_id TEXT NOT NULL, path TEXT NOT NULL, snap_seq INTEGER NOT NULL, status TEXT NOT NULL,
  object TEXT, size INTEGER, mtime_ns INTEGER, ino INTEGER, mode INTEGER, PRIMARY KEY(worktree_id, path));
CREATE INDEX cf_obj ON current_files(object);

CREATE TABLE scan_state(worktree_id TEXT PRIMARY KEY, status TEXT NOT NULL, cursor TEXT, snap_seq INTEGER, started_at TEXT, updated_at TEXT, owner_pid INTEGER);

CREATE TABLE object_index(oid INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT NOT NULL, object TEXT NOT NULL, lang TEXT,
  text_indexed INTEGER NOT NULL DEFAULT 0, symbols INTEGER NOT NULL DEFAULT 0, reason TEXT, indexed_at TEXT, UNIQUE(scope, object));
CREATE TABLE symbols(id INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT NOT NULL, object TEXT NOT NULL, lang TEXT NOT NULL, kind TEXT NOT NULL,
  name TEXT NOT NULL, qualname TEXT NOT NULL, signature TEXT, start_line INTEGER, end_line INTEGER, start_byte INTEGER, end_byte INTEGER, body_hash TEXT);
CREATE INDEX sym_name ON symbols(name);
CREATE INDEX sym_obj ON symbols(scope, object);
CREATE INDEX sym_body ON symbols(body_hash);

CREATE VIRTUAL TABLE fts_code USING fts5(body, content='', contentless_delete=1, tokenize="unicode61 remove_diacritics 2");
CREATE VIRTUAL TABLE fts_tri USING fts5(body, content='', contentless_delete=1, tokenize="trigram case_sensitive 0");
CREATE VIRTUAL TABLE fts_mem USING fts5(text, kind UNINDEXED, ref UNINDEXED, project UNINDEXED, tokenize="unicode61 remove_diacritics 2");

CREATE TABLE memories(rid INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, key TEXT NOT NULL, version INTEGER NOT NULL,
  kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', rationale TEXT, alternatives TEXT NOT NULL DEFAULT '[]',
  scope TEXT NOT NULL, project_id TEXT, worktree_id TEXT, task_id TEXT, session_id TEXT,
  provenance TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, created_ms INTEGER NOT NULL, confirmed_at TEXT,
  valid_rev TEXT, valid_snap INTEGER, revalidate TEXT NOT NULL DEFAULT '{}', expires_ms INTEGER, idem_key TEXT UNIQUE, source_seq INTEGER,
  superseded_ms INTEGER, tombstoned INTEGER NOT NULL DEFAULT 0);
CREATE INDEX mem_key ON memories(key, version);
CREATE INDEX mem_proj ON memories(project_id, kind, status);

CREATE TABLE links(from_id TEXT NOT NULL, rel TEXT NOT NULL, to_kind TEXT NOT NULL, to_id TEXT NOT NULL, created_at TEXT NOT NULL,
  PRIMARY KEY(from_id, rel, to_kind, to_id));
CREATE INDEX links_to ON links(to_kind, to_id);

CREATE TABLE tasks(id TEXT PRIMARY KEY, project_id TEXT NOT NULL, worktree_id TEXT NOT NULL, title TEXT NOT NULL, status TEXT NOT NULL,
  created_at TEXT NOT NULL, updated_ms INTEGER NOT NULL, version INTEGER NOT NULL DEFAULT 1, state TEXT NOT NULL DEFAULT '{}', last_session TEXT);
CREATE INDEX task_wt ON tasks(worktree_id, updated_ms);
CREATE TABLE task_versions(task_id TEXT NOT NULL, version INTEGER NOT NULL, state TEXT NOT NULL, session_id TEXT, created_at TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'accepted', PRIMARY KEY(task_id, version, status, session_id));

CREATE TABLE checkpoints(id TEXT PRIMARY KEY, task_id TEXT NOT NULL, session_id TEXT, worktree_id TEXT NOT NULL, snap_seq INTEGER, git_head TEXT,
  git_branch TEXT, created_at TEXT NOT NULL, created_ms INTEGER NOT NULL, auto INTEGER NOT NULL, done TEXT NOT NULL DEFAULT '[]',
  tried TEXT NOT NULL DEFAULT '[]', open TEXT NOT NULL DEFAULT '[]', next_step TEXT, evidence TEXT NOT NULL DEFAULT '[]',
  beliefs TEXT NOT NULL DEFAULT '{}', last_prompt TEXT, idem_key TEXT UNIQUE, event_seq INTEGER);
CREATE INDEX cp_task ON checkpoints(task_id, created_ms);

CREATE TABLE cursors(consumer TEXT PRIMARY KEY, seq INTEGER NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE delivered(session_id TEXT NOT NULL, epoch INTEGER NOT NULL, item TEXT NOT NULL, item_ver TEXT NOT NULL, delivered_at TEXT NOT NULL,
  PRIMARY KEY(session_id, epoch, item));
CREATE TABLE tombstones(id TEXT PRIMARY KEY, target_kind TEXT NOT NULL, target TEXT NOT NULL, created_at TEXT NOT NULL, reason TEXT, project_id TEXT);
CREATE INDEX tomb_target ON tombstones(target_kind, target);
CREATE TABLE backups(id TEXT PRIMARY KEY, dest TEXT NOT NULL, created_at TEXT NOT NULL, created_ms INTEGER NOT NULL, last_seq INTEGER NOT NULL,
  objects INTEGER NOT NULL, bytes INTEGER NOT NULL, ok INTEGER NOT NULL);
CREATE TABLE export_pages(project_id TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL, generation INTEGER NOT NULL, PRIMARY KEY(project_id, path));
CREATE TABLE transcript_offsets(path TEXT PRIMARY KEY, ino INTEGER, offset INTEGER NOT NULL, adapter TEXT, updated_at TEXT);
CREATE TABLE notes_state(project_id TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL, memory_key TEXT, PRIMARY KEY(project_id, path));
"#,
    ),
    (
        2,
        r#"
CREATE TABLE health(k TEXT PRIMARY KEY, v TEXT NOT NULL, at TEXT NOT NULL);
CREATE TABLE expansions(term TEXT NOT NULL, expands_to TEXT NOT NULL, lexicon_ver INTEGER NOT NULL, PRIMARY KEY(term, expands_to));
"#,
    ),
    (
        3,
        r#"
CREATE INDEX IF NOT EXISTS ev_obs ON events(project_id, observed_ms);
CREATE INDEX IF NOT EXISTS fs_path ON file_states(worktree_id, path);
"#,
    ),
    (
        4,
        r#"
DROP INDEX IF EXISTS sym_name;
CREATE INDEX sym_name_nc ON symbols(scope, name COLLATE NOCASE);
CREATE INDEX sym_qual_nc ON symbols(scope, qualname COLLATE NOCASE);
CREATE VIRTUAL TABLE fts_sym USING fts5(words, content='', contentless_delete=1, tokenize="unicode61 remove_diacritics 2");
INSERT INTO fts_sym(rowid, words) SELECT id, name || ' ' || replace(replace(qualname,'.',' '),':',' ') || ' ' || replace(name,'_',' ') FROM symbols;
"#,
    ),
    (
        5,
        r#"
CREATE TABLE index_queue(qid INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT NOT NULL, object TEXT NOT NULL, path TEXT NOT NULL, UNIQUE(scope, object));
INSERT OR IGNORE INTO index_queue(scope, object, path)
  SELECT w.project_id, f.object, MIN(f.path) FROM file_states f JOIN worktrees w ON w.id=f.worktree_id
  LEFT JOIN object_index oi ON oi.scope=w.project_id AND oi.object=f.object
  WHERE f.object IS NOT NULL AND oi.oid IS NULL GROUP BY w.project_id, f.object;
"#,
    ),
    (
        6,
        r#"
-- empty reconcile snapshots (one per Bash call in older versions)
DELETE FROM snapshots WHERE kind='incremental' AND seq NOT IN (SELECT DISTINCT snap_seq FROM file_states);
-- trigram index without position lists (detail=none): ~3x smaller, queried as AND of trigrams + byte verification.
-- Rebuilt in the background by the indexer (object_index.tri: 0 = pending, 1 = indexed, 2 = skipped).
DROP TABLE fts_tri;
CREATE VIRTUAL TABLE fts_tri USING fts5(body, content='', contentless_delete=1, detail=none, tokenize="trigram case_sensitive 0");
ALTER TABLE object_index ADD COLUMN tri INTEGER NOT NULL DEFAULT 0;
"#,
    ),
    (
        7,
        r#"
-- v7: semantic vectors, entities, personal memory, consolidation, knowledge lifecycle
CREATE TABLE vectors(ref TEXT PRIMARY KEY, project TEXT, kind TEXT NOT NULL, model TEXT NOT NULL, v BLOB NOT NULL, created_ms INTEGER NOT NULL);
CREATE INDEX vec_proj ON vectors(project, kind);
CREATE TABLE entities(id TEXT PRIMARY KEY, type TEXT NOT NULL, name TEXT NOT NULL, norm TEXT NOT NULL, aliases TEXT NOT NULL DEFAULT '[]',
  summary TEXT NOT NULL DEFAULT '', attrs TEXT NOT NULL DEFAULT '{}', scope TEXT NOT NULL DEFAULT 'personal', project_id TEXT,
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL, mentions INTEGER NOT NULL DEFAULT 0,
  origin TEXT NOT NULL DEFAULT 'auto', pinned INTEGER NOT NULL DEFAULT 0, tombstoned INTEGER NOT NULL DEFAULT 0);
CREATE UNIQUE INDEX ent_norm ON entities(type, norm);
CREATE TABLE entity_mentions(entity_id TEXT NOT NULL, ref TEXT NOT NULL, ref_kind TEXT NOT NULL, project_id TEXT, at_ms INTEGER NOT NULL,
  PRIMARY KEY(entity_id, ref));
CREATE INDEX entm_ref ON entity_mentions(ref);
CREATE INDEX entm_proj ON entity_mentions(project_id, at_ms);
ALTER TABLE memories ADD COLUMN origin TEXT NOT NULL DEFAULT '';
ALTER TABLE memories ADD COLUMN reviewed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN importance REAL NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN access_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN last_access_ms INTEGER;
ALTER TABLE memories ADD COLUMN valid_from_ms INTEGER;
CREATE TABLE consolidation(session_id TEXT PRIMARY KEY, project_id TEXT, last_seq INTEGER NOT NULL DEFAULT 0, runs INTEGER NOT NULL DEFAULT 0,
  extracted INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'idle', note TEXT, updated_ms INTEGER NOT NULL);
CREATE TABLE llm_usage(day TEXT PRIMARY KEY, calls INTEGER NOT NULL DEFAULT 0, chars_in INTEGER NOT NULL DEFAULT 0, chars_out INTEGER NOT NULL DEFAULT 0,
  failures INTEGER NOT NULL DEFAULT 0);
"#,
    ),
    (
        8,
        r#"
-- v8: MEN Hub (remote). Change log filled by triggers that exist only while a remote/hub is configured;
-- id mapping between installations; rows that came from other machines.
CREATE TABLE sync_log(seq INTEGER PRIMARY KEY AUTOINCREMENT, tbl TEXT NOT NULL, pk TEXT NOT NULL, origin TEXT, at_ms INTEGER NOT NULL);
CREATE INDEX sync_log_origin ON sync_log(origin, seq);
CREATE TABLE sync_map(inst TEXT NOT NULL, kind TEXT NOT NULL, local TEXT NOT NULL, remote TEXT NOT NULL, PRIMARY KEY(inst, kind, local));
CREATE INDEX sync_map_remote ON sync_map(inst, kind, remote);
CREATE TABLE sync_foreign(id TEXT PRIMARY KEY, kind TEXT NOT NULL, origin TEXT);
CREATE TABLE sync_peers(inst TEXT PRIMARY KEY, name TEXT, first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL, pushed INTEGER NOT NULL DEFAULT 0, pulled INTEGER NOT NULL DEFAULT 0);
"#,
    ),
    (
        9,
        r#"
-- v9: project and kind of each search entry without its text. fts_mem_content is the ordinary table in
-- which FTS5 keeps the rows, so SQLite maintains the index on every write.
CREATE INDEX IF NOT EXISTS ftsm_scope ON fts_mem_content(id, c3, c1);
-- what still waits for indexing is counted on every search
CREATE INDEX IF NOT EXISTS oi_pending ON object_index(tri) WHERE tri=0;
-- v9: trial ledger (what was added to the context, or held back), priority lost by memories that hurt
CREATE TABLE trial(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, project_id TEXT NOT NULL, at_ms INTEGER NOT NULL,
  place TEXT NOT NULL, arm TEXT NOT NULL, items TEXT NOT NULL DEFAULT '[]', tokens INTEGER NOT NULL DEFAULT 0);
CREATE INDEX trial_sess ON trial(session_id, at_ms);
ALTER TABLE memories ADD COLUMN penalty REAL NOT NULL DEFAULT 0;
-- questions a record answers (asked.rs). A record that changes or is forgotten loses them at once.
-- They have an index of their own, so the ranking of the records themselves does not depend on them.
CREATE TABLE asked(id INTEGER PRIMARY KEY, ref TEXT NOT NULL UNIQUE, project TEXT, kind TEXT NOT NULL, qs TEXT NOT NULL, src TEXT NOT NULL, created_ms INTEGER NOT NULL);
CREATE VIRTUAL TABLE fts_ask USING fts5(qs, content='', contentless_delete=1, tokenize="unicode61 remove_diacritics 2");
CREATE TRIGGER asked_ins AFTER INSERT ON asked WHEN new.qs<>'' BEGIN INSERT INTO fts_ask(rowid, qs) VALUES(new.id, new.qs); END;
CREATE TRIGGER asked_del AFTER DELETE ON asked BEGIN DELETE FROM fts_ask WHERE rowid=old.id; END;
CREATE TRIGGER asked_changed AFTER UPDATE OF title, body, rationale, tombstoned ON memories
  WHEN old.title IS NOT new.title OR old.body IS NOT new.body OR old.rationale IS NOT new.rationale OR new.tombstoned=1
  BEGIN DELETE FROM asked WHERE ref=old.id; END;
CREATE TRIGGER asked_deleted AFTER DELETE ON memories BEGIN DELETE FROM asked WHERE ref=old.id; END;
-- the primary key (worktree_id, path, snap_seq) already serves every lookup by path
DROP INDEX IF EXISTS fs_path;
"#,
    ),
];

/// Advisory flock. `exclusive=false` = shared lock.
pub struct FileLock {
    _f: File,
}

impl FileLock {
    pub fn try_lock(path: &Path, exclusive: bool) -> Result<Option<FileLock>> {
        let f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
        let op = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH } | libc::LOCK_NB;
        let rc = unsafe { libc::flock(f.as_raw_fd(), op) };
        if rc == 0 { Ok(Some(FileLock { _f: f })) } else { Ok(None) }
    }
    pub fn lock(path: &Path, exclusive: bool) -> Result<FileLock> {
        let f = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
        let op = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
        let rc = unsafe { libc::flock(f.as_raw_fd(), op) };
        if rc != 0 {
            bail!("flock failed on {}", path.display());
        }
        Ok(FileLock { _f: f })
    }
}

pub fn fsync_dir(dir: &Path) -> Result<()> {
    let f = File::open(dir)?;
    f.sync_all()?;
    Ok(())
}

pub fn set_health(conn: &Connection, k: &str, v: &str) {
    let _ = conn.execute(
        "INSERT INTO health(k,v,at) VALUES(?,?,?) ON CONFLICT(k) DO UPDATE SET v=excluded.v, at=excluded.at",
        params![k, v, crate::util::now_iso()],
    );
}

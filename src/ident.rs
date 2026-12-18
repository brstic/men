//! Identity resolution: installation / project / checkout / worktree.
//! Hot path (hooks) uses plain file reads of .git metadata, no `git` subprocess.
use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::store::Store;
use crate::util::{new_id, now_iso};

#[derive(Debug, Clone)]
pub struct Location {
    pub root: PathBuf,
    pub git_dir: Option<PathBuf>,
    pub common_dir: Option<PathBuf>,
    pub head: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Ident {
    pub loc: Location,
    pub project_id: String,
    pub checkout_id: String,
    pub worktree_id: String,
}

fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Find the innermost repository (or MEN plain root) containing `start`.
pub fn locate(start: &Path) -> Option<Location> {
    let start = canon(start);
    let mut cur: Option<&Path> = Some(&start);
    while let Some(dir) = cur {
        let dotgit = dir.join(".git");
        if dotgit.is_dir() {
            let gd = canon(&dotgit);
            return Some(with_head(dir.to_path_buf(), gd));
        } else if dotgit.is_file() {
            if let Ok(s) = fs::read_to_string(&dotgit) {
                if let Some(p) = s.trim().strip_prefix("gitdir:") {
                    let p = p.trim();
                    let gd = if Path::new(p).is_absolute() { PathBuf::from(p) } else { dir.join(p) };
                    return Some(with_head(dir.to_path_buf(), canon(&gd)));
                }
            }
        } else if dir.join(".men-id").is_file() {
            return Some(Location { root: dir.to_path_buf(), git_dir: None, common_dir: None, head: None, branch: None });
        }
        cur = dir.parent();
    }
    None
}

fn with_head(root: PathBuf, git_dir: PathBuf) -> Location {
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(s) => {
            let p = PathBuf::from(s.trim());
            canon(&if p.is_absolute() { p } else { git_dir.join(p) })
        }
        Err(_) => git_dir.clone(),
    };
    let (head, branch) = read_head(&git_dir, &common);
    Location { root, git_dir: Some(git_dir), common_dir: Some(common), head, branch }
}

pub fn read_head(git_dir: &Path, common: &Path) -> (Option<String>, Option<String>) {
    let h = match fs::read_to_string(git_dir.join("HEAD")) {
        Ok(s) => s.trim().to_string(),
        Err(_) => return (None, None),
    };
    if let Some(r) = h.strip_prefix("ref:") {
        let r = r.trim();
        let branch = r.strip_prefix("refs/heads/").unwrap_or(r).to_string();
        let sha = resolve_ref(git_dir, common, r);
        (sha, Some(branch))
    } else {
        (Some(h), None) // detached HEAD
    }
}

fn resolve_ref(git_dir: &Path, common: &Path, r: &str) -> Option<String> {
    for base in [git_dir, common] {
        if let Ok(s) = fs::read_to_string(base.join(r)) {
            let s = s.trim();
            if s.len() >= 40 {
                return Some(s[..40].to_string());
            }
        }
    }
    if let Ok(packed) = fs::read_to_string(common.join("packed-refs")) {
        for line in packed.lines() {
            if let Some((sha, name)) = line.split_once(' ') {
                if name == r && sha.len() >= 40 {
                    return Some(sha.to_string());
                }
            }
        }
    }
    None // unborn branch
}

fn read_id(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn write_id(path: &Path, id: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, format!("{id}\n"))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn plain_ids(root: &Path) -> (Option<String>, Option<String>) {
    let s = fs::read_to_string(root.join(".men-id")).unwrap_or_default();
    let mut c = None;
    let mut w = None;
    for l in s.lines() {
        if let Some(v) = l.strip_prefix("checkout=") {
            c = Some(v.trim().to_string());
        }
        if let Some(v) = l.strip_prefix("worktree=") {
            w = Some(v.trim().to_string());
        }
    }
    (c, w)
}

fn id_files(loc: &Location) -> (Option<PathBuf>, Option<PathBuf>) {
    match (&loc.git_dir, &loc.common_dir) {
        (Some(g), Some(c)) => (Some(c.join("men-checkout-id")), Some(g.join("men-worktree-id"))),
        _ => (None, None),
    }
}

fn read_ids(loc: &Location) -> (Option<String>, Option<String>) {
    match id_files(loc) {
        (Some(c), Some(w)) => (read_id(&c), read_id(&w)),
        _ => plain_ids(&loc.root),
    }
}

/// Resolve identity of an already-initialized location without creating anything (hook hot path).
pub fn resolve(st: &Store, cwd: &Path) -> Result<Option<Ident>> {
    let Some(loc) = locate(cwd) else { return Ok(None) };
    let (c, w) = read_ids(&loc);
    let (Some(c), Some(w)) = (c, w) else { return by_root(st, loc) };
    let row: Option<(String, String)> = st
        .conn
        .query_row("SELECT w.project_id, w.root FROM worktrees w WHERE w.id=? AND w.checkout_id=?", params![w, c], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((project_id, stored_root)) = row else { return by_root(st, loc) };
    if Path::new(&stored_root) != loc.root {
        // Same id at a different path: moved (old path gone) or copied (old path still has same id).
        let old = locate(Path::new(&stored_root));
        let copied = old.map(|o| read_ids(&o) == (Some(c.clone()), Some(w.clone()))).unwrap_or(false);
        if copied {
            return Ok(None); // a copy is a new checkout; requires `men init` in the copy
        }
        st.conn.execute("UPDATE worktrees SET root=?, last_seen=? WHERE id=?", params![loc.root.to_string_lossy(), now_iso(), w])?;
        st.conn.execute("UPDATE checkouts SET root=? WHERE id=?", params![loc.root.to_string_lossy(), c])?;
    }
    Ok(Some(Ident { loc, project_id, checkout_id: c, worktree_id: w }))
}

/// The folder's id files name ids this store does not know (another MEN store — a trial store made
/// with `men init --home` — initialized it and rewrote them), or are missing: the worktree this store
/// recorded at exactly this path is still this folder, if it is the same repository (same root
/// commit). Nothing is written: the id files stay as they are, so two stores never fight over them.
fn by_root(st: &Store, loc: Location) -> Result<Option<Ident>> {
    let row: Option<(String, String, String, Option<String>)> = st
        .conn
        .query_row(
            "SELECT w.id, w.checkout_id, w.project_id, c.root_commit FROM worktrees w JOIN checkouts c ON c.id=w.checkout_id WHERE w.root=? ORDER BY w.last_seen DESC LIMIT 1",
            [loc.root.to_string_lossy()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((w, c, project_id, rc)) = row else { return Ok(None) };
    if loc.git_dir.is_some() {
        if let Some(rc) = rc {
            if root_commit(&loc.root).is_some_and(|now| now != rc) {
                return Ok(None); // another repository now lives at this path
            }
        }
    }
    Ok(Some(Ident { loc, project_id, checkout_id: c, worktree_id: w }))
}

/// Identity of a known worktree by id (resolved from its recorded root), else the project's most
/// recently seen worktree.
pub fn ident_for_worktree(st: &Store, wt: &str) -> Option<Ident> {
    let row: Option<(String, String)> = st.conn.query_row("SELECT root, project_id FROM worktrees WHERE id=?", [wt], |r| Ok((r.get(0)?, r.get(1)?))).ok();
    let (root, pid) = row?;
    if let Some(i) = resolve(st, Path::new(&root)).ok().flatten() {
        return Some(i);
    }
    let roots: Vec<String> = st.conn.prepare("SELECT root FROM worktrees WHERE project_id=? ORDER BY last_seen DESC").ok()?.query_map([pid], |r| r.get(0)).ok()?.flatten().collect();
    roots.iter().find_map(|r| resolve(st, Path::new(r)).ok().flatten())
}

pub fn root_commit(root: &Path) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(root).args(["rev-list", "--max-parents=0", "HEAD"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let mut v: Vec<&str> = s.lines().collect();
    v.sort();
    v.first().map(|x| x.to_string())
}

pub struct InitOutcome {
    pub ident: Ident,
    pub created: bool,
    pub clone_hint: Vec<(String, String)>, // (project_id, root) with same root commit
}

/// Create (idempotently) checkout/worktree/project identity for `cwd`.
/// A new checkout of an already-known repository joins the existing project only via `link_to`.
pub fn init(st: &Store, cwd: &Path, project_name: Option<&str>, link_to: Option<&str>) -> Result<InitOutcome> {
    if let Some(id) = resolve(st, cwd)? {
        // A folder without git inside another folder-project: `men init` here means THIS folder. (Inside a
        // git repo the repo is the project, as with git itself.)
        let here = canon(cwd);
        if id.loc.git_dir.is_some() || id.loc.root == here {
            return Ok(InitOutcome { ident: id, created: false, clone_hint: vec![] });
        }
        return init_at(st, Location { root: here, git_dir: None, common_dir: None, head: None, branch: None }, project_name, link_to);
    }
    let loc = match locate(cwd) {
        Some(l) => l,
        None => Location { root: canon(cwd), git_dir: None, common_dir: None, head: None, branch: None },
    };
    init_at(st, loc, project_name, link_to)
}

fn init_at(st: &Store, loc: Location, project_name: Option<&str>, link_to: Option<&str>) -> Result<InitOutcome> {
    let now = now_iso();
    let (c_existing, w_existing) = read_ids(&loc);
    // ids already in the folder that this store has never seen (another store wrote them) are kept, so
    // stores sharing a folder agree on its ids and no store rewrites them under another
    let unknown = |table: &str, id: &Option<String>| -> Result<Option<String>> {
        Ok(match id {
            Some(x) if x.len() > 2 => {
                let seen = st.conn.query_row(&format!("SELECT 1 FROM {table} WHERE id=?"), [x], |_| Ok(())).optional()?.is_some();
                if seen { None } else { Some(x.clone()) }
            }
            _ => None,
        })
    };
    let keep_c = unknown("checkouts", &c_existing)?.filter(|x| x.starts_with("C-"));
    let keep_w = unknown("worktrees", &w_existing)?.filter(|x| x.starts_with("W-"));
    // Checkout: another worktree of the same clone may already have registered it.
    let checkout: Option<(String, String)> = match &c_existing {
        Some(c) => st.conn.query_row("SELECT id, project_id FROM checkouts WHERE id=?", [c], |r| Ok((r.get(0)?, r.get(1)?))).optional()?,
        None => None,
    };
    let rc = if loc.git_dir.is_some() { root_commit(&loc.root) } else { None };
    let mut clone_hint = vec![];
    let (checkout_id, project_id) = match checkout {
        Some(x) => x,
        None => {
            let project_id = match link_to {
                Some(p) => {
                    let pid: Option<String> = st.conn.query_row("SELECT id FROM projects WHERE id=? OR name=?", params![p, p], |r| r.get(0)).optional()?;
                    match pid {
                        Some(x) => x,
                        None => bail!("project '{p}' does not exist (men status --all for the list)"),
                    }
                }
                None => {
                    if let Some(rc) = &rc {
                        let mut s = st.conn.prepare("SELECT project_id, root FROM checkouts WHERE root_commit=?")?;
                        clone_hint = s.query_map([rc], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                    }
                    let pid = new_id("P");
                    let name = project_name
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| loc.root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or("project".into()));
                    st.conn.execute("INSERT INTO projects(id,name,created_at) VALUES(?,?,?)", params![pid, name, now])?;
                    pid
                }
            };
            let cid = keep_c.clone().unwrap_or_else(|| new_id("C"));
            st.conn.execute(
                "INSERT INTO checkouts(id,project_id,root,git_common_dir,kind,root_commit,created_at,last_seen) VALUES(?,?,?,?,?,?,?,?)",
                params![
                    cid,
                    project_id,
                    loc.root.to_string_lossy(),
                    loc.common_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
                    if loc.git_dir.is_some() { "git" } else { "plain" },
                    rc,
                    now,
                    now
                ],
            )?;
            (cid, project_id)
        }
    };
    let wid = keep_w.clone().unwrap_or_else(|| new_id("W"));
    st.conn.execute(
        "INSERT INTO worktrees(id,checkout_id,project_id,root,git_dir,created_at,last_seen) VALUES(?,?,?,?,?,?,?)",
        params![wid, checkout_id, project_id, loc.root.to_string_lossy(), loc.git_dir.as_ref().map(|p| p.to_string_lossy().to_string()), now, now],
    )?;
    match id_files(&loc) {
        (Some(cf), Some(wf)) => {
            write_id(&cf, &checkout_id)?;
            write_id(&wf, &wid)?;
        }
        _ => {
            fs::write(loc.root.join(".men-id"), format!("# MEN identity (do not copy between directories)\ncheckout={checkout_id}\nworktree={wid}\n"))?;
        }
    }
    clone_hint.retain(|(p, _)| p != &project_id);
    Ok(InitOutcome { ident: Ident { loc, project_id, checkout_id, worktree_id: wid }, created: true, clone_hint })
}

/// Re-read HEAD (cheap) for an identity.
pub fn refresh_head(id: &mut Ident) {
    if let (Some(g), Some(c)) = (&id.loc.git_dir, &id.loc.common_dir) {
        let (h, b) = read_head(g, c);
        id.loc.head = h;
        id.loc.branch = b;
    }
}

pub fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
    if out.status.success() { Some(String::from_utf8_lossy(&out.stdout).to_string()) } else { None }
}

pub fn short(h: &Option<String>) -> String {
    h.as_deref().map(|s| s[..s.len().min(8)].to_string()).unwrap_or_else(|| "∅".into())
}

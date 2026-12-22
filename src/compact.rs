//! `men compact`: give back space without losing history. What goes away carried no information (the same
//! "still ignored" row written by every scan of older versions) or can be rebuilt (index segments).
use anyhow::Result;
use serde_json::{Value, json};

use crate::store::Store;

/// Rows that repeat the previous state of an ignored file. The table is rewritten in one pass instead of
/// deleting row by row: on a slow disk hundreds of thousands of scattered deletes take hours.
pub fn repeated_excluded(st: &mut Store) -> Result<i64> {
    let count = |c: &rusqlite::Connection| -> Result<i64> { Ok(c.query_row("SELECT COUNT(*) FROM file_states NOT INDEXED", [], |r| r.get(0))?) };
    let before = count(&st.conn)?;
    let sql: String = st.conn.query_row("SELECT sql FROM sqlite_master WHERE type='table' AND name='file_states'", [], |r| r.get(0))?;
    let idx: Vec<String> = {
        let mut q = st.conn.prepare("SELECT sql FROM sqlite_master WHERE type='index' AND tbl_name='file_states' AND sql IS NOT NULL")?;
        let v = q.query_map([], |r| r.get(0))?.flatten().collect();
        v
    };
    let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TEMP TABLE repeated AS SELECT rid FROM
           (SELECT rowid AS rid, status, LAG(status) OVER (PARTITION BY worktree_id, path ORDER BY snap_seq) AS before FROM file_states NOT INDEXED)
         WHERE status='excluded' AND before='excluded';
         CREATE UNIQUE INDEX temp.repeated_rid ON repeated(rid);",
    )?;
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM repeated", [], |r| r.get(0))?;
    if n > 0 {
        tx.execute_batch("ALTER TABLE file_states RENAME TO file_states_old;")?;
        for i in ["fs_obj", "fs_snap", "fs_path"] {
            tx.execute_batch(&format!("DROP INDEX IF EXISTS {i};"))?;
        }
        tx.execute_batch(&format!("{sql};"))?;
        tx.execute_batch(
            "INSERT INTO file_states SELECT * FROM file_states_old NOT INDEXED WHERE rowid NOT IN (SELECT rid FROM repeated);
             DROP TABLE file_states_old;",
        )?;
        for i in &idx {
            tx.execute_batch(&format!("{i};"))?;
        }
        // the current state of such a file points at the row that is left
        tx.execute(
            "UPDATE current_files SET snap_seq=(SELECT MAX(f.snap_seq) FROM file_states f WHERE f.worktree_id=current_files.worktree_id AND f.path=current_files.path) WHERE status='excluded'",
            [],
        )?;
        let kept: i64 = tx.query_row("SELECT COUNT(*) FROM file_states", [], |r| r.get(0))?;
        if kept + n != before {
            anyhow::bail!("compact: {before} rows became {kept} + {n}; nothing was changed");
        }
    }
    tx.execute_batch("DROP TABLE temp.repeated;")?;
    tx.commit()?;
    Ok(n)
}

/// Checkpoints of earlier versions keep what was known then as plain JSON.
fn pack_beliefs(st: &mut Store) -> Result<usize> {
    let mut n = 0;
    loop {
        let rows: Vec<(i64, String)> = {
            let mut s = st.conn.prepare("SELECT rowid, beliefs FROM checkpoints WHERE typeof(beliefs)='text' AND length(beliefs)>200 LIMIT 500")?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?
        };
        if rows.is_empty() {
            return Ok(n);
        }
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (id, b) in &rows {
            let packed = crate::knowledge::pack(b);
            anyhow::ensure!(crate::knowledge::unpack(&packed).as_deref() == Some(b.as_str()), "checkpoint {id} did not survive packing; left as it was");
            tx.execute("UPDATE checkpoints SET beliefs=? WHERE rowid=? AND beliefs=?", rusqlite::params![packed, id, b])?;
            n += 1;
        }
        tx.commit()?;
    }
}

fn size(st: &Store) -> i64 {
    st.conn.query_row("SELECT page_count*page_size FROM pragma_page_count(), pragma_page_size()", [], |r| r.get(0)).unwrap_or(0)
}

pub fn run(st: &mut Store) -> Result<Value> {
    let before = size(st);
    let t0 = std::time::Instant::now();
    let step = |what: &str| eprintln!("{:>5.0} s  {what}", t0.elapsed().as_secs_f64());
    let rows = repeated_excluded(st)?;
    step("repeated rows removed");
    let packed = pack_beliefs(st)?;
    step("checkpoints packed");
    for t in ["fts_code", "fts_tri", "fts_mem", "fts_sym"] {
        // merges segments and drops the leftovers of deleted rows
        let _ = st.conn.execute(&format!("INSERT INTO {t}({t}) VALUES('optimize')"), []);
    }
    step("indexes merged");
    // (the copy VACUUM makes goes to a temporary file, not into memory)
    st.conn.execute_batch("PRAGMA temp_store=FILE; PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA temp_store=MEMORY; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA analysis_limit=1000; ANALYZE;")?;
    step("file rewritten");
    let ok: String = st.conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    Ok(json!({"bytes_before": before, "bytes_after": size(st), "repeated_rows_removed": rows, "checkpoints_packed": packed, "check": ok}))
}

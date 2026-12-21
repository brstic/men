//! `men compact`: give back space without losing history. What goes away carried no information (the same
//! "still ignored" row written by every scan of older versions) or can be rebuilt (index segments).
use anyhow::Result;
use serde_json::{Value, json};

use crate::store::Store;

/// Rows that repeat the previous state of an ignored file. `limit` paths per call (0 = all).
pub fn repeated_excluded(st: &mut Store, limit: usize) -> Result<usize> {
    let paths: Vec<(String, String)> = {
        let lim = if limit == 0 { -1 } else { limit as i64 };
        let mut q = st.conn.prepare("SELECT worktree_id, path FROM file_states WHERE status='excluded' GROUP BY worktree_id, path HAVING COUNT(*)>1 LIMIT ?")?;
        let v = q.query_map([lim], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        v
    };
    let mut gone = 0;
    for ch in paths.chunks(100) {
        let tx = st.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (wt, p) in ch {
            let n = tx.prepare_cached(
                "DELETE FROM file_states WHERE worktree_id=?1 AND path=?2 AND snap_seq IN (SELECT snap_seq FROM
                   (SELECT snap_seq, status, LAG(status) OVER (ORDER BY snap_seq) AS before FROM file_states WHERE worktree_id=?1 AND path=?2)
                 WHERE status='excluded' AND before='excluded')",
            )?
            .execute([wt, p])?;
            if n > 0 {
                // the current state points at the row that is left
                tx.prepare_cached(
                    "UPDATE current_files SET snap_seq=(SELECT MAX(snap_seq) FROM file_states WHERE worktree_id=?1 AND path=?2) WHERE worktree_id=?1 AND path=?2 AND status='excluded'",
                )?
                .execute([wt, p])?;
            }
            gone += n;
        }
        tx.commit()?;
        // leave room for hooks of running sessions
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Ok(gone)
}

fn size(st: &Store) -> i64 {
    st.conn.query_row("SELECT page_count*page_size FROM pragma_page_count(), pragma_page_size()", [], |r| r.get(0)).unwrap_or(0)
}

pub fn run(st: &mut Store) -> Result<Value> {
    let before = size(st);
    let rows = repeated_excluded(st, 0)?;
    for t in ["fts_code", "fts_tri", "fts_mem", "fts_sym"] {
        // merges segments and drops the leftovers of deleted rows
        let _ = st.conn.execute(&format!("INSERT INTO {t}({t}) VALUES('optimize')"), []);
    }
    st.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA analysis_limit=1000; ANALYZE;")?;
    let ok: String = st.conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    Ok(json!({"bytes_before": before, "bytes_after": size(st), "repeated_rows_removed": rows, "check": ok}))
}

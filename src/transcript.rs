//! Optional transcript import. The Claude Code transcript JSONL format is NOT documented
//! (docs: "internal, changes between versions"), so this is a versioned, defensive adapter:
//! only user/assistant text messages; offset + inode tracking; partial lines and rotation safe.
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::handoff::SENTINEL;
use crate::ident::Ident;
use crate::journal::{NewEvent, append};
use crate::store::Store;
use crate::util::{now_iso, sha256_hex, trunc};

pub const ADAPTER: &str = "claude-jsonl-v1";

fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str().map(|s| s.to_string())).collect();
            if parts.is_empty() { None } else { Some(parts.join("\n")) }
        }
        _ => None,
    }
}

pub fn import(st: &mut Store, id: &Ident, path: &Path) -> Result<Value> {
    let meta = fs::metadata(path)?;
    let key = fs::canonicalize(path)?.to_string_lossy().to_string();
    let prev: Option<(i64, i64)> = st.conn.query_row("SELECT ino, offset FROM transcript_offsets WHERE path=?", [&key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let mut offset = match prev {
        Some((ino, off)) if ino == meta.ino() as i64 && off as u64 <= meta.len() => off as u64,
        Some(_) => 0, // rotated or truncated: restart; idempotency keys prevent duplicates
        None => 0,
    };
    let mut f = fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let complete = match buf.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None => 0,
    };
    let (mut users, mut assistants, mut skipped, mut unknown, mut lines) = (0, 0, 0, 0, 0);
    for line in String::from_utf8_lossy(&buf[..complete]).lines() {
        lines += 1;
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            unknown += 1;
            continue;
        };
        let ty = v["type"].as_str().unwrap_or("");
        let msg = &v["message"];
        if !(ty == "user" || ty == "assistant") || !msg.is_object() {
            skipped += 1;
            continue;
        }
        let Some(text) = text_of(&msg["content"]) else {
            skipped += 1; // tool_use / tool_result blocks: covered by hooks
            continue;
        };
        if text.contains(SENTINEL) || text.trim().is_empty() || (ty == "user" && crate::util::is_synthetic_prompt(&text)) {
            skipped += 1; // never re-remember injected context
            continue;
        }
        let uid = v["uuid"].as_str().map(|s| s.to_string()).unwrap_or_else(|| sha256_hex(line.as_bytes()));
        let kind = if ty == "user" { "user_prompt" } else { "assistant_message" };
        let mut ev = NewEvent::new(kind, &format!("import:{ADAPTER}"), if ty == "user" { "user" } else { "model" }, format!("tx:{uid}"));
        ev.project_id = Some(id.project_id.clone());
        ev.worktree_id = Some(id.worktree_id.clone());
        ev.session_id = v["sessionId"].as_str().map(|s| s.to_string());
        if let Some(ts) = v["timestamp"].as_str().and_then(crate::util::parse_iso) {
            ev.observed_ms = ts;
        }
        ev.summary = trunc(&text, 4000);
        ev.payload = json!({"adapter": ADAPTER, "transcript": key, "uuid": uid});
        let a = append(st, &mut ev)?;
        if !a.duplicate {
            if ty == "user" { users += 1 } else { assistants += 1 }
        }
    }
    offset += complete as u64;
    st.conn.execute(
        "INSERT INTO transcript_offsets(path,ino,offset,adapter,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(path) DO UPDATE SET ino=excluded.ino, offset=excluded.offset, adapter=excluded.adapter, updated_at=excluded.updated_at",
        params![key, meta.ino() as i64, offset as i64, ADAPTER, now_iso()],
    )?;
    let supported = lines == 0 || unknown * 5 < lines.max(1);
    Ok(json!({"adapter": ADAPTER, "lines": lines, "imported_user": users, "imported_assistant": assistants, "skipped": skipped, "unparseable": unknown,
        "partial_tail_bytes": buf.len() - complete, "offset": offset, "supported": supported,
        "warning": if supported { None } else { Some("the transcript format looks unsupported by this adapter; the import is partial") }}))
}

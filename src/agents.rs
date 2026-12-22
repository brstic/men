//! Other coding agents: their hook events are translated into the one form the rest of MEN understands
//! (Claude Code's), and MEN's answer back into theirs. One recording path, one set of guards.
//! Formats as documented by each vendor in December 2026; Codex was tried live, Gemini CLI and Cursor
//! follow the documentation only (see docs/INTEGRATION.md).
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::integrate::{MARK, Plan};

pub const AGENTS: [&str; 3] = ["codex", "gemini", "cursor"];

/// (their event, ours, matcher, timeout in seconds)
type Row = (&'static str, &'static str, Option<&'static str>, u64);

const CODEX: &[Row] = &[
    ("SessionStart", "SessionStart", None, 15),
    ("UserPromptSubmit", "UserPromptSubmit", None, 15),
    ("PreToolUse", "PreToolUse", Some("Bash|apply_patch"), 10),
    ("PostToolUse", "PostToolUse", Some("*"), 10),
    ("Stop", "Stop", None, 10),
    ("SubagentStop", "SubagentStop", None, 10),
    ("PreCompact", "PreCompact", None, 10),
    ("SessionEnd", "SessionEnd", None, 3),
];
const GEMINI: &[Row] = &[
    ("SessionStart", "SessionStart", None, 15),
    ("BeforeAgent", "UserPromptSubmit", None, 15),
    ("BeforeTool", "PreToolUse", Some("run_shell_command|write_file|replace"), 10),
    ("AfterTool", "PostToolUse", Some("*"), 10),
    ("AfterAgent", "Stop", None, 10),
    ("PreCompress", "PreCompact", None, 10),
    ("SessionEnd", "SessionEnd", None, 5),
];
const CURSOR: &[Row] = &[
    ("sessionStart", "SessionStart", None, 15),
    ("beforeSubmitPrompt", "UserPromptSubmit", None, 15),
    ("preToolUse", "PreToolUse", Some("Shell|Write|Delete"), 10),
    ("postToolUse", "PostToolUse", Some("*"), 10),
    ("postToolUseFailure", "PostToolUseFailure", Some("*"), 10),
    ("afterAgentResponse", "Stop", None, 10),
    ("preCompact", "PreCompact", None, 10),
    ("sessionEnd", "SessionEnd", None, 5),
];

fn rows(agent: &str) -> &'static [Row] {
    match agent {
        "codex" => CODEX,
        "gemini" => GEMINI,
        "cursor" => CURSOR,
        _ => &[],
    }
}

/// Files named in a Codex patch (`*** Update File: src/a.rs`).
fn patch_files(p: &str) -> Vec<String> {
    p.lines()
        .filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "].iter().find_map(|m| l.strip_prefix(m)))
        .map(|f| f.trim().to_string())
        .collect()
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => {
            for k in ["output", "stdout", "llmContent", "content", "text", "returnDisplay", "error"] {
                match &v[k] {
                    Value::String(s) if !s.is_empty() => return s.clone(),
                    Value::Array(a) => return a.iter().map(text_of).collect::<Vec<_>>().join("\n"),
                    Value::Object(_) => return text_of(&v[k]),
                    _ => {}
                }
            }
            v.to_string()
        }
    }
}

/// Exit code of a shell call: a field where there is one, else the line the agent shows to its model.
fn exit_code(resp: &Value, text: &str) -> Option<i64> {
    for p in ["/exit_code", "/exitCode", "/metadata/exit_code"] {
        if let Some(n) = resp.pointer(p).and_then(|x| x.as_i64()) {
            return Some(n);
        }
    }
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| regex::Regex::new(r"(?im)^(?:exit code|process exited with code|command exited with code)[: ]+(-?\d+)").unwrap());
    // only the header the agent writes, not something the command printed further down
    let head: String = text.lines().take(6).collect::<Vec<_>>().join("\n");
    r.captures(&head).and_then(|c| c[1].parse().ok())
}

/// Codex sends the output of a shell command without its exit code; the code is in the session record
/// it names (`transcript_path`), under the same id. Only the end of that file is read.
fn codex_exit(path: &str, id: &str) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    for wait in [0u64, 10, 30, 60] {
        std::thread::sleep(std::time::Duration::from_millis(wait));
        let mut f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(512 * 1024))).ok()?;
        let mut b = vec![];
        f.read_to_end(&mut b).ok()?;
        for l in String::from_utf8_lossy(&b).lines().rev().filter(|l| l.contains(id) && l.contains("exit_code")) {
            let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
            if v["payload"]["item"]["id"] == id {
                if let Some(c) = v["payload"]["item"]["exit_code"].as_i64() {
                    return Some(c);
                }
            }
        }
    }
    None
}

/// Their event → (our event, our input). None: nothing to record.
pub fn inward(agent: &str, event: &str, inp: &Value) -> Option<(String, Value)> {
    let row = rows(agent).iter().find(|r| r.0 == event)?;
    let mut ev = row.1.to_string();
    let s = |k: &str| inp[k].as_str().map(String::from);
    // only what is needed is copied (Cursor, for one, sends the user's e-mail address along)
    let sid = s("session_id").or_else(|| s("conversation_id"))?;
    let cwd = s("cwd").filter(|c| !c.is_empty()).or_else(|| inp["workspace_roots"][0].as_str().map(String::from));
    let mut o = json!({"session_id": sid, "hook_event_name": ev, "agent": agent, "cwd": cwd, "model": inp.get("model")});
    match ev.as_str() {
        "SessionStart" => o["source"] = json!(s("source").unwrap_or_else(|| "startup".into())),
        "UserPromptSubmit" => o["prompt"] = json!(s("prompt").unwrap_or_default()),
        "Stop" | "SubagentStop" => o["last_assistant_message"] = json!(s("last_assistant_message").or_else(|| s("prompt_response")).or_else(|| s("text")).or_else(|| s("response")).unwrap_or_default()),
        "PreCompact" => o["trigger"] = json!(s("trigger").unwrap_or_else(|| "auto".into())),
        "SessionEnd" => o["reason"] = json!(s("reason").unwrap_or_else(|| "other".into())),
        _ => {
            let theirs = s("tool_name").unwrap_or_default();
            let ti = match &inp["tool_input"] {
                // Cursor: some payloads carry the input as a JSON string
                Value::String(t) => serde_json::from_str(t).unwrap_or_else(|_| json!({"command": t})),
                v => v.clone(),
            };
            let (name, mut input) = match theirs.as_str() {
                "Bash" | "shell" | "exec_command" | "run_shell_command" | "Shell" => ("Bash".to_string(), json!({"command": match &ti["command"] {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "),
                    v => v.as_str().unwrap_or("").to_string(),
                }})),
                "apply_patch" => {
                    let p = ["command", "patch", "input"].iter().find_map(|k| ti[*k].as_str()).unwrap_or("").to_string();
                    ("Edit".into(), json!({"paths": patch_files(&p)}))
                }
                "write_file" | "Write" => ("Write".into(), ti.clone()),
                "replace" | "edit_file" => ("Edit".into(), ti.clone()),
                "read_file" | "Read" => ("Read".into(), ti.clone()),
                t => (t.to_string(), ti.clone()),
            };
            if ev != "PreToolUse" && name != "Bash" {
                // what was written, only for the check against earlier decisions (it is not recorded)
                let t: Vec<&str> = if theirs == "apply_patch" {
                    ["command", "patch", "input"].iter().find_map(|k| ti[*k].as_str()).into_iter().flat_map(|p| p.lines()).filter_map(|l| l.strip_prefix('+')).collect()
                } else {
                    ["content", "contents", "new_string"].iter().filter_map(|k| ti[*k].as_str()).collect()
                };
                if !t.is_empty() && matches!(name.as_str(), "Edit" | "Write") {
                    o["change"] = json!(t.join("\n"));
                }
            }
            if name != "Bash" {
                // contents of files do not belong in the journal, only their paths
                for k in ["content", "contents", "old_string", "new_string", "patch"] {
                    if let Some(m) = input.as_object_mut() {
                        m.remove(k);
                    }
                }
            }
            o["tool_name"] = json!(name);
            o["tool_input"] = input;
            if let Some(t) = s("tool_use_id") {
                o["tool_use_id"] = json!(t);
            }
            if ev != "PreToolUse" {
                let resp = match (&inp["tool_response"], &inp["tool_output"]) {
                    (Value::Null, Value::String(t)) => serde_json::from_str(t).unwrap_or_else(|_| json!(t)),
                    (Value::Null, v) => v.clone(),
                    (v, _) => v.clone(),
                };
                let text = text_of(&resp);
                let mut code = exit_code(&resp, &text);
                if agent == "codex" && o["tool_name"] == "Bash" {
                    // the text is the command's own output: an "exit code" line in it proves nothing
                    code = s("transcript_path").zip(s("tool_use_id")).and_then(|(p, t)| codex_exit(&p, &t));
                    if code.is_none() {
                        o["exit_unknown"] = json!(true);
                    }
                }
                let failed = ev == "PostToolUseFailure" || code.map(|c| c != 0).unwrap_or(false) || resp.get("error").map(|e| !e.is_null() && e != "").unwrap_or(false);
                if failed {
                    ev = "PostToolUseFailure".into();
                    let msg = s("error_message").or_else(|| s("error")).unwrap_or(text);
                    o["error"] = json!(match code {
                        Some(c) => format!("Exit code {c}\n{msg}"),
                        None => msg,
                    });
                } else if o["tool_name"] == "Bash" {
                    o["tool_response"] = json!({"stdout": text, "stderr": "", "interrupted": false});
                } else {
                    o["tool_response"] = json!({"success": true});
                }
                o["hook_event_name"] = json!(ev);
            }
        }
    }
    Some((ev, o))
}

fn pending(home: &Path, sid: &str) -> PathBuf {
    home.join("tmp").join(format!("ctx-{}.txt", &crate::util::sha256_hex(sid.as_bytes())[..24]))
}

/// Our answer → theirs. `sid` is used for agents that take no context with the prompt itself.
pub fn outward(agent: &str, event: &str, home: &Path, sid: &str, out: String) -> String {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let h = &v["hookSpecificOutput"];
    let ctx = h["additionalContext"].as_str().map(String::from).or_else(|| (v.is_null() && !out.trim().is_empty()).then(|| out.clone()));
    let denied = h["permissionDecision"] == "deny";
    let reason = h["permissionDecisionReason"].as_str().unwrap_or("");
    let msg = v["systemMessage"].as_str();
    match agent {
        "codex" => {
            if denied || ctx.is_none() {
                return out;
            }
            // Codex knows no failure event: the answer goes to the event it asked about
            json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": ctx}}).to_string()
        }
        "gemini" => {
            if denied {
                return json!({"decision": "deny", "reason": reason}).to_string();
            }
            match (ctx, msg) {
                (Some(c), _) => json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": c}}).to_string(),
                (None, Some(m)) => json!({"systemMessage": m}).to_string(),
                _ => String::new(),
            }
        }
        "cursor" => {
            if denied {
                return json!({"permission": "deny", "agent_message": reason, "user_message": reason}).to_string();
            }
            match event {
                // no context can be added to a prompt: it waits for the first tool result of the turn
                "beforeSubmitPrompt" => {
                    let p = pending(home, sid);
                    match &ctx {
                        Some(c) => drop(std::fs::write(p, c)),
                        None => drop(std::fs::remove_file(p)),
                    }
                    json!({"continue": true}).to_string()
                }
                "sessionStart" | "postToolUse" | "postToolUseFailure" => {
                    let p = pending(home, sid);
                    let mut c = ctx.unwrap_or_default();
                    if event != "sessionStart" {
                        if let Ok(w) = std::fs::read_to_string(&p) {
                            let _ = std::fs::remove_file(&p);
                            c = if c.is_empty() { w } else { format!("{w}\n{c}") };
                        }
                    }
                    if c.is_empty() { String::new() } else { json!({"additional_context": c}).to_string() }
                }
                _ => String::new(),
            }
        }
        _ => out,
    }
}

// ---------------------------------------------------------------- registration

fn dir(agent: &str) -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME")?);
    Ok(match agent {
        "codex" => std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex")),
        "gemini" => home.join(".gemini"),
        "cursor" => home.join(".cursor"),
        a => bail!("unknown agent: {a} (claude, {})", AGENTS.join(", ")),
    })
}

fn read(p: &Path) -> Result<(Value, String)> {
    match std::fs::read_to_string(p) {
        Ok(s) if s.trim().is_empty() => Ok((json!({}), s)),
        Ok(s) => match serde_json::from_str::<Value>(&s) {
            Ok(v) if v.is_object() => Ok((v, s)),
            _ => bail!("{} is not plain JSON — leaving it unchanged", p.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((json!({}), String::new())),
        Err(e) => bail!("{}: {e}", p.display()),
    }
}

fn is_ours(h: &Value) -> bool {
    h["command"].as_str().map(|c| c.contains(MARK)).unwrap_or(false)
}

/// Remove MEN's hooks, whatever nesting the agent uses; everything else stays as it was.
fn strip(v: &mut Value) {
    let Some(hooks) = v.get_mut("hooks").and_then(|h| h.as_object_mut()) else { return };
    let mut emptied = vec![];
    for (ev, groups) in hooks.iter_mut() {
        let Some(a) = groups.as_array_mut() else { continue };
        let n = a.len();
        a.retain_mut(|g| {
            if is_ours(g) {
                return false;
            }
            if let Some(hs) = g.get_mut("hooks").and_then(|x| x.as_array_mut()) {
                let k = hs.len();
                hs.retain(|h| !is_ours(h));
                return !(hs.is_empty() && k > 0);
            }
            true
        });
        if a.is_empty() && n > 0 {
            emptied.push(ev.clone());
        }
    }
    for e in emptied {
        hooks.remove(&e);
    }
    if hooks.is_empty() {
        v.as_object_mut().unwrap().remove("hooks");
    }
}

fn pretty(v: &Value, old: &str) -> String {
    if v.as_object().map(|o| o.is_empty()).unwrap_or(true) && old.is_empty() { String::new() } else { format!("{}\n", serde_json::to_string_pretty(v).unwrap_or_default()) }
}

pub fn plan(agent: &str, exe: &str, install: bool) -> Result<Plan> {
    plan_in(agent, &dir(agent)?, exe, install)
}

pub fn plan_in(agent: &str, d: &Path, exe: &str, install: bool) -> Result<Plan> {
    let mut files = vec![];
    let hooks_p = d.join(if agent == "gemini" { "settings.json" } else { "hooks.json" });
    let (mut v, old) = read(&hooks_p)?;
    strip(&mut v);
    if agent == "gemini" {
        // settings.json holds both the hooks and the MCP servers
        mcp_entry(&mut v, exe, install)?;
    }
    if install {
        let all = v.as_object_mut().unwrap().entry("hooks").or_insert(json!({}));
        let Some(all) = all.as_object_mut() else { bail!("\"hooks\" in {} is not an object — leaving it unchanged", hooks_p.display()) };
        for (ev, _, matcher, secs) in rows(agent) {
            let cmd = format!("{} hook {ev} --agent {agent} --global {MARK}", crate::integrate::shell_quote(exe));
            let list = all.entry(ev.to_string()).or_insert(json!([]));
            if !list.is_array() {
                bail!("\"hooks.{ev}\" is not a list — leaving {} unchanged", hooks_p.display());
            }
            let mut e = match agent {
                "cursor" => json!({"command": cmd, "timeout": secs}),
                "gemini" => json!({"hooks": [{"name": "men", "type": "command", "command": cmd, "timeout": secs * 1000}]}),
                _ => json!({"hooks": [{"type": "command", "command": cmd, "timeout": secs}]}),
            };
            if let Some(m) = matcher {
                e["matcher"] = json!(m);
            }
            list.as_array_mut().unwrap().push(e);
        }
        if agent == "cursor" && v.get("version").is_none() {
            v["version"] = json!(1);
        }
    } else if agent == "cursor" && v.as_object().map(|o| o.len() == 1 && o.contains_key("version")).unwrap_or(false) {
        v = json!({});
    }
    let new = if v.as_object().map(|o| o.is_empty()).unwrap_or(false) && agent != "gemini" { String::new() } else { pretty(&v, &old) };
    files.push((hooks_p, old, new));
    if agent == "cursor" {
        let p = d.join("mcp.json");
        let (mut v, old) = read(&p)?;
        mcp_entry(&mut v, exe, install)?;
        let new = if v.as_object().unwrap().is_empty() { String::new() } else { pretty(&v, &old) };
        files.push((p, old, new));
    }
    // the short guide for the model, in the agent's own global instructions file (Cursor has none on disk)
    if let Some(f) = match agent {
        "codex" => Some("AGENTS.md"),
        "gemini" => Some("GEMINI.md"),
        _ => None,
    } {
        let p = d.join(f);
        let old = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => bail!("cannot read {} ({e}) — nothing was changed", p.display()),
        };
        let new = crate::integrate::guide(&old, install);
        files.push((p, old, new));
    }
    Ok(Plan { files })
}

fn mcp_entry(v: &mut Value, exe: &str, install: bool) -> Result<()> {
    let o = v.as_object_mut().unwrap();
    let ours = |e: &Value| e["args"].as_array().map(|a| a.iter().any(|x| x == MARK)).unwrap_or(false);
    if let Some(e) = o.get("mcpServers").and_then(|m| m.get("men")) {
        if !ours(e) {
            bail!("an MCP server 'men' that is not MEN's is already configured — leaving it alone");
        }
    }
    if install {
        let m = o.entry("mcpServers").or_insert(json!({}));
        let Some(m) = m.as_object_mut() else { bail!("\"mcpServers\" is not an object — leaving it unchanged") };
        m.insert("men".into(), json!({"command": exe, "args": ["mcp", MARK]}));
    } else if let Some(m) = o.get_mut("mcpServers").and_then(|m| m.as_object_mut()) {
        m.remove("men");
        if m.is_empty() {
            o.remove("mcpServers");
        }
    }
    Ok(())
}

/// Codex owns ~/.codex/config.toml: its own command registers the MCP server.
pub fn codex_mcp(exe: &str, install: bool) -> Result<String> {
    let run = |a: &[&str]| std::process::Command::new("codex").args(a).output();
    let get = run(&["mcp", "get", "men"]).map_err(|e| anyhow::anyhow!("running `codex` (is it on PATH?): {e}"))?;
    let exists = get.status.success();
    if exists && !String::from_utf8_lossy(&get.stdout).contains(MARK) {
        bail!("Codex already has an MCP server 'men' that is not MEN's — leaving it alone");
    }
    if exists {
        run(&["mcp", "remove", "men"])?;
    }
    if !install {
        return Ok("MCP server 'men' removed from Codex".into());
    }
    let o = run(&["mcp", "add", "men", "--", exe, "mcp", MARK])?;
    if !o.status.success() {
        bail!("codex mcp add: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok("MCP server 'men' registered in Codex".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_shell_patch_and_failure() {
        let base = json!({"session_id": "c1", "cwd": "/r", "tool_use_id": "t", "tool_name": "Bash", "tool_input": {"command": "cargo test"}});
        let mut a = base.clone();
        let f = std::env::temp_dir().join(format!("men-codex-{}.jsonl", crate::util::rand_u64()));
        let line = |id: &str, c: i64| json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "id": id, "exit_code": c}}}).to_string();
        std::fs::write(&f, format!("{}\n{}\n", line("t", 101), line("t2", 0))).unwrap();
        a["transcript_path"] = json!(f);
        a["tool_response"] = json!("boom");
        let (ev, o) = inward("codex", "PostToolUse", &a).unwrap();
        assert_eq!((ev.as_str(), o["tool_name"].as_str()), ("PostToolUseFailure", Some("Bash")));
        assert!(o["error"].as_str().unwrap().starts_with("Exit code 101\n"));
        a["tool_use_id"] = json!("t2");
        a["tool_response"] = json!("Exit code: 7");
        assert_eq!(inward("codex", "PostToolUse", &a).unwrap().0, "PostToolUse");
        // no record of the code: said so, not guessed
        a["tool_use_id"] = json!("t3");
        assert_eq!(inward("codex", "PostToolUse", &a).unwrap().1["exit_unknown"], json!(true));
        let _ = std::fs::remove_file(&f);
        let p = json!({"session_id": "c1", "cwd": "/r", "tool_name": "apply_patch", "tool_input": {"command": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** Add File: b.txt\n+z\n*** End Patch"}});
        let (_, o) = inward("codex", "PreToolUse", &p).unwrap();
        assert_eq!(o["tool_input"], json!({"paths": ["src/a.rs", "b.txt"]}));
        let ours = json!({"hookSpecificOutput": {"hookEventName": "PostToolUseFailure", "additionalContext": "x"}}).to_string();
        assert!(outward("codex", "PostToolUse", Path::new("/"), "c1", ours).contains("\"hookEventName\":\"PostToolUse\""));
    }

    #[test]
    fn gemini_and_cursor_shapes() {
        let (ev, o) = inward("gemini", "BeforeAgent", &json!({"session_id": "g", "cwd": "/r", "prompt": "hi"})).unwrap();
        assert_eq!((ev.as_str(), o["prompt"].as_str()), ("UserPromptSubmit", Some("hi")));
        let (ev, o) = inward("gemini", "AfterTool", &json!({"session_id": "g", "cwd": "/r", "tool_name": "run_shell_command", "tool_input": {"command": "ls"}, "tool_response": {"llmContent": "Output: a\nExit Code: 2"}})).unwrap();
        assert_eq!((ev.as_str(), o["tool_name"].as_str()), ("PostToolUseFailure", Some("Bash")));
        let deny = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "no"}}).to_string();
        assert_eq!(serde_json::from_str::<Value>(&outward("gemini", "BeforeTool", Path::new("/"), "g", deny.clone())).unwrap(), json!({"decision": "deny", "reason": "no"}));
        assert!(outward("cursor", "preToolUse", Path::new("/"), "g", deny).contains("\"permission\":\"deny\""));
        let c = json!({"conversation_id": "k", "workspace_roots": ["/w"], "user_email": "a@b.c", "tool_name": "Shell", "tool_input": {"command": "ls"}, "tool_output": "{\"output\":\"x\",\"exitCode\":0}"});
        let (ev, o) = inward("cursor", "postToolUse", &c).unwrap();
        assert_eq!((ev.as_str(), o["cwd"].as_str(), o["session_id"].as_str()), ("PostToolUse", Some("/w"), Some("k")));
        assert!(!o.to_string().contains("a@b.c"));
    }
}

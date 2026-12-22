//! Semantic layer: local static embeddings (Model2Vec, `potion-multilingual-128M`: distilled from
//! bge-m3, 101 languages incl. Serbian), int8 vectors in SQLite, and a resident encoder.
//!
//! Loading the model takes ~1 s warm (13 s cold from an external disk) and ~600 MB of RAM, so
//! short-lived processes (hooks, drain, MCP) never load it: they ask the resident encoder over a
//! unix socket (`<home>/locks/embed.sock`, served by `men ui`). When nothing answers within a few
//! milliseconds, search simply stays lexical. Long-lived or interactive processes (UI, `men search`,
//! eval, `men reindex --vectors`) may load the model themselves.
//! Without a model directory MEN behaves exactly as before (lexical only).
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::store::Store;
use crate::util::now_ms;

pub const MODEL_NAME: &str = "potion-multilingual-128M";

/// Below this cosine a vector neighbour is unrelated noise (measured on the eval sets).
pub const SEM_FLOOR: f32 = 0.20;
/// At or above this cosine a neighbour counts as a full semantic match.
pub const SEM_FULL: f32 = 0.50;
/// The same two points for multilingual-e5 (measured on the eval sets, see BENCHMARKS).
pub const E5_FLOOR: f32 = 0.82;
pub const E5_FULL: f32 = 0.88;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// only the resident encoder (hooks, MCP, drain)
    Remote,
    /// resident encoder, else load in-process (CLI search, eval, reindex)
    RemoteThenLocal,
    /// in-process only (the resident encoder itself)
    Local,
}

static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Process-wide encoder policy (default: resident encoder only).
pub fn set_mode(m: Mode) {
    MODE.store(match m { Mode::Remote => 0, Mode::RemoteThenLocal => 1, Mode::Local => 2 }, std::sync::atomic::Ordering::Relaxed);
}

pub fn mode() -> Mode {
    match MODE.load(std::sync::atomic::Ordering::Relaxed) { 1 => Mode::RemoteThenLocal, 2 => Mode::Local, _ => Mode::Remote }
}

/// The model a models directory uses: the name in `<models>/ACTIVE`, else the default static model.
fn active_name(models: &Path) -> String {
    std::fs::read_to_string(models.join("ACTIVE")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && !s.contains('/')).unwrap_or_else(|| MODEL_NAME.to_string())
}

pub fn model_dir(home: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("MEN_EMBED_MODEL") {
        return PathBuf::from(p);
    }
    // the store's own copy, else the installation's shared models directory (tests use fresh homes)
    let own = home.join("models").join(active_name(&home.join("models")));
    if own.join("model.safetensors").exists() {
        return own;
    }
    if let Ok(h) = std::fs::read_to_string(crate::store::pointer_file()) {
        let models = PathBuf::from(h.trim()).join("models");
        let p = models.join(active_name(&models));
        if p.join("model.safetensors").exists() {
            return p;
        }
    }
    own
}

/// A transformer (BERT-family) model rather than a static one.
fn is_transformer(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("config.json")).ok().and_then(|c| serde_json::from_str::<Value>(&c).ok()).map(|c| c["model_type"] == "bert" || c["model_type"] == "xlm-roberta").unwrap_or(false)
}

/// E5 models expect "query: " / "passage: " in front of the text.
fn e5(home: &Path) -> bool {
    model_dir(home).file_name().map(|n| n.to_string_lossy().contains("e5")).unwrap_or(false)
}

pub fn doc_prefix(home: &Path) -> &'static str {
    if e5(home) { "passage: " } else { "" }
}

/// Cosine calibration of the active model: (noise floor, full match). Static Model2Vec vectors spread
/// widely (0.20 / 0.50); a contrastively trained transformer puts unrelated text near 0.7.
static CALIB: OnceLock<(f32, f32)> = OnceLock::new();

fn calib() -> (f32, f32) {
    // MEN_SEM_CALIB="floor,full": calibration experiments only
    if let Some((a, b)) = std::env::var("MEN_SEM_CALIB").ok().and_then(|v| v.split_once(',').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))) {
        return (a, b);
    }
    CALIB.get().copied().unwrap_or((SEM_FLOOR, SEM_FULL))
}

pub fn sem_floor() -> f32 {
    calib().0
}

/// Model identity stored with each vector: vectors of another model version are re-embedded.
pub fn model_id(home: &Path) -> Option<String> {
    let d = model_dir(home);
    if !d.join("model.safetensors").exists() || !d.join("tokenizer.json").exists() {
        return None;
    }
    let rev = std::fs::read_to_string(d.join("REVISION")).unwrap_or_default();
    let name = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| MODEL_NAME.into());
    let _ = CALIB.set(if is_transformer(&d) { (E5_FLOOR, E5_FULL) } else { (SEM_FLOOR, SEM_FULL) });
    Some(format!("{name}@{}", rev.trim().get(..7).unwrap_or("local")))
}

pub fn installed(home: &Path) -> bool {
    std::env::var("MEN_SEMANTIC").map(|v| v != "0").unwrap_or(true) && model_id(home).is_some()
}

/// A loaded encoder: the static Model2Vec model or a BERT-family transformer (candle, CPU).
pub enum Encoder {
    Static(model2vec_rs::model::StaticModel),
    Bert { model: candle_transformers::models::bert::BertModel, tok: tokenizers::Tokenizer, dev: candle_core::Device },
}

impl Encoder {
    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        match self {
            Encoder::Static(m) => Ok(m.encode(texts)),
            Encoder::Bert { model, tok, dev } => {
                use candle_core::{DType, Tensor};
                let mut out = Vec::with_capacity(texts.len());
                for chunk in texts.chunks(32) {
                    let enc = tok.encode_batch(chunk.to_vec(), true).map_err(|e| anyhow::anyhow!("{e}"))?;
                    let len = enc.iter().map(|e| e.get_ids().len()).max().unwrap_or(1).min(256);
                    let (mut ids, mut mask) = (vec![], vec![]);
                    for e in &enc {
                        let (i, m) = (e.get_ids(), e.get_attention_mask());
                        for k in 0..len {
                            ids.push(*i.get(k).unwrap_or(&1));
                            mask.push(*m.get(k).unwrap_or(&0));
                        }
                    }
                    let b = enc.len();
                    let ids = Tensor::from_vec(ids, (b, len), dev)?;
                    let mask = Tensor::from_vec(mask, (b, len), dev)?;
                    let types = ids.zeros_like()?;
                    let h = model.forward(&ids, &types, Some(&mask))?; // (b, len, dim)
                    // mean over real tokens, then unit length
                    let m = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
                    let sum = h.broadcast_mul(&m)?.sum(1)?;
                    let n = m.sum(1)?.clamp(1e-9, f64::MAX)?;
                    let mean = sum.broadcast_div(&n)?;
                    let norm = mean.sqr()?.sum_keepdim(1)?.sqrt()?.clamp(1e-12, f64::MAX)?;
                    let v = mean.broadcast_div(&norm)?.to_vec2::<f32>()?;
                    out.extend(v);
                }
                Ok(out)
            }
        }
    }
}

fn load_encoder(d: &Path) -> Result<Encoder> {
    if !is_transformer(d) {
        let m = model2vec_rs::model::StaticModel::from_pretrained(d, None, Some(true), None).map_err(|e| anyhow::anyhow!("{e}")).context("loading the model")?;
        return Ok(Encoder::Static(m));
    }
    use candle_transformers::models::bert::{BertModel, Config};
    let dev = candle_core::Device::Cpu;
    let cfg: Config = serde_json::from_str(&std::fs::read_to_string(d.join("config.json"))?).context("model config")?;
    let mut tok = tokenizers::Tokenizer::from_file(d.join("tokenizer.json")).map_err(|e| anyhow::anyhow!("{e}"))?;
    tok.with_truncation(Some(tokenizers::TruncationParams { max_length: 256, ..Default::default() })).map_err(|e| anyhow::anyhow!("{e}"))?;
    tok.with_padding(None);
    // SAFETY: the weights file is not modified while mapped (models are written once, renamed into place)
    let vb = unsafe { candle_nn::VarBuilder::from_mmaped_safetensors(&[d.join("model.safetensors")], candle_core::DType::F32, &dev)? };
    let model = BertModel::load(vb, &cfg).context("loading the transformer")?;
    Ok(Encoder::Bert { model, tok, dev })
}

static MODEL: OnceLock<Mutex<Option<std::sync::Arc<Encoder>>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<std::sync::Arc<Encoder>>> {
    MODEL.get_or_init(|| Mutex::new(None))
}

pub fn local_loaded() -> bool {
    slot().lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Load the model into this process (once).
pub fn load_local(home: &Path) -> Result<std::sync::Arc<Encoder>> {
    if let Some(m) = slot().lock().unwrap().as_ref() {
        return Ok(m.clone());
    }
    let d = model_dir(home);
    if !d.join("model.safetensors").exists() {
        bail!("model is not installed ({})", d.display());
    }
    // one thread loads (it is hundreds of MB of tables), the others wait for its result
    static LOADING: Mutex<()> = Mutex::new(());
    let _one = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = slot().lock().unwrap().as_ref() {
        return Ok(m.clone());
    }
    let m = std::sync::Arc::new(load_encoder(&d)?);
    *slot().lock().unwrap() = Some(m.clone());
    Ok(m)
}

/// Text normalisation shared by documents and queries (identifiers split, length capped).
pub fn prep(text: &str, max_chars: usize) -> String {
    let t: String = text.chars().take(max_chars).collect();
    // `tooManyAttempts` / `jump_to_app` → words the tokenizer knows
    let split = crate::indexer::split_identifiers(&t);
    let t = t.replace('_', " ");
    if split.trim().is_empty() { t } else { format!("{t} {split}") }
}

fn encode_in_process(home: &Path, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let m = load_local(home)?;
    m.encode(texts)
}

pub fn sock_path(home: &Path) -> PathBuf {
    home.join("locks").join("embed.sock")
}

fn encode_remote(home: &Path, texts: &[String], timeout: Duration) -> Option<Vec<Vec<f32>>> {
    let p = sock_path(home);
    if !p.exists() {
        return None;
    }
    let mut s = UnixStream::connect(&p).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    let req = json!({"texts": texts}).to_string();
    s.write_all(req.as_bytes()).ok()?;
    s.write_all(b"\n").ok()?;
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(&line).ok()?;
    if v["model"].as_str() != model_id(home).as_deref() {
        return None; // a server with another model version: its vectors are not comparable
    }
    let out: Vec<Vec<f32>> = v["vecs"].as_array()?.iter().map(|r| r.as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect()).unwrap_or_default()).collect();
    (out.len() == texts.len()).then_some(out)
}

/// Encode texts; `None` when no encoder is available in this mode (callers stay lexical).
pub fn encode(home: &Path, texts: &[String], mode: Mode) -> Option<Vec<Vec<f32>>> {
    if texts.is_empty() || !installed(home) {
        return None;
    }
    // a hook never waits for the model to load: until it is ready the search is by words only
    if crate::daemon::answering() && !local_loaded() {
        return None;
    }
    if mode == Mode::Local || local_loaded() {
        return encode_in_process(home, texts).ok();
    }
    // a query is one short text: the resident encoder answers in ~1 ms; a batch may take longer
    let to = Duration::from_millis(if texts.len() == 1 { 150 } else { 5000 });
    if let Some(v) = encode_remote(home, texts, to) {
        return Some(v);
    }
    if mode == Mode::RemoteThenLocal {
        return encode_in_process(home, texts).ok();
    }
    None
}

/// Resident encoder: answers `{"texts":[…]}` lines with `{"model":…, "vecs":[[…]]}`.
/// The model loads in the background; until it is ready requests get `{"error":"loading"}`.
pub fn serve_socket(home: PathBuf) {
    if !installed(&home) {
        return;
    }
    let p = sock_path(&home);
    // a stale socket from a crashed server: replace it only if nobody answers on it
    if p.exists() {
        if UnixStream::connect(&p).is_ok() {
            return; // another resident encoder is running
        }
        let _ = std::fs::remove_file(&p);
    }
    let Ok(l) = UnixListener::bind(&p) else { return };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    let h2 = home.clone();
    std::thread::spawn(move || {
        let _ = load_local(&h2);
    });
    let mid = model_id(&home).unwrap_or_default();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let mid = mid.clone();
            let home = home.clone();
            std::thread::spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                let mut r = BufReader::new(&c);
                let mut line = String::new();
                if r.read_line(&mut line).is_err() || line.len() > 8 << 20 {
                    return;
                }
                let resp = match serde_json::from_str::<Value>(&line) {
                    Ok(v) => {
                        let texts: Vec<String> = v["texts"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).take(512).collect()).unwrap_or_default();
                        if !local_loaded() {
                            json!({"error": "loading"})
                        } else {
                            match encode_in_process(&home, &texts) {
                                Ok(vs) => json!({"model": mid, "vecs": vs.iter().map(|v| v.iter().map(|x| (x * 1e5).round() / 1e5).collect::<Vec<f32>>()).collect::<Vec<_>>()}),
                                Err(e) => json!({"error": e.to_string()}),
                            }
                        }
                    }
                    Err(_) => json!({"error": "bad request"}),
                };
                let mut w = &c;
                let _ = w.write_all(resp.to_string().as_bytes());
                let _ = w.write_all(b"\n");
            });
        }
    });
}

// ---------- int8 vectors ----------

/// [f32 scale][i8; dim]
pub fn quantize(v: &[f32]) -> Vec<u8> {
    let maxabs = v.iter().fold(0f32, |m, x| m.max(x.abs())).max(1e-9);
    let scale = maxabs / 127.0;
    let mut out = Vec::with_capacity(4 + v.len());
    out.extend_from_slice(&scale.to_le_bytes());
    out.extend(v.iter().map(|x| ((x / scale).round().clamp(-127.0, 127.0) as i8) as u8));
    out
}

/// Cosine of a (normalized) f32 query with a stored (normalized) int8 vector.
pub fn dot_q(q: &[f32], blob: &[u8]) -> f32 {
    if blob.len() != 4 + q.len() {
        return 0.0;
    }
    let scale = f32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
    let mut s = 0f32;
    for (a, b) in q.iter().zip(&blob[4..]) {
        s += a * (*b as i8) as f32;
    }
    s * scale
}

/// A record may carry several vectors one after another: its own text, then the questions it answers.
/// Returns (own, closest of all).
fn dots(q: &[f32], blob: &[u8]) -> (f32, f32) {
    let mut it = blob.chunks_exact(4 + q.len()).map(|b| dot_q(q, b));
    let own = it.next().unwrap_or(0.0);
    (own, it.fold(own, f32::max))
}

/// Map a cosine to a 0..1 semantic coverage (0 below the noise floor).
pub fn sem_cov(cos: f32) -> f64 {
    let (floor, full) = calib();
    (((cos - floor) / (full - floor)).clamp(0.0, 1.0)) as f64
}

// ---------- what gets a vector ----------

/// Event kinds whose text is worth a vector (what the user asked, what Claude concluded, checkpoints).
pub const EVENT_KINDS: &[&str] = &["user_prompt", "assistant_message", "checkpoint", "commit", "release", "deploy"];

fn event_text(kind: &str, summary: &str) -> Option<String> {
    let s = summary.trim();
    if s.chars().count() < 12 || crate::util::is_synthetic_prompt(s) {
        return None;
    }
    let cap = match kind {
        "assistant_message" => 1200,
        "tool_fail" => 500,
        _ => 1500,
    };
    Some(prep(s, cap))
}

pub fn memory_text(title: &str, body: &str, rationale: Option<&str>) -> String {
    prep(&format!("{title}\n{body}\n{}", rationale.unwrap_or("")), 1500)
}

/// Symbol text for a vector: kind, words of the qualified name, signature, the doc comment right above
/// it and the start of its body.
pub fn symbol_text(kind: &str, qual: &str, sig: &str, data: &[u8], sb: usize, eb: usize) -> String {
    let src = String::from_utf8_lossy(data);
    let sb = sb.min(src.len());
    let eb = eb.clamp(sb, src.len());
    let before = &src[..sb];
    let mut doc: Vec<&str> = vec![];
    for l in before.lines().rev().take(6) {
        let t = l.trim();
        if t.starts_with("//") || t.starts_with('#') || t.starts_with("/*") || t.starts_with('*') || t.starts_with("\"\"\"") || t.starts_with("--") {
            doc.push(t);
        } else if !t.is_empty() || !doc.is_empty() {
            break;
        }
    }
    doc.reverse();
    let body: String = src.get(sb..eb).unwrap_or("").chars().take(360).collect();
    let words = crate::indexer::split_identifiers(qual);
    prep(&format!("{kind} {words} {sig}\n{}\n{body}", doc.join(" ")), 900)
}

/// Embed what has no vector yet (or a vector of another model). Returns how many were stored.
pub fn index_pending(st: &mut Store, mode: Mode, max: usize, budget_ms: i64) -> Result<usize> {
    let home = st.home.clone();
    let Some(mid) = model_id(&home) else { return Ok(0) };
    if !installed(&home) {
        return Ok(0);
    }
    let t0 = now_ms();
    let mut done = 0usize;
    loop {
        // (ref, project, kind, text)
        let mut todo: Vec<(String, Option<String>, String, String)> = vec![];
        {
            let mut s = st.conn.prepare_cached(
                "SELECT m.id, m.project_id, m.kind, m.title, m.body, m.rationale FROM memories m LEFT JOIN vectors v ON v.ref=m.id
                 WHERE m.tombstoned=0 AND (v.ref IS NULL OR v.model<>?1) ORDER BY m.rid DESC LIMIT 128",
            )?;
            let rows = s.query_map([&mid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?)))?;
            for r in rows.flatten() {
                todo.push((r.0, r.1, format!("memory:{}", r.2), memory_text(&r.3, &r.4, r.5.as_deref())));
            }
        }
        if todo.len() < 64 {
            let mut s = st.conn.prepare_cached(
                "SELECT e.id, e.project_id, e.kind, e.summary FROM events e LEFT JOIN vectors v ON v.ref=e.id
                 WHERE e.kind IN ('user_prompt','assistant_message','checkpoint','commit','release','deploy','tool_fail') AND e.tombstoned=0 AND (v.ref IS NULL OR v.model<>?1)
                 ORDER BY e.seq DESC LIMIT 256",
            )?;
            let rows = s.query_map([&mid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
            let mut skipped: Vec<(String, Option<String>, String)> = vec![];
            for r in rows.flatten() {
                match event_text(&r.2, &r.3) {
                    Some(t) => todo.push((r.0, r.1, format!("event:{}", r.2), t)),
                    None => skipped.push((r.0, r.1, format!("event:{}", r.2))),
                }
                if todo.len() >= 128 {
                    break;
                }
            }
            // too short / synthetic: an empty marker so they are not re-read every pass
            for (rf, p, k) in skipped {
                st.conn.execute("INSERT OR REPLACE INTO vectors(ref,project,kind,model,v,created_ms) VALUES(?,?,?,?,x'',?)", params![rf, p, k, mid, now_ms()])?;
            }
        }
        {
            let mut s = st.conn.prepare_cached(
                "SELECT e.id, e.name || ' ' || e.aliases || ' ' || e.summary, e.project_id FROM entities e LEFT JOIN vectors v ON v.ref=e.id
                 WHERE e.tombstoned=0 AND (v.ref IS NULL OR v.model<>?1) LIMIT 64",
            )?;
            let rows = s.query_map([&mid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
            for r in rows.flatten() {
                todo.push((r.0, r.2, "entity".into(), prep(&r.1, 800)));
            }
        }
        {
            let mut s = st.conn.prepare_cached(
                "SELECT a.ref, a.project FROM asked a LEFT JOIN vectors v ON v.ref=a.ref WHERE a.kind='file' AND a.qs<>'' AND (v.ref IS NULL OR v.model<>?1) LIMIT 64",
            )?;
            let rows = s.query_map([&mid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            for r in rows.flatten() {
                todo.push((r.0, r.1, "file".into(), String::new()));
            }
        }
        if todo.len() < 64 {
            // symbols of the code as it is now (historical versions are reachable lexically)
            let mut s = st.conn.prepare_cached(
                "SELECT s.id, s.scope, s.kind, s.qualname, COALESCE(s.signature,''), s.object, COALESCE(s.start_byte,0), COALESCE(s.end_byte,0) FROM symbols s
                 WHERE EXISTS(SELECT 1 FROM current_files cf WHERE cf.object=s.object) AND NOT EXISTS(SELECT 1 FROM vectors v WHERE v.ref='sym:'||s.id AND v.model=?1)
                 LIMIT 512",
            )?;
            let rows: Vec<(i64, String, String, String, String, String, i64, i64)> = s
                .query_map([&mid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
                .flatten()
                .collect();
            let mut cache: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
            for (sid, scope, kind, qual, sig, obj, sb, eb) in rows {
                let data = cache.entry(obj.clone()).or_insert_with(|| crate::objects::get(&home, &scope, &obj).unwrap_or_default());
                todo.push((format!("sym:{sid}"), Some(scope), "symbol".into(), symbol_text(&kind, &qual, &sig, data, sb as usize, eb as usize)));
            }
        }
        if todo.is_empty() {
            break;
        }
        let pre = doc_prefix(&home);
        let mut texts: Vec<String> = vec![];
        let mut spans: Vec<usize> = vec![];
        for t in &todo {
            let n = texts.len();
            if t.2 != "file" {
                texts.push(format!("{pre}{}", t.3));
            }
            if t.2 == "file" || t.2.starts_with("memory:") {
                texts.extend(crate::asked::of(st, &t.0).iter().flat_map(|q| q.lines()).map(|q| format!("{pre}{q}")));
            }
            spans.push(texts.len() - n);
        }
        let Some(vecs) = encode(&home, &texts, mode) else { break };
        let mut vecs = vecs.into_iter();
        let tx = st.conn.transaction()?;
        for ((rf, p, k, _), n) in todo.iter().zip(spans) {
            let blob: Vec<u8> = vecs.by_ref().take(n).flat_map(|v| quantize(&v)).collect();
            tx.execute("INSERT OR REPLACE INTO vectors(ref,project,kind,model,v,created_ms) VALUES(?,?,?,?,?,?)", params![rf, p, k, mid, blob, now_ms()])?;
        }
        tx.commit()?;
        done += todo.len();
        if done >= max || now_ms() - t0 > budget_ms {
            break;
        }
    }
    Ok(done)
}

/// Nearest stored vectors among `projects` (plus project-less = global/personal), filtered by kind
/// prefix. Returns (ref, kind, cosine) sorted by cosine, at most `k`, above the noise floor.
pub fn nearest(st: &Store, q: &[f32], projects: &[String], kind_prefixes: &[&str], k: usize) -> Result<Vec<(String, String, f32)>> {
    Ok(nearest_asked(st, q, projects, kind_prefixes, k, false)?.into_iter().map(|(r, k, own, _)| (r, k, own)).collect())
}

/// The same, `asked`: also through the questions a record answers. Returns (ref, kind, own cosine, best cosine).
pub fn nearest_asked(st: &Store, q: &[f32], projects: &[String], kind_prefixes: &[&str], k: usize, asked: bool) -> Result<Vec<(String, String, f32, f32)>> {
    let mut out: Vec<(String, (String, f32), f32)> = vec![];
    let ph = projects.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    // kind prefixes as index ranges: only the rows asked for are read (symbols are ~90% of a big store)
    let kinds = kind_prefixes.iter().map(|_| "(kind >= ? AND kind < ?)").collect::<Vec<_>>().join(" OR ");
    let sql = format!(
        "SELECT ref, kind, v FROM vectors WHERE (project IS NULL{}){} AND length(v)>4 AND model=?",
        if projects.is_empty() { String::new() } else { format!(" OR project IN ({ph})") },
        if kinds.is_empty() { String::new() } else { format!(" AND ({kinds})") }
    );
    let mut s = st.conn.prepare_cached(&sql)?;
    let ends: Vec<String> = kind_prefixes.iter().map(|p| format!("{p}\u{10FFFF}")).collect();
    let mut args: Vec<&dyn rusqlite::ToSql> = projects.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
    for (p, e) in kind_prefixes.iter().zip(&ends) {
        args.push(p as &dyn rusqlite::ToSql);
        args.push(e as &dyn rusqlite::ToSql);
    }
    // vectors of another model (or version) are not comparable: they wait to be re-embedded
    let mid = model_id(&st.home).unwrap_or_default();
    args.push(&mid as &dyn rusqlite::ToSql);
    let rows = s.query_map(args.as_slice(), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?)))?;
    for r in rows.flatten() {
        let (own, best) = dots(q, &r.2);
        let best = if asked { best } else { own };
        if best >= sem_floor() {
            // a file has no text of its own here, only questions
            out.push((r.0, if r.1 == "file" { (r.1, 0.0) } else { (r.1, own) }, best));
        }
    }
    let mut out: Vec<_> = out.into_iter().map(|(r, (k, own), b)| (r, k, own, b)).collect();
    out.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(k);
    Ok(out)
}

/// Query embedding for `text` (None when semantics are unavailable in this mode).
pub fn query_vec(home: &Path, text: &str, mode: Mode) -> Option<Vec<f32>> {
    let q = if e5(home) { format!("query: {}", prep(text, 1000)) } else { prep(text, 1000) };
    encode(home, &[q], mode).and_then(|mut v| v.pop())
}

pub fn status(st: &Store) -> Value {
    let home = &st.home;
    let n: i64 = st.conn.query_row("SELECT COUNT(*) FROM vectors WHERE length(v)>4", [], |r| r.get(0)).unwrap_or(0);
    let resident = sock_path(home).exists() && UnixStream::connect(sock_path(home)).is_ok();
    json!({"model": model_id(home), "installed": installed(home), "vectors": n, "resident_encoder": resident, "dir": model_dir(home)})
}

/// Pinned model revision downloaded by `men vectors install`.
pub const MODEL_REVISION: &str = "73908c3438cf03b6a01bcb9611d62b23d0726f08";

/// Models MEN knows how to install: (directory name, Hugging Face repo, pinned revision, files).
pub const KNOWN_MODELS: &[(&str, &str, &str, &[&str])] = &[
    (MODEL_NAME, "minishlab/potion-multilingual-128M", MODEL_REVISION, &["config.json", "modules.json", "tokenizer.json", "model.safetensors"]),
    // a small multilingual transformer: better on paraphrases with no shared words, ~3x slower per query
    // and ~1.5 GB of RAM in the resident encoder (see BENCHMARKS, "embedding models")
    ("multilingual-e5-small", "intfloat/multilingual-e5-small", "614241f622f53c4eeff9890bdc4f31cfecc418b3", &["config.json", "tokenizer.json", "model.safetensors"]),
];

/// Download the default model.
pub fn install_model(home: &Path) -> Result<PathBuf> {
    install_named(home, MODEL_NAME)
}

/// Make `name` (installed under `<home>/models`) the active model. Vectors of the previous model stop
/// being used at once and are re-embedded by the background drain.
pub fn use_model(home: &Path, name: &str) -> Result<PathBuf> {
    let Some(m) = KNOWN_MODELS.iter().find(|m| m.0 == name) else { bail!("unknown model {name}") };
    let d = home.join("models").join(m.0);
    if !d.join("model.safetensors").exists() {
        bail!("{name} is not installed: men vectors install {name}");
    }
    std::fs::write(home.join("models").join("ACTIVE"), m.0)?;
    Ok(d)
}

/// Download a known model (pinned revision) into `<home>/models/<name>`; files are written next to their
/// final name and renamed into place, so an interrupted download never leaves a half model.
pub fn install_named(home: &Path, name: &str) -> Result<PathBuf> {
    use std::io::{Read, Write};
    let Some(&(dirname, repo, rev, files)) = KNOWN_MODELS.iter().find(|m| m.0 == name) else { bail!("unknown model {name}") };
    let dir = home.join("models").join(dirname);
    std::fs::create_dir_all(&dir)?;
    let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(20)).user_agent(concat!("men/", env!("CARGO_PKG_VERSION"))).build();
    for f in files {
        let url = format!("https://huggingface.co/{repo}/resolve/{rev}/{f}");
        let res = agent.get(&url).call().map_err(|e| anyhow::anyhow!("download {f}: {e}"))?;
        let total: u64 = res.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let tmp = dir.join(format!(".{f}.part"));
        let mut out = std::fs::File::create(&tmp)?;
        let mut r = res.into_reader();
        let mut buf = vec![0u8; 1 << 20];
        let (mut got, mut shown) = (0u64, 0u64);
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            got += n as u64;
            if total > 50 << 20 && got - shown > 25 << 20 {
                shown = got;
                eprint!("\r{f}: {} / {} MB", got >> 20, total >> 20);
            }
        }
        if total > 50 << 20 {
            eprintln!();
        }
        out.sync_all()?;
        if total > 0 && got != total {
            anyhow::bail!("download {f}: got {got} of {total} bytes");
        }
        std::fs::rename(&tmp, dir.join(f))?;
    }
    std::fs::write(dir.join("REVISION"), rev)?;
    Ok(dir)
}

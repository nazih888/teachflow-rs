//! Teachflow's own model: weights Teachflow downloads once into its data
//! folder and runs *in-process* through llama.cpp (see `EmbeddedBrain` in
//! `brain.rs`). No other program needs to be installed or running — this
//! is the AI on this computer, using its CPU and RAM.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use serde_json::Value;
use teachflow_core::permissions::STATE_DIR;

/// Total RAM from /proc/meminfo (`MemTotal`), in GB.
pub fn pc_ram_gb() -> Option<f64> {
    std::fs::read_to_string("/proc/meminfo").ok().and_then(|text| parse_mem_total_gb(&text))
}

pub fn parse_mem_total_gb(text: &str) -> Option<f64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb / 1024.0 / 1024.0);
        }
    }
    None
}

/// The built-in model for a machine with this much RAM: capable enough to
/// follow strict JSON, small enough to never swap to disk.
pub fn recommended_model_tag(ram_gb: Option<f64>) -> &'static str {
    match ram_gb {
        Some(gb) if gb < 2.0 => "qwen2.5:0.5b-instruct",
        Some(gb) if gb < 4.0 => "qwen2.5:1.5b-instruct",
        Some(gb) if gb < 16.0 => "qwen2.5:3b-instruct",
        Some(_) => "qwen2.5:7b-instruct",
        None => "qwen2.5:1.5b-instruct",
    }
}

/// GGUF file name for a model tag (Q4_K_M quantisation).
pub fn model_file_name(tag: &str) -> &'static str {
    match tag {
        "qwen2.5:0.5b-instruct" => "qwen2.5-0.5b-instruct-q4_k_m.gguf",
        "qwen2.5:3b-instruct" => "qwen2.5-3b-instruct-q4_k_m.gguf",
        "qwen2.5:7b-instruct" => "qwen2.5-7b-instruct-q4_k_m.gguf",
        _ => "qwen2.5-1.5b-instruct-q4_k_m.gguf",
    }
}

/// Where the weights are downloaded from (Hugging Face, Qwen's official
/// GGUF repositories).
pub fn model_url(tag: &str) -> String {
    let repo = match tag {
        "qwen2.5:0.5b-instruct" => "Qwen/Qwen2.5-0.5B-Instruct-GGUF",
        "qwen2.5:3b-instruct" => "Qwen/Qwen2.5-3B-Instruct-GGUF",
        "qwen2.5:7b-instruct" => "Qwen/Qwen2.5-7B-Instruct-GGUF",
        _ => "Qwen/Qwen2.5-1.5B-Instruct-GGUF",
    };
    format!("https://huggingface.co/{repo}/resolve/main/{}", model_file_name(tag))
}

/// Where the built-in model lives: `<home>/.teachflow/models/<file>`,
/// sized for this machine.
pub fn model_path(home: &Path) -> PathBuf {
    home.join(STATE_DIR)
        .join("models")
        .join(model_file_name(recommended_model_tag(pc_ram_gb())))
}

/// Context window to run with, by RAM: the KV cache must sit beside the
/// weights in memory.
pub fn context_size_for_ram(ram_gb: Option<f64>) -> u32 {
    match ram_gb {
        Some(gb) if gb < 4.0 => 2048,
        Some(gb) if gb < 16.0 => 4096,
        Some(_) => 8192,
        None => 2048,
    }
}

/// Make sure the model weights are on disk, downloading them once when
/// needed. `TEACHFLOW_NO_AUTO_MODEL` disables the download (tests,
/// metered connections). Progress goes to `report`.
pub async fn ensure_model_downloaded(
    home: &Path,
    report: &mut (dyn FnMut(String) + Send),
) -> Result<PathBuf, String> {
    let path = model_path(home);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 50_000_000 {
            report("Teachflow's own model is already on this computer.".to_string());
            return Ok(path);
        }
    }
    if std::env::var_os("TEACHFLOW_NO_AUTO_MODEL").is_some() {
        return Err("model download skipped (TEACHFLOW_NO_AUTO_MODEL is set)".to_string());
    }
    let tag = recommended_model_tag(pc_ram_gb());
    report(format!(
        "Downloading Teachflow's own model ({}) — one time, then it runs on this computer…",
        model_file_name(tag)
    ));
    let Some(dir) = path.parent() else {
        return Err("the model folder has no parent".to_string());
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tmp = path.with_extension("gguf.part");
    let mut response = reqwest::get(model_url(tag))
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("download failed: HTTP {}", response.status()));
    }
    let total = response.content_length();
    let mut file =
        std::fs::File::create(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    let mut done: u64 = 0;
    let mut last_report: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("download failed: {e}"))?
    {
        file.write_all(&chunk)
            .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        done += chunk.len() as u64;
        if done.saturating_sub(last_report) >= 10_000_000 {
            last_report = done;
            report(match total {
                Some(t) if t > 0 => format!("Downloading Teachflow's model… {}%", done * 100 / t),
                _ => format!("Downloading Teachflow's model… {} MB", done / 1_000_000),
            });
        }
    }
    drop(file);
    let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if size < 10_000_000 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "downloaded model is suspiciously small ({size} bytes) — refusing it"
        ));
    }
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("cannot store {}: {e}", path.display()))?;
    Ok(path)
}

/// Model ids out of an OpenAI-compatible `GET /models` body.
pub fn parse_model_ids(body: &Value) -> Vec<String> {
    body.get("data")
        .and_then(|data| data.as_array())
        .map(|models| {
            models
                .iter()
                .filter_map(|m| m.get("id").and_then(|id| id.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Ask a model server which models it has. Empty when nothing answers
/// (connection refused, timeout, non-200, unparsable body).
pub async fn probe_local_models(base_url: &str) -> Vec<String> {
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(3)).build() {
        Ok(client) => client,
        Err(_) => return Vec::new(),
    };
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let Ok(response) = client.get(&url).send().await else { return Vec::new() };
    if !response.status().is_success() {
        return Vec::new();
    }
    match response.json::<Value>().await {
        Ok(body) => parse_model_ids(&body),
        Err(_) => Vec::new(),
    }
}

/// The preferred model when a server offers several: the hinted one if
/// present (exact id, or an id starting with it — Ollama answers
/// `qwen2.5:3b-instruct` with `qwen2.5:3b-instruct-q4_K_M`), else the first.
pub fn pick_local_model(models: &[String], want: &str) -> String {
    models
        .iter()
        .find(|m| m.as_str() == want || m.starts_with(want))
        .cloned()
        .unwrap_or_else(|| models[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_total_parses_to_gigabytes() {
        let text = "MemFree:  100 kB\nMemTotal:       16384000 kB\n";
        assert_eq!(parse_mem_total_gb(text), Some(15.625));
        assert_eq!(parse_mem_total_gb("nothing here"), None);
    }

    #[test]
    fn recommended_model_fits_the_ram_tiers() {
        assert_eq!(recommended_model_tag(Some(1.0)), "qwen2.5:0.5b-instruct");
        assert_eq!(recommended_model_tag(Some(3.0)), "qwen2.5:1.5b-instruct");
        assert_eq!(recommended_model_tag(Some(8.0)), "qwen2.5:3b-instruct");
        assert_eq!(recommended_model_tag(Some(32.0)), "qwen2.5:7b-instruct");
        assert_eq!(recommended_model_tag(None), "qwen2.5:1.5b-instruct");
    }

    #[test]
    fn every_tag_has_a_file_and_a_url() {
        for tag in [
            "qwen2.5:0.5b-instruct",
            "qwen2.5:1.5b-instruct",
            "qwen2.5:3b-instruct",
            "qwen2.5:7b-instruct",
        ] {
            let file = model_file_name(tag);
            assert!(file.ends_with(".gguf"), "{file}");
            let url = model_url(tag);
            assert!(url.starts_with("https://huggingface.co/Qwen/"), "{url}");
            assert!(url.ends_with(file), "{url}");
        }
    }

    #[test]
    fn model_ids_come_out_of_the_models_body() {
        let body = serde_json::json!({"data": [{"id": "qwen2.5:3b-instruct-q4_K_M"}, {"id": "llama3.2:1b"}, {"nope": 1}]});
        assert_eq!(
            parse_model_ids(&body),
            vec!["qwen2.5:3b-instruct-q4_K_M".to_string(), "llama3.2:1b".to_string()]
        );
        assert!(parse_model_ids(&serde_json::json!({"data": []})).is_empty());
        assert!(parse_model_ids(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn pick_prefers_the_hinted_model() {
        let models = vec!["llama3.2:1b".to_string(), "qwen2.5:3b-instruct-q4_K_M".to_string()];
        assert_eq!(pick_local_model(&models, "qwen2.5:3b-instruct"), "qwen2.5:3b-instruct-q4_K_M");
        assert_eq!(pick_local_model(&models, "qwen2.5:7b-instruct"), "llama3.2:1b");
    }

    #[test]
    fn context_window_fits_the_ram_tiers() {
        assert_eq!(context_size_for_ram(Some(2.0)), 2048);
        assert_eq!(context_size_for_ram(Some(8.0)), 4096);
        assert_eq!(context_size_for_ram(Some(32.0)), 8192);
        assert_eq!(context_size_for_ram(None), 2048);
    }
}

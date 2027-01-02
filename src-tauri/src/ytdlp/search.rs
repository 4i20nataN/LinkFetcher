//! Busca por plataforma com limite de resultados e cancelamento.

use std::time::Duration;
use tauri::AppHandle;

const SEARCH_TIMEOUT: Duration = Duration::from_secs(90);

fn result_limit(options: &SearchOptions) -> u32 {
    options.max_results.unwrap_or(10).clamp(1, 100)
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct SearchOptions {
    pub query: String,
    pub platform: String,
    #[serde(rename = "maxResults")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_results: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Id p/ cancelamento (abort no frontend mata o yt-dlp órfão).
    #[serde(rename = "searchId")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_id: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub url: String,
    pub thumbnail: String,
    pub duration: f64,
    pub duration_string: String,
    pub view_count: u64,
    pub uploader: String,
    pub description: String,
}

fn str_field(v: &serde_json::Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|k| v.get(*k))
        .find_map(|f| f.as_str())
        .unwrap_or("")
        .to_owned()
}

/// `encodeURIComponent` mínimo p/ URLs diretas (sem nova dep).
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Mapeia plataforma→query de busca.
fn build_query(platform: &str, query: &str, max: u32) -> String {
    match platform {
        "youtube" => format!("ytsearch{max}:{query}"),
        "vimeo" => format!("https://vimeo.com/search?q={}", pct_encode(query)),
        "dailymotion" => format!(
            "https://www.dailymotion.com/search/{}/videos",
            pct_encode(query)
        ),
        "bilibili" => format!(
            "https://search.bilibili.com/all?keyword={}",
            pct_encode(query)
        ),
        "soundcloud" => format!("scsearch{max}:{query}"),
        _ => format!("ytsearch{max}:{query}"),
    }
}

/// Mesmos args/NDJSON/fallbacks do frontend.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_search(
    app: AppHandle,
    options: SearchOptions,
) -> Result<Vec<SearchResult>, String> {
    // Envelope `{results}` pois `invoke.resolve` exige `JSObject`.
    #[derive(serde::Deserialize)]
    struct SearchResponse {
        #[serde(default)]
        results: Vec<SearchResult>,
    }
    let max = result_limit(&options);
    let options = SearchOptions {
        max_results: Some(max),
        ..options
    };
    let mut res: SearchResponse = match tokio::time::timeout(
        SEARCH_TIMEOUT,
        crate::mobile_ytdlp::call_mobile(&app, "search", &options),
    )
    .await
    {
        Ok(res) => res?,
        Err(_) => {
            if let Some(id) = &options.search_id {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    crate::mobile_ytdlp::cancel_mobile(&app, id, false),
                )
                .await;
            }
            return Err("Busca: tempo esgotado".into());
        }
    };
    res.results.truncate(max as usize);
    Ok(res.results)
}

/// Mesmos args/NDJSON/fallbacks do frontend.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_search(
    app: AppHandle,
    options: SearchOptions,
) -> Result<Vec<SearchResult>, String> {
    let bin = super::binary::ytdlp_path(&app)?;
    let max = result_limit(&options);
    let mut args = vec![
        "--ignore-config".into(),
        "--flat-playlist".into(),
        "--playlist-end".into(),
        max.to_string(),
        "--dump-json".into(),
        "--no-download".into(),
        // Zero resíduo fora dos downloads (paridade com probe/download).
        "--no-cache-dir".into(),
        "--socket-timeout".into(),
        "30".into(),
    ];
    if let Some(p) = &options.proxy {
        args.push("--proxy".into());
        args.push(p.clone());
    }
    args.extend(super::binary::js_runtime_args());
    args.push("--".into());
    args.push(build_query(&options.platform, &options.query, max));
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(&args);
    let id = options
        .search_id
        .unwrap_or_else(|| super::next_id("search"));
    run_search(&mut cmd, &id, max, SEARCH_TIMEOUT).await
}

#[cfg(not(target_os = "android"))]
async fn run_search(
    cmd: &mut tokio::process::Command,
    id: &str,
    max: u32,
    timeout: Duration,
) -> Result<Vec<SearchResult>, String> {
    let mut job = crate::fs::desktop::Job::start(id)?;
    let mut results = Vec::new();
    let mut budget = 16 * 1024 * 1024_usize;
    let (status, stderr) = tokio::time::timeout(
        timeout,
        job.run(cmd, |line| {
            if results.len() >= max as usize || budget == 0 {
                return;
            }
            budget = budget.saturating_sub(line.len());
            if budget > 0 {
                if let Some(item) = parse_result(line) {
                    results.push(item);
                }
            }
        }),
    )
    .await
    .map_err(|_| "Busca: tempo esgotado".to_string())??;
    job.commit()?;
    if !status.success() {
        return Err(format!("Search failed: {stderr}"));
    }
    if budget == 0 {
        return Err("Busca: resposta muito grande".into());
    }
    Ok(results)
}

fn parse_result(line: &str) -> Option<SearchResult> {
    let item = serde_json::from_str::<serde_json::Value>(line).ok()?;
    let url = str_field(&item, &["webpage_url", "url"]);
    if url.is_empty() {
        return None;
    }
    let thumbnail = {
        let t = str_field(&item, &["thumbnail"]);
        if !t.is_empty() {
            t
        } else {
            item.get("thumbnails")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|t| t.get("url"))
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_owned()
        }
    };
    Some(SearchResult {
        id: str_field(&item, &["id"]),
        title: {
            let t = str_field(&item, &["title"]);
            if t.is_empty() {
                "Unknown".into()
            } else {
                t
            }
        },
        url,
        thumbnail,
        duration: item.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0),
        duration_string: {
            let d = str_field(&item, &["duration_string"]);
            if d.is_empty() {
                "0:00".into()
            } else {
                d
            }
        },
        view_count: item.get("view_count").and_then(|v| v.as_u64()).unwrap_or(0),
        uploader: str_field(&item, &["uploader", "channel"]),
        description: str_field(&item, &["description"]),
    })
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use tokio::process::Command;

    #[test]
    fn chooses_webpage_and_skips_malformed_results() {
        let item = parse_result(r#"{"url":"stream","webpage_url":"page","title":"São Paulo","thumbnails":[{"url":"cover"}]}"#).unwrap();
        assert_eq!(item.url, "page");
        assert_eq!(item.thumbnail, "cover");
        assert_eq!(item.title, "São Paulo");
        assert!(parse_result("warning").is_none());
        assert!(parse_result("{}").is_none());
    }

    #[test]
    fn search_process_fixture() {
        // Este teste também é o executável filho, inclusive no Windows.
        let Ok(mode) = std::env::var("LF_SEARCH_FIXTURE") else {
            return;
        };
        if mode == "hang" {
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let padding = "x".repeat(4096);
        for _ in 0..512 {
            println!("{padding}");
            eprintln!("{padding}");
        }
        for url in ["first", "second", "third"] {
            println!(r#"{{"url":"{url}"}}"#);
        }
    }

    fn fixture(mode: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["search_process_fixture", "--nocapture"])
            .env("LF_SEARCH_FIXTURE", mode);
        cmd
    }

    #[tokio::test]
    async fn drains_both_pipes_and_caps_output() {
        let results = run_search(
            &mut fixture("flood"),
            "search-flood",
            2,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "first");
        assert_eq!(results[1].url, "second");
    }

    #[tokio::test]
    async fn timeout_releases_job_id() {
        let error = run_search(
            &mut fixture("hang"),
            "search-hang",
            2,
            Duration::from_millis(100),
        )
        .await
        .err()
        .unwrap();
        assert!(error.contains("tempo esgotado"));
        assert!(crate::fs::desktop::Job::start("search-hang").is_ok());
    }
}

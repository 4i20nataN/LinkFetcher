//! Metadados de mídia e playlists para a interface.

#[cfg(not(target_os = "android"))]
use std::path::Path;
use tauri::AppHandle;

#[derive(serde::Deserialize, serde::Serialize)]
pub struct ProbeOptions {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

/// Probe no Android via yt-dlp embarcado.
/// O Python pode travar em rede (DNS/extrator): sem deadline o `await` do
/// bridge fica pendurado e a UI em "Analisando…" para sempre.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_probe(
    app: AppHandle,
    options: ProbeOptions,
) -> Result<serde_json::Value, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(120),
        crate::mobile_ytdlp::call_mobile(&app, "probe", &options),
    )
    .await
    .map_err(|_| "probe: tempo esgotado (120s) — verifique a conexão".to_string())?
}

#[cfg(not(target_os = "android"))]
async fn run_probe(
    bin: &Path,
    args: &[String],
    mut consume: impl FnMut(&str),
) -> Result<(), String> {
    let mut job = crate::fs::desktop::Job::start(&super::next_id("probe"))?;
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args);
    let mut budget = 64 * 1024 * 1024_usize;
    let (status, stderr) = tokio::time::timeout(
        std::time::Duration::from_secs(180),
        job.run(&mut cmd, |line| {
            budget = budget.saturating_sub(line.len());
            if budget > 0 && !line.is_empty() {
                consume(line);
            }
        }),
    )
    .await
    .map_err(|_| "probe: tempo esgotado (180s) — verifique a conexão".to_string())??;
    job.commit()?;
    if !status.success() {
        return Err(stderr);
    }
    if budget == 0 {
        return Err("probe: resposta muito grande".into());
    }
    Ok(())
}

// Mesmo contrato de YtDlpParsing.slimProbe. URLs temporárias, cabeçalhos,
// fragmentos e faixas de legendas completas não precisam atravessar o IPC.
fn slim_probe(line: &str) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let mut data: Value =
        serde_json::from_str(line).map_err(|e| format!("probe: JSON inválido: {e}"))?;
    let fields = data.as_object_mut().ok_or("probe: metadados inválidos")?;
    fields.retain(|key, _| {
        matches!(
            key.as_str(),
            "id" | "title"
                | "uploader"
                | "channel"
                | "duration"
                | "duration_string"
                | "resolution"
                | "vcodec"
                | "extractor"
                | "extractor_type"
                | "upload_date"
                | "view_count"
                | "thumbnail"
                | "description"
                | "subtitles"
                | "automatic_captions"
                | "formats"
        )
    });
    for key in ["subtitles", "automatic_captions"] {
        if let Some(languages) = fields.get_mut(key).and_then(Value::as_object_mut) {
            for tracks in languages.values_mut() {
                *tracks = Value::Bool(true);
            }
        }
    }
    if let Some(formats) = fields.get_mut("formats").and_then(Value::as_array_mut) {
        formats.retain_mut(|format| {
            let Some(map) = format.as_object_mut() else {
                return false;
            };
            map.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "format_id"
                        | "ext"
                        | "resolution"
                        | "format_note"
                        | "vcodec"
                        | "acodec"
                        | "filesize"
                        | "filesize_approx"
                        | "fps"
                        | "tbr"
                )
            });
            true
        });
    }
    Ok(data)
}

fn common_auth(args: &mut Vec<String>, proxy: &Option<String>) {
    if let Some(p) = proxy {
        args.push("--proxy".into());
        args.push(p.clone());
    }
}

/// Args do probe simples; a URL vem sempre depois do `--` para que um campo
/// XSS'd (`--load-info-json=…`) não seja lido como opção do yt-dlp.
pub fn probe_args(url: &str, proxy: &Option<String>, js_args: &[String]) -> Vec<String> {
    let mut args = vec![
        "--ignore-config".into(),
        "--no-cache-dir".into(),
        "--dump-json".into(),
        "--no-download".into(),
        "--no-playlist".into(),
        // Rede parada ≠ espera infinita (paridade com o Android).
        "--socket-timeout".into(),
        "30".into(),
    ];
    common_auth(&mut args, proxy);
    args.extend(js_args.iter().cloned());
    args.push("--".into());
    args.push(url.to_owned());
    args
}

/// Args do probe de playlist; mesma regra do `--` antes da URL.
pub fn playlist_probe_args(url: &str, proxy: &Option<String>, js_args: &[String]) -> Vec<String> {
    let mut args = vec![
        "--ignore-config".into(),
        "--no-cache-dir".into(),
        "--flat-playlist".into(),
        "--dump-json".into(),
        "--no-download".into(),
        "--ignore-errors".into(),
        "--socket-timeout".into(),
        "30".into(),
    ];
    common_auth(&mut args, proxy);
    args.extend(js_args.iter().cloned());
    args.push("--".into());
    args.push(url.to_owned());
    args
}

/// Retorna apenas os metadados utilizados pelo cliente.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_probe(
    app: AppHandle,
    options: ProbeOptions,
) -> Result<serde_json::Value, String> {
    let bin = super::binary::ytdlp_path(&app)?;
    let args = probe_args(
        &options.url,
        &options.proxy,
        &super::binary::js_runtime_args(),
    );
    let mut result = None;
    run_probe(&bin, &args, |line| {
        if result.is_none() {
            result = Some(slim_probe(line));
        }
    })
    .await?;
    result.ok_or("probe: resposta vazia")?
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct PlaylistResult {
    pub entries: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlist_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Playlist no Android via Kotlin, mesmo formato.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_probe_playlist(
    app: AppHandle,
    options: ProbeOptions,
) -> Result<PlaylistResult, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(120),
        crate::mobile_ytdlp::call_mobile(&app, "probePlaylist", &options),
    )
    .await
    .map_err(|_| "playlist: tempo esgotado (120s) — verifique a conexão".to_string())?
}

impl PlaylistResult {
    // A entrada de redirecionamento (_type=url) pode conter playlist_count.
    // Ela continua sendo um vídeo e seu título não é o título da playlist.
    fn push_line(&mut self, line: &str) {
        let Ok(serde_json::Value::Object(mut item)) = serde_json::from_str(line) else {
            return;
        };
        let typ = item.get("_type").and_then(|v| v.as_str());
        let count = item.get("playlist_count").and_then(|v| v.as_u64());
        if typ != Some("url")
            && (typ == Some("playlist")
                || count.is_some()
                    && !item.contains_key("playlist_index")
                    && !item.contains_key("webpage_url")
                    && !item.contains_key("url"))
        {
            self.playlist_count = self.playlist_count.or(count);
            if self.title.is_none() {
                self.title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
            }
            return;
        }
        item.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "title"
                    | "url"
                    | "webpage_url"
                    | "thumbnail"
                    | "thumbnails"
                    | "duration"
                    | "playlist_index"
                    | "playlist"
                    | "uploader"
                    | "channel"
                    | "view_count"
            )
        });
        const MAX_PLAYLIST_ENTRIES: usize = 5000;
        if self.entries.len() >= MAX_PLAYLIST_ENTRIES {
            return;
        }
        self.entries.push(serde_json::Value::Object(item));
    }

    fn finish(mut self) -> Self {
        if self.playlist_count.is_none() && !self.entries.is_empty() {
            self.playlist_count = Some(self.entries.len() as u64);
        }
        if self.title.is_none() {
            self.title = self
                .entries
                .first()
                .and_then(|e| e.get("playlist"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
        }
        self
    }
}

#[cfg(test)]
fn parse_playlist_ndjson(text: &str) -> PlaylistResult {
    let mut result = PlaylistResult::default();
    for line in text.lines() {
        result.push_line(line);
    }
    result.finish()
}

/// Playlist em NDJSON (linha playlist tem `_type == "playlist"` ou `playlist_count`).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_probe_playlist(
    app: AppHandle,
    options: ProbeOptions,
) -> Result<PlaylistResult, String> {
    let bin = super::binary::ytdlp_path(&app)?;
    let args = playlist_probe_args(
        &options.url,
        &options.proxy,
        &super::binary::js_runtime_args(),
    );
    let mut result = PlaylistResult::default();
    run_probe(&bin, &args, |line| result.push_line(line)).await?;
    Ok(result.finish())
}

#[cfg(test)]
mod playlist_parse_tests {
    use super::parse_playlist_ndjson;
    use serde_json::json;

    #[test]
    fn ipc_omits_streams_and_keeps_formats_and_languages() {
        let input = json!({
            "id": "abc", "title": "Vídeo", "url": "temporary", "http_headers": {},
            "subtitles": {"pt": [{"url":"temporary"}]},
            "automatic_captions": {"en":[]},
            "formats": [null, {"format_id":"v","ext":"mp4","fps":30,"url":"temporary","fragments":[{}]}]
        });
        let output = super::slim_probe(&input.to_string()).unwrap();
        assert_eq!(
            output,
            json!({
                "id":"abc", "title":"Vídeo", "subtitles":{"pt":true}, "automatic_captions":{"en":true},
                "formats":[{"format_id":"v","ext":"mp4","fps":30}]
            })
        );
    }

    #[test]
    fn indexed_video_with_count_is_not_a_header() {
        let result = parse_playlist_ndjson(
            r#"{"id":"one","playlist_index":1,"playlist_count":2,"title":"Item","formats":[]}"#,
        );
        assert_eq!(result.entries.len(), 1);
        assert!(result.entries[0].get("formats").is_none());
        assert!(result.title.is_none());
    }

    fn line(v: &serde_json::Value) -> String {
        serde_json::to_string(v).unwrap()
    }

    #[test]
    fn url_redirect_com_count_null_vira_item() {
        // watch?v=X&list=Y morto: só o redirect (playlist_count: null).
        // Regressão: vinha como header → título do vídeo + 0 itens.
        let text = line(&json!({
            "_type": "url", "ie_key": "Youtube", "id": "abc",
            "title": "Meu Vídeo", "url": "https://www.youtube.com/watch?v=abc",
            "playlist_count": null, "playlist_index": 1,
        }));
        let r = parse_playlist_ndjson(&text);
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.playlist_count, Some(1));
        assert!(r.title.is_none());
    }

    #[test]
    fn url_redirect_com_count_inteira_vira_item() {
        // Mix/redirect válido: a 1ª linha é o próprio vídeo com a contagem
        // da playlist junto — continua valendo como item, não header.
        let text = [
            line(&json!({
                "_type": "url", "ie_key": "Youtube", "id": "abc",
                "title": "Meu Vídeo", "url": "https://www.youtube.com/watch?v=abc",
                "playlist": "Mix - X", "playlist_count": 50, "playlist_index": 1,
            })),
            line(&json!({ "_type": "url", "id": "d", "title": "D", "url": "u-d" })),
        ]
        .join("\n");
        let r = parse_playlist_ndjson(&text);
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.title.as_deref(), Some("Mix - X"));
    }

    #[test]
    fn header_real_define_titulo_e_contagem() {
        let text = [
            line(&json!({
                "_type": "playlist", "title": "Minha Playlist",
                "playlist_count": 2,
            })),
            line(&json!({ "_type": "url", "id": "a", "title": "A", "url": "u-a" })),
            line(&json!({ "id": "b", "title": "B", "webpage_url": "u-b" })),
        ]
        .join("\n");
        let r = parse_playlist_ndjson(&text);
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.playlist_count, Some(2));
        assert_eq!(r.title.as_deref(), Some("Minha Playlist"));
    }
}

#[cfg(test)]
mod args_security_tests {
    use super::{playlist_probe_args, probe_args};

    #[test]
    fn url_maliciosa_apos_separador_nao_vira_opcao() {
        // Regressão de segurança: URL/flag injetada deve ser posição, não opção.
        let evil = "--load-info-json=/etc/passwd";
        let a = probe_args(evil, &None, &[]);
        let sep = a
            .iter()
            .position(|x| x == "--")
            .expect("faltou o separador --");
        assert_eq!(a.last().map(String::as_str), Some(evil));
        assert_eq!(sep, a.len() - 2);

        let p = playlist_probe_args(
            evil,
            &Some("http://127.0.0.1:8080".into()),
            &["--js-run".into()],
        );
        let sep = p
            .iter()
            .position(|x| x == "--")
            .expect("faltou o separador --");
        assert_eq!(p.last().map(String::as_str), Some(evil));
        // Opções legítimas (proxy, js) vêm antes do separador; nada depois além da URL.
        assert!(p[..sep].contains(&"--proxy".to_string()));
        assert!(p[..sep].contains(&"--js-run".to_string()));
    }
}

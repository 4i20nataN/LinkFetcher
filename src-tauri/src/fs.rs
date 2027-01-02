//! utilitários de filesystem e download para o Tauri.
//! Todos os comandos Tauri estão aqui para evitar conflitos de namespace
//! com o macro `generate_handler!`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;
#[cfg(not(target_os = "android"))]
pub(crate) mod desktop;
#[cfg(not(target_os = "android"))]
mod destination;
#[cfg(any(target_os = "android", test))]
mod mobile;
mod aux_files;
pub use aux_files::*;

use tauri::AppHandle;
#[cfg(not(target_os = "android"))]
use tauri::{Emitter, Manager};

/// Ids com `.part` a apagar ao terminar; `pause` preserva p/ resume.
static CLEANUP_INTENT: LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

fn mark_cleanup_intent(id: &str) {
    let mut g = CLEANUP_INTENT.lock().unwrap();
    // Sessão longa acumula ids de downloads já concluídos; sem teto cresce
    // para sempre (cada cancel/pause insere um).
    if g.len() > 4096 {
        g.clear();
    }
    g.insert(id.to_owned());
}

/// Consome a intenção de limpeza.
fn take_cleanup_intent(id: &str) -> bool {
    CLEANUP_INTENT.lock().unwrap().remove(id)
}

/// Últimos `Destination:` por download (p/ cleanup post-mortem e resume).
static LAST_PATHS: LazyLock<std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>> =
    LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn remember_download_path(id: &str, path: &str) {
    #[cfg(not(target_os = "android"))]
    let active = desktop::active_ids();
    #[cfg(target_os = "android")]
    let active = std::collections::HashSet::<String>::new();
    let mut g = LAST_PATHS.lock().unwrap();
    if g.len() > 1000 {
        // Os ids vivos são os que ainda precisam de tracking de caminho;
        // despejar tudo (`clear()`) matava o cleanup e o resume dos downloads
        // em andamento.
        let stale: Vec<String> = g
            .keys()
            .filter(|k| !active.contains(k.as_str()))
            .cloned()
            .collect();
        for k in stale.iter().take(stale.len() / 2) {
            g.remove(k);
        }
        if g.len() > 1000 {
            g.clear();
        }
    }
    let v = g.entry(id.to_owned()).or_default();
    if !v.contains(&path.to_owned()) {
        v.push(path.to_owned());
        if v.len() > 8 {
            v.remove(0);
        }
    }
}

fn forget_download_paths(id: &str) -> Option<Vec<String>> {
    LAST_PATHS.lock().unwrap().remove(id)
}

/// Stat best-effort p/ reconciliação (arquivo final em disco após kill).
/// Só leitura; nunca falha (ausente ou fora da pasta permitida = exists:false).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_file_stat(app: AppHandle, path: String) -> Result<serde_json::Value, String> {
    let p = path.trim().trim_matches(|c| c == '\'' || c == '"').to_owned();
    let pb = PathBuf::from(&p);
    if !destination::is_allowed_path(&app, &pb).await {
        return Ok(serde_json::json!({ "exists": false, "size": 0 }));
    }
    tokio::task::spawn_blocking(move || match std::fs::metadata(&pb) {
        Ok(m) => serde_json::json!({ "exists": m.is_file(), "size": m.len() }),
        Err(_) => serde_json::json!({ "exists": false, "size": 0 }),
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
#[tauri::command]
pub fn fs_file_stat(path: String) -> Result<serde_json::Value, String> {
    let p = path.trim().trim_matches(|c| c == '\'' || c == '"');
    match std::fs::metadata(p) {
        Ok(m) => Ok(serde_json::json!({ "exists": m.is_file(), "size": m.len() })),
        Err(_) => Ok(serde_json::json!({ "exists": false, "size": 0 })),
    }
}

/// Diretório de downloads do SO.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub fn fs_get_downloads_path(app: AppHandle) -> Result<String, String> {
    let p = app.path().download_dir().map_err(|e| format!("{:?}", e))?;
    Ok(p.to_string_lossy().into_owned())
}

/// No Android: pasta do app no armazenamento externo (sem permissão extra).
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn fs_get_downloads_path(app: AppHandle) -> Result<String, String> {
    let dir = crate::mobile_ytdlp::downloads_dir(&app).await?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Abre arquivo ou pasta no gerenciador do SO (restrito às pastas permitidas).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_open_path(app: AppHandle, target_path: String) -> Result<(), String> {
    let normalized = target_path.trim().trim_matches(|c| c == '\'' || c == '"').to_owned();
    if normalized.is_empty() {
        return Err("path vazio".into());
    }
    let path = PathBuf::from(&normalized);
    if !destination::is_allowed_path(&app, &path).await {
        return Err("Caminho fora das pastas permitidas".into());
    }
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        #[cfg(target_os = "windows")]
        let win_norm = {
            let s = normalized.replace('/', "\\");
            if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
                format!("\\\\{rest}")
            } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
                rest.to_owned()
            } else {
                s
            }
        };
        if path.exists() {
            if path.is_file() {
                #[cfg(target_os = "linux")]
                {
                    let parent = path.parent().unwrap_or(&path);
                    std::process::Command::new("xdg-open").arg(parent).spawn().map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::process::CommandExt;
                    std::process::Command::new("explorer")
                        .raw_arg(format!("/select,\"{}\"", win_norm))
                        .spawn()
                        .map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "macos")]
                {
                    std::process::Command::new("open").args(["-R", &normalized]).spawn().map_err(|e| e.to_string())?;
                }
            } else if path.is_dir() {
                #[cfg(target_os = "linux")]
                {
                    std::process::Command::new("xdg-open").arg(&normalized).spawn().map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "windows")]
                {
                    std::process::Command::new("explorer").arg(&win_norm).spawn().map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "macos")]
                {
                    std::process::Command::new("open").arg(&normalized).spawn().map_err(|e| e.to_string())?;
                }
            }
        } else if let Some(parent) = path.parent() {
            if parent.exists() {
                #[cfg(target_os = "linux")]
                {
                    std::process::Command::new("xdg-open").arg(parent).spawn().map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "windows")]
                {
                    let p_norm = parent.to_string_lossy().replace('/', "\\");
                    std::process::Command::new("explorer").arg(p_norm).spawn().map_err(|e| e.to_string())?;
                }
                #[cfg(target_os = "macos")]
                {
                    std::process::Command::new("open").arg(parent).spawn().map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// No Android: abre via intent VIEW (Kotlin).
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn fs_open_path(app: AppHandle, target_path: String) -> Result<(), String> {
    let normalized = target_path.trim().trim_matches(|c| c == '\'' || c == '"');
    if normalized.is_empty() {
        return Err("path vazio".into());
    }
    let _: serde_json::Value = crate::mobile_ytdlp::call_mobile(
        &app,
        "openFile",
        &serde_json::json!({ "path": normalized }),
    )
    .await?;
    Ok(())
}

/// Abre diálogo p/ selecionar pasta.
#[tauri::command]
pub async fn fs_select_folder(app: AppHandle, default_path: Option<String>) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let default = default_path.and_then(|p| {
            let path = PathBuf::from(p);
            if path.is_absolute() && path.exists() {
                Some(path)
            } else {
                None
            }
        }).unwrap_or_else(|| {
            app.path().download_dir().unwrap_or_else(|_| std::env::temp_dir())
        });

        let dialog = app.dialog().file().set_directory(&default);
        let (tx, rx) = tokio::sync::oneshot::channel();
        dialog.pick_folder(move |folder| {
            let _ = tx.send(folder);
        });
        match rx.await {
            Ok(Some(folder)) => {
                let path = folder.into_path().map_err(|e| e.to_string())?;
                destination::grant(&app, path).await.map(Some)
            }
            Ok(None) => Ok(None),
            Err(_) => Err("Seletor de pasta indisponível".into()),
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, default_path);
        Ok(None)
    }
}

/// Cauda de até `max` chars de um UTF-8 que pode começar/terminar no meio de
/// um caractere multibyte. Fatiar por byte (como fazia o coletor antigo)
/// panicava fora do limite de caractere.
pub fn stderr_tail(bytes: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.chars()
        .rev()
        .take(max)
        .collect::<Vec<char>>()
        .iter()
        .rev()
        .collect()
}

/// Filtra ruído de progresso do ffmpeg/stderr e mantém o erro real (máx. 500).
/// Separa por `\n` e `\r` (o ffmpeg atualiza a mesma "linha" com `\r`).
fn clean_error_message(stderr_output: &str) -> String {
    fn is_progress_noise(line: &str) -> bool {
        let l = line.trim();
        if l.is_empty() {
            return true;
        }
        (l.contains("frame=") && l.contains("fps="))
            || (l.starts_with("size=") && l.contains("time="))
            || (l.contains("bitrate=") && l.contains("speed="))
            || l.starts_with("elapsed=")
    }

    let kept: Vec<&str> = stderr_output
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !is_progress_noise(l))
        .collect();
    // Prioriza o fim (onde está a causa)
    let tail: Vec<&str> = kept
        .into_iter()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut msg = tail.join(" · ");
    if msg.is_empty() {
        // Tudo era ruído: mostra o último segmento não-vazio.
        msg = stderr_output
            .split(['\n', '\r'])
            .map(str::trim).rfind(|l| !l.is_empty())
            .unwrap_or("erro desconhecido")
            .to_owned();
    }
    for prefix in ["ERROR: ", "Error: "] {
        if let Some(rest) = msg.strip_prefix(prefix) {
            msg = rest.to_owned();
            break;
        }
    }
    if msg.chars().count() > 500 {
        msg = msg.chars().take(497).collect::<String>() + "...";
    }
    msg
}

/// Parse `MM:SS` ou `H:MM:SS` (aceita decimais) → segundos.
fn parse_section_time(t: &str) -> Option<f64> {
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let mut total = 0.0;
    let mut any = false;
    for p in t.split(':') {
        total = total * 60.0 + p.trim().parse::<f64>().ok()?;
        any = true;
    }
    if any && total.is_finite() && total >= 0.0 { Some(total) } else { None }
}

/// Parse `*INÍCIO-FIM` → segundos (`*-02:00` = do início).
fn parse_section_range(s: &str) -> Option<(Option<f64>, Option<f64>)> {
    let body = s.strip_prefix('*').unwrap_or(s);
    let (start_s, end_s) = body.split_once('-')?;
    let start = parse_section_time(start_s);
    let end = parse_section_time(end_s);
    if (!start_s.trim().is_empty() && start.is_none())
        || (!end_s.trim().is_empty() && end.is_none())
        || (start.is_none() && end.is_none())
        || end == Some(0.0)
    {
        return None;
    }
    if let (Some(st), Some(en)) = (start, end) {
        if en <= st {
            return None;
        }
    }
    Some((start, end))
}

/// Nomes temporários (nunca entregáveis; p/ eleição e limpeza).
fn is_temp_artifact_name(name: &str) -> bool {
    name.contains(".part")
        || name.ends_with(".ytdl")
        || name.ends_with(".temp")
        || name.ends_with(".tmp")
        || name.ends_with(".new")
        || name.contains(".cuttmp.")
        || name.ends_with(".cuttmp")
        || name.contains("-Frag")
}

/// Remove flags de legenda do argv (retry video-only).
fn strip_sub_flags(argv: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut skip_next = false;
    for a in argv {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--sub-langs" || a == "--sub-format" {
            skip_next = true;
            continue;
        }
        if a == "--write-subs" || a == "--write-auto-subs" || a == "--embed-subs" {
            continue;
        }
        out.push(a);
    }
    out
}

/// Retry sem legendas se o stderr citar legenda e a saída for natural (não kill).
fn should_retry_without_subs(
    params: &crate::ytdlp::args::DownloadParams,
    err_lower: &str,
    code: Option<i32>,
) -> bool {
    let asked = params.write_subs.unwrap_or(false) || params.write_auto_subs.unwrap_or(false);
    params.subs_fallback.is_none() && asked && err_lower.contains("subtitle") && code.is_some()
}

/// Retry com client android se a mídia der 403 (uma única tentativa; kill nunca entra).
fn should_retry_with_android_client(
    params: &crate::ytdlp::args::DownloadParams,
    err_lower: &str,
    code: Option<i32>,
) -> bool {
    params.client_fallback.is_none()
        && code.is_some()
        && (err_lower.contains("403") || err_lower.contains("forbidden"))
}

/// Retry com formato resiliente se o formato selecionado for incompatível (ex. Reel vertical / Facebook).
fn should_retry_with_best_format(
    params: &crate::ytdlp::args::DownloadParams,
    err_lower: &str,
    code: Option<i32>,
) -> bool {
    crate::ytdlp::args::fallback_format(params).is_some()
        && code.is_some()
        && (err_lower.contains("requested format is not available")
            || err_lower.contains("format is not available"))
}

/// Apaga temporários de um base (nunca o final); retorna quantos removeu.
fn remove_temp_variants(base: &Path) -> u32 {
    let mut removed = 0u32;
    if let Some(name) = base.file_name().and_then(|s| s.to_str()) {
        if is_temp_artifact_name(name) && std::fs::remove_file(base).is_ok() {
            removed += 1;
        }
    }
    for suffix in [".part", ".ytdl", ".temp", ".tmp", ".new"] {
        let p = PathBuf::from(format!("{}{suffix}", base.to_string_lossy()));
        if std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    // Varre `.cuttmp.*` e `-Frag*` pelo prefixo do base.
    if let (Some(parent), Some(stem)) = (
        base.parent(),
        base.file_name().and_then(|s| s.to_str()),
    ) {
        if let Ok(entries) = std::fs::read_dir(parent) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(stem)
                    && name.len() > stem.len()
                    && (name.contains(".cuttmp.") || name.contains("-Frag"))
                    && std::fs::remove_file(e.path()).is_ok()
                {
                    removed += 1;
                }
            }
        }
    }
    removed
}

/// Spawna yt-dlp com argv canônico, emite progresso e retorna o arquivo final.
/// Recorte baixa cheio e corta local com ffmpeg (sem `--download-sections` remoto).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_download(
    app: AppHandle,
    options: Option<crate::ytdlp::args::DownloadParams>,
    params: Option<crate::ytdlp::args::DownloadParams>,
    payload: Option<crate::ytdlp::args::DownloadParams>,
) -> Result<String, String> {
    let params = options
        .or(params)
        .or(payload)
        .ok_or_else(|| "Nenhum parâmetro fornecido para download (esperado options, params ou payload)".to_string())?;
    let mut job = desktop::Job::start(&params.id)?;
    let id = params.id.clone();
    let result = download_attempt(&app, &mut job, params).await;
    if let Err(message) = &result {
        if take_cleanup_intent(&id) {
            if let Some(paths) = forget_download_paths(&id) {
                let _ = tokio::task::spawn_blocking(move || {
                    for path in paths {
                        remove_temp_variants(Path::new(&path));
                    }
                }).await;
            }
        }
        let _ = app.emit(
            "yt-dlp-progress",
            &serde_json::json!({ "id": id, "type": "error", "message": message }),
        );
    }
    result
}

#[cfg(not(target_os = "android"))]
async fn download_attempt(
    app: &AppHandle,
    job: &mut desktop::Job,
    params: crate::ytdlp::args::DownloadParams,
) -> Result<String, String> {
    job.check()?;
    let ytdlp_bin = crate::ytdlp::binary::ytdlp_path(app)?;
    let ffmpeg_bin = crate::ytdlp::binary::ffmpeg_path(app)
        .ok()
        .filter(|p| p.is_file());
    let output_dir = destination::directory(app, params.output_dir.as_deref()).await?;
    tokio::fs::create_dir_all(&output_dir).await.map_err(|e| e.to_string())?;

    let mut argv = crate::ytdlp::args::build_args(&params, &output_dir, ffmpeg_bin.as_deref());
    // Recorte: sem `--download-sections` remoto (lento/403, sem progresso).
    let wants_cut = params
        .download_sections
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    let section_range: Option<(Option<f64>, Option<f64>)> = params
        .download_sections
        .as_deref()
        .and_then(parse_section_range);
    if wants_cut {
        if section_range.is_none() {
            return Err("Intervalo de recorte inválido".into());
        }
        let mut stripped = Vec::with_capacity(argv.len());
        let mut skip_next = false;
        for a in argv {
            if skip_next {
                skip_next = false;
                continue;
            }
            if a == "--download-sections" {
                skip_next = true;
                continue;
            }
            stripped.push(a);
        }
        argv = stripped;
    }
    // Retry video-only: com `subs_fallback`, remove as flags de legenda.
    if params.subs_fallback.is_some() {
        eprintln!("[ytdlp_download] retry sem legendas");
        argv = strip_sub_flags(argv);
    }
    // Runtime JS antes da URL (após o `--`) p/ extração moderna.
    {
        let js = crate::ytdlp::binary::js_runtime_args();
        if !js.is_empty() {
            let url_arg = argv.pop();
            let sep = if argv.last().is_some_and(|s| s == "--") {
                argv.pop()
            } else {
                None
            };
            argv.extend(js);
            if let Some(s) = sep {
                argv.push(s);
            }
            if let Some(u) = url_arg {
                argv.push(u);
            }
        }
    }
    let mut cmd = tokio::process::Command::new(ytdlp_bin);
    cmd.args(&argv);

    // Prova de vida imediata p/ o card não ficar em 0% mudo.
    let _ = app.emit(
        "yt-dlp-progress",
        &serde_json::json!({ "id": params.id, "type": "activity", "kind": "starting" }),
    );

    let download_id = params.id.clone();
    let mut output = desktop::Output::default();
    let mut subtitle_written = false;
    // Portão por tempo (250ms) + conteúdo (Δ% >= 0.2 ou 100%): sem o filtro de
    // conteúdo, 10 downloads concorrentes emitiam ~40 IPC/s e cada emit vira
    // JSON + deserialize na main thread do WebView (jank no scroll).
    let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_pct = f64::NAN;

    let (status, stderr_output) = job.run(&mut cmd, |trimmed| {
        if let Some(json) = trimmed.strip_prefix("LF_FINAL=") {
            output.record(json);
            return;
        }
        if let Some(prog) = parse_progress(trimmed) {
            let moved = last_pct.is_nan()
                || (prog.percent - last_pct).abs() >= 0.2
                || prog.percent >= 100.0;
            if moved && progress_emit_due(Some(last_emit), std::time::Instant::now()) {
                last_emit = std::time::Instant::now();
                last_pct = prog.percent;
                let progress_event = serde_json::json!({
                    "id": download_id,
                    "type": "progress",
                    "percent": prog.percent,
                    "speed": prog.speed.to_string(),
                    "eta": prog.eta.to_string(),
                    "downloaded": prog.downloaded,
                    "total": prog.total,
                });
                let _ = app.emit("yt-dlp-progress", &progress_event);
            }
        } else if let Some(dest) = parse_destination(trimmed) {
            if Path::new(&dest).parent() != Some(&output_dir) { return; }
            remember_download_path(&download_id, &dest);
            // Frontend persiste na hora: kill depois daqui ainda reconcilia.
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "destination", "path": dest }),
            );
        } else if let Some(merged) = parse_merge(trimmed) {
            if Path::new(&merged).parent() != Some(&output_dir) { return; }
            remember_download_path(&download_id, &merged);
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "destination", "path": merged }),
            );
            // Merge: sinaliza `processing` (fase silenciosa).
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "processing" }),
            );
        } else if is_postprocess_line(trimmed) {
            // Pós-processamento: sinaliza `processing` (frontend dedupa).
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "processing" }),
            );
        } else if let Some((cur, tot)) = parse_fragment(trimmed) {
            // Fragmentos sem % (HLS/DASH): prova de vida com contagem.
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "activity", "kind": "fragment", "current": cur, "total": tot }),
            );
        } else if parse_retry_signal(trimmed) {
            // Retry de rede: sinaliza `retry` (cauda sem progresso).
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "activity", "kind": "retry" }),
            );
        } else if parse_subtitle_path(trimmed).is_some() {
            subtitle_written = true;
        } else if trimmed.contains("Extracting URL:") {
            // Extração sem %: sinaliza `extracting`.
            let _ = app.emit(
                "yt-dlp-progress",
                &serde_json::json!({ "id": download_id, "type": "activity", "kind": "extracting" }),
            );
        }
    }).await?;
    job.check()?;
    if !status.success() {
        let err_msg = if !stderr_output.trim().is_empty() {
            clean_error_message(&stderr_output)
        } else {
            format!("yt-dlp encerrou com status {:?}", status.code())
        };
        // Falha citando legenda = acessório; re-executa sem as flags (uma vez).
        if should_retry_without_subs(&params, &err_msg.to_lowercase(), status.code()) {
            eprintln!("[ytdlp_download] subs falharam; repetindo sem legendas");
            let mut retry_params = params;
            retry_params.subs_fallback = Some(err_msg);
            return Box::pin(download_attempt(app, job, retry_params)).await;
        }
        // 403 na mídia = pool bloqueado; re-executa com client android (com resume).
        if should_retry_with_android_client(&params, &err_msg.to_lowercase(), status.code()) {
            eprintln!("[ytdlp_download] 403 na mídia; repetindo com player_client=android");
            let mut retry_params = params;
            retry_params.client_fallback = Some("android".to_owned());
            return Box::pin(download_attempt(app, job, retry_params)).await;
        }
        // Formato indisponível (vídeo vertical/facebook/filtro estrito): re-executa com formato resiliente.
        if should_retry_with_best_format(&params, &err_msg.to_lowercase(), status.code()) {
            eprintln!("[ytdlp_download] formato indisponível; repetindo com formato resiliente");
            let mut retry_params = params;
            retry_params.format = Some(if retry_params.audio_only.unwrap_or(false) {
                "bestaudio/best".to_owned()
            } else {
                "bestvideo+bestaudio/best".to_owned()
            });
            return Box::pin(download_attempt(app, job, retry_params)).await;
        }
        return Err(err_msg);
    }

    let (path, length) = output.resolve(&output_dir).await?;
    let (final_path, size) = if let Some((start, end)) = section_range {
        let _ = app.emit(
            "yt-dlp-progress",
            &serde_json::json!({ "id": download_id, "type": "processing" }),
        );
        let ffmpeg = ffmpeg_bin.unwrap_or_else(|| PathBuf::from("ffmpeg"));
        desktop::cut(job, &ffmpeg, &path, start, end).await?
    } else {
        job.commit()?;
        (path, length)
    };

    // Aviso de legendas (não é erro): retry sem elas ou recorte com sidecar.
    let sub_warning: Option<String> =
        if let Some(reason) = params.subs_fallback.as_deref() {
            Some(format!("Legendas indisponíveis ({reason}); vídeo salvo sem elas"))
        } else if wants_cut
            && subtitle_written
            && !params.embed_subs.unwrap_or(false)
            && (params.write_subs.unwrap_or(false)
                || params.write_auto_subs.unwrap_or(false))
        {
            Some(
                "Legendas laterais cobrem o vídeo completo (o recorte aplica-se só ao vídeo)"
                    .to_owned(),
            )
        } else {
            None
        };
    let complete_event = serde_json::json!({
        "id": download_id,
        "type": "complete",
        "filePath": final_path,
        "size": size,
        "subWarning": sub_warning,
    });
    let _ = app.emit("yt-dlp-progress", &complete_event);
    // Sucesso: descarta rastreio de parciais.
    let _ = forget_download_paths(&download_id);
    let _ = take_cleanup_intent(&download_id);
    Ok(final_path)
}

/// Resposta do `execute` Kotlin; alias garante o `filePath` camelCase.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileExecuteResult {
    #[serde(default)]
    sub_warning: Option<String>,
    #[serde(default, alias = "file_path")]
    file_path: Option<String>,
    #[serde(default, alias = "public_uri")]
    public_uri: Option<String>,
    // `size` é só conferência (a UI usa o evento `complete`).
    #[serde(default)]
    #[allow(dead_code)]
    size: u64,
}

#[cfg(test)]
mod mobile_contract_tests {
    use super::MobileExecuteResult;

    /// Contrato FFI com `YtDlpPlugin.kt`: o `invoke.resolve` entrega chaves
    /// camelCase (`filePath`). Regressão de 2026-09-30: sem o alias, o campo
    /// vinha `None` e download concluído virava "sem arquivo final".
    #[test]
    fn execute_result_parses_kotlin_camel_case() {
        let raw = r#"{"filePath": "/dl/video.mp3", "size": 12345}"#;
        let r: MobileExecuteResult = serde_json::from_str(raw).expect("parse");
        assert_eq!(r.file_path.as_deref(), Some("/dl/video.mp3"));
        assert_eq!(r.size, 12345);
    }

    #[test]
    fn execute_result_tolerates_missing_fields() {
        let r: MobileExecuteResult = serde_json::from_str("{}").expect("parse");
        assert!(r.file_path.is_none());
    }
}

/// `ytdlp_download` no Android: argv canônico via plugin Kotlin.
/// Sem `--progress-template`/`--ffmpeg-location`; `download_sections` nativo.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_download(
    app: AppHandle,
    options: Option<crate::ytdlp::args::DownloadParams>,
    params: Option<crate::ytdlp::args::DownloadParams>,
    payload: Option<crate::ytdlp::args::DownloadParams>,
) -> Result<MobileExecuteResult, String> {
    let params = options
        .or(params)
        .or(payload)
        .ok_or_else(|| "Nenhum parâmetro fornecido para download (esperado options, params ou payload)".to_string())?;
    let mut job = mobile::Job::start(&params.id)?;
    let output_dir = crate::mobile_ytdlp::downloads_dir(&app).await?;
    job.check()?;
    let mut argv = crate::ytdlp::args::build_args(&params, &output_dir, None);
    strip_mobile_unsupported(&mut argv);
    let filters_dropped = params.normalize_audio.unwrap_or(false)
        || params.video_sharpen.as_deref().is_some_and(|s| !s.is_empty() && s != "none");
    // Um único job Kotlin contém os retries: o primeiro erro recuperável
    // não pode finalizar a UI ou disparar uma notificação de falha.
    let payload = serde_json::json!({
        "argv": argv,
        "processId": params.id,
        "url": params.url,
        "warnFilters": filters_dropped,
        "retryWithoutSubs": params.write_subs.unwrap_or(false)
            || params.write_auto_subs.unwrap_or(false) || params.embed_subs.unwrap_or(false),
        "fallbackFormat": crate::ytdlp::args::fallback_format(&params),
        "title": params.title.as_deref().unwrap_or(""),
        "publicSubdir": params.mobile_public_subdir.as_deref().unwrap_or("LinkFetcher"),
    });
    let result: MobileExecuteResult = job.run(
        crate::mobile_ytdlp::call_mobile(&app, "execute", payload),
        |cleanup| crate::mobile_ytdlp::cancel_mobile(&app, &params.id, cleanup)
    ).await?;
    if result.file_path.as_deref().is_none_or(str::is_empty) {
        return Err("download concluído sem arquivo final".into());
    }
    Ok(result)
}

/// Remove do argv o sem-suporte no mobile (progress-template, ffmpeg-location, `--ppa`).
#[cfg(target_os = "android")]
fn strip_mobile_unsupported(argv: &mut Vec<String>) {
    let mut out = Vec::with_capacity(argv.len());
    let mut skip_next = false;
    for a in argv.drain(..) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--progress-template" || a == "--ffmpeg-location" || a == "--ppa" {
            skip_next = true;
            continue;
        }
        if a == crate::ytdlp::args::PROGRESS_TEMPLATE {
            continue;
        }
        out.push(a);
    }
    *argv = out;
}

/// Cancela download ativo; `cleanup=true` apaga os `.part` ao terminar.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_cancel(
    options: Option<serde_json::Value>,
    params: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
    id: Option<String>,
    cleanup: Option<bool>,
) -> Result<(), String> {
    // `cleanup` pode vir top-level ou aninhado.
    let nested_cleanup = options
        .as_ref()
        .or(params.as_ref())
        .or(payload.as_ref())
        .and_then(|v| v.get("cleanup").and_then(|c| c.as_bool()))
        .unwrap_or(false);
    let want_cleanup = cleanup.unwrap_or(false) || nested_cleanup;
    let resolved_id = if let Some(s) = id {
        s
    } else if let Some(ref opts) = options.or(params).or(payload) {
        if let Some(s) = opts.as_str() {
            s.to_owned()
        } else if let Some(id_val) = opts.get("id").and_then(|v| v.as_str()) {
            id_val.to_owned()
        } else {
            return Err("ID de download inválido para cancelamento".into());
        }
    } else {
        return Err("Nenhum ID fornecido para cancelamento".into());
    };

    if desktop::cancel(&resolved_id, want_cleanup) {
        Ok(())
    } else {
        Err("Nenhum download ativo com esse id".into())
    }
}

/// `ytdlp_cancel` no Android via Kotlin; `cleanup=true` apaga os `.part`.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_cancel(
    app: AppHandle,
    options: Option<serde_json::Value>,
    params: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
    id: Option<String>,
    cleanup: Option<bool>,
) -> Result<(), String> {
    let nested_cleanup = options
        .as_ref()
        .or(params.as_ref())
        .or(payload.as_ref())
        .and_then(|v| v.get("cleanup").and_then(|c| c.as_bool()))
        .unwrap_or(false);
    let want_cleanup = cleanup.unwrap_or(false) || nested_cleanup;
    let resolved_id = if let Some(s) = id {
        s
    } else if let Some(ref opts) = options.or(params).or(payload) {
        if let Some(s) = opts.as_str() {
            s.to_owned()
        } else if let Some(id_val) = opts.get("id").and_then(|v| v.as_str()) {
            id_val.to_owned()
        } else {
            return Err("ID de download inválido para cancelamento".into());
        }
    } else {
        return Err("Nenhum ID fornecido para cancelamento".into());
    };

    if !mobile::cancel(&resolved_id, want_cleanup) {
        // Buscas e processos nativos que sobreviveram a uma recarga da UI.
        crate::mobile_ytdlp::cancel_mobile(&app, &resolved_id, want_cleanup).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn ytdlp_clear_cache(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let _: serde_json::Value = crate::mobile_ytdlp::call_mobile(
            &app, "clearInfoCache", serde_json::json!({}),
        ).await?;
    }
    #[cfg(not(target_os = "android"))]
    let _ = app;
    Ok(())
}

/// Disparo de update (APK) no Android via Kotlin; fora dele, erro.
/// Rota via Rust (não invoke direto do JS): usa o transporte provado
/// (o mesmo de probe/execute), imune a falha de dispatch no WebView.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_update_download(
    app: AppHandle,
    options: Option<serde_json::Value>,
    params: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
) -> Result<String, String> {
    let opts = options
        .as_ref()
        .or(params.as_ref())
        .or(payload.as_ref());
    let url = opts
        .and_then(|v| v.get("url").and_then(|u| u.as_str()))
        .unwrap_or("");
    let file = opts
        .and_then(|v| v.get("fileName").and_then(|f| f.as_str()))
        .unwrap_or("");
    if url.is_empty() || file.is_empty() {
        return Err("URL ou nome de APK ausentes".into());
    }
    let res: serde_json::Value = crate::mobile_ytdlp::call_mobile(
        &app,
        "updateDownload",
        &serde_json::json!({ "url": url, "fileName": file }),
    )
    .await?;
    let id = res
        .get("downloadId")
        .and_then(|v| v.as_i64())
        .map(|n| n.to_string())
        .unwrap_or_default();
    eprintln!("[ytdlp_update_download] enfileirado id={id}");
    Ok(id)
}

/// Fora do Android: sem DownloadManager (erro explícito).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_update_download() -> Result<String, String> {
    Err("update_download suportado só no Android".into())
}

/// Reconciliação pós-background no Android; retorna o JSON cru do Kotlin.
/// `unknown` = sem registro (engine não age).
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_job_state(
    app: AppHandle,
    options: Option<serde_json::Value>,
    params: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
    id: Option<String>,
) -> Result<serde_json::Value, String> {
    let resolved_id = if let Some(s) = id {
        s
    } else if let Some(ref opts) = options.or(params).or(payload) {
        if let Some(s) = opts.as_str() {
            s.to_owned()
        } else if let Some(id_val) = opts.get("id").and_then(|v| v.as_str()) {
            id_val.to_owned()
        } else {
            return Err("Nenhum ID fornecido para job_state".into());
        }
    } else {
        return Err("Nenhum ID fornecido para job_state".into());
    };
    crate::mobile_ytdlp::job_state_mobile(&app, &resolved_id).await
}

/// Fora do Android: sem registro de jobs (erro explícito).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_job_state() -> Result<serde_json::Value, String> {
    Err("job_state suportado só no Android".into())
}

/// Progresso do job no Android p/ poll do engine; fora dele, erro.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_job_progress(
    app: AppHandle,
    options: Option<serde_json::Value>,
    params: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
    id: Option<String>,
) -> Result<serde_json::Value, String> {
    let resolved_id = if let Some(s) = id {
        s
    } else if let Some(ref opts) = options.or(params).or(payload) {
        if let Some(s) = opts.as_str() {
            s.to_owned()
        } else if let Some(id_val) = opts.get("id").and_then(|v| v.as_str()) {
            id_val.to_owned()
        } else {
            return Err("Nenhum ID fornecido para job_progress".into());
        }
    } else {
        return Err("Nenhum ID fornecido para job_progress".into());
    };
    crate::mobile_ytdlp::job_progress_mobile(&app, &resolved_id).await
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_job_progress() -> Result<serde_json::Value, String> {
    Err("job_progress suportado só no Android".into())
}

/// Apaga temporários (`.part`, `-Frag*`); só dentro dos downloads; idempotente.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_cleanup(
    app: AppHandle,
    id: Option<String>,
    #[allow(non_snake_case)] filePath: Option<String>,
) -> Result<serde_json::Value, String> {
    if id.is_none() && filePath.is_none() {
        return Err("Nenhum id ou filePath fornecido para limpeza".into());
    }
    // A tarefa ainda ativa é a única responsável por remover seus parciais.
    // A UI pode enviar cleanup ao mesmo tempo em que pede cancelamento.
    if id.as_ref().is_some_and(|id| desktop::active_ids().contains(id)) {
        return Ok(serde_json::json!({ "success": true, "cleaned": 0 }));
    }
    let mut targets = std::collections::HashSet::new();
    if let Some(fp) = filePath {
        targets.insert(PathBuf::from(fp));
    }
    if let Some(id) = id {
        if let Some(paths) = forget_download_paths(&id) {
            targets.extend(paths.into_iter().map(PathBuf::from));
        }
    }
    let mut allowed = Vec::new();
    for path in targets {
        let parent = path.parent().and_then(Path::to_str).ok_or("Pasta inválida")?;
        if destination::directory(&app, Some(parent))
            .await
            .is_ok_and(|dir| destination::same_path(&dir, Path::new(parent)))
        {
            allowed.push(path);
        }
    }
    let cleaned = tokio::task::spawn_blocking(move || {
        allowed.iter().map(|path| remove_temp_variants(path)).sum::<u32>()
    }).await.map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "success": true, "cleaned": cleaned }))
}

/// O plugin resolve a área privada pelo id e aguarda a liberação da tentativa.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_cleanup(
    app: AppHandle,
    id: String,
) -> Result<serde_json::Value, String> {
    crate::mobile_ytdlp::call_mobile(&app, "cleanupParts", serde_json::json!({ "id": id })).await
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ParsedProgress {
    pub percent: f64,
    pub speed: f64,
    pub eta: f64,
    pub downloaded: u64,
    pub total: u64,
}

fn parse_speed_str(s: &str) -> f64 {
    let s = s.trim();
    if let Some(val) = s.strip_suffix("GiB/s") {
        val.trim().parse::<f64>().unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0
    } else if let Some(val) = s.strip_suffix("MiB/s") {
        val.trim().parse::<f64>().unwrap_or(0.0) * 1024.0 * 1024.0
    } else if let Some(val) = s.strip_suffix("KiB/s") {
        val.trim().parse::<f64>().unwrap_or(0.0) * 1024.0
    } else if let Some(val) = s.strip_suffix("B/s") {
        val.trim().parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    }
}

fn parse_eta_str(s: &str) -> f64 {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() == 2 {
        let m = parts[0].parse::<f64>().unwrap_or(0.0);
        let sec = parts[1].parse::<f64>().unwrap_or(0.0);
        m * 60.0 + sec
    } else if parts.len() == 3 {
        let h = parts[0].parse::<f64>().unwrap_or(0.0);
        let m = parts[1].parse::<f64>().unwrap_or(0.0);
        let sec = parts[2].parse::<f64>().unwrap_or(0.0);
        h * 3600.0 + m * 60.0 + sec
    } else {
        0.0
    }
}

/// Parse das linhas de progresso (`LF_PROG:`, `download:` ou genérico com `|`).
pub fn parse_progress(line: &str) -> Option<ParsedProgress> {
    let payload = if let Some(rest) = line.strip_prefix("LF_PROG:") {
        rest
    } else if let Some(rest) = line.strip_prefix("download:LF_PROG:") {
        rest
    } else if let Some(rest) = line.strip_prefix("download:") {
        rest
    } else if line.contains('|') && (line.contains('%') || line.contains("MiB/s") || line.contains("KiB/s")) {
        line
    } else {
        return None;
    };

    let parts: Vec<&str> = payload.split('|').collect();
    if parts.is_empty() {
        return None;
    }

    let pct_str = parts[0].trim().trim_end_matches('%').trim();
    let percent = pct_str.parse::<f64>().unwrap_or(0.0);

    let speed = if parts.len() > 1 {
        let s = parts[1].trim();
        if s == "NA" || s == "Unknown" {
            0.0
        } else if let Ok(val) = s.parse::<f64>() {
            val
        } else {
            parse_speed_str(s)
        }
    } else {
        0.0
    };

    let eta = if parts.len() > 2 {
        let s = parts[2].trim();
        if s == "NA" || s == "Unknown" {
            0.0
        } else if let Ok(val) = s.parse::<f64>() {
            val
        } else {
            parse_eta_str(s)
        }
    } else {
        0.0
    };

    let downloaded = if parts.len() > 3 {
        parts[3].trim().parse::<u64>().unwrap_or(0)
    } else {
        0
    };

    let total = if parts.len() > 4 {
        parts[4].trim().parse::<u64>().unwrap_or(0)
    } else {
        0
    };

    Some(ParsedProgress {
        percent,
        speed,
        eta,
        downloaded,
        total,
    })
}

/// Caminho da legenda sidecar (`Writing video subtitles to:`).
pub fn parse_subtitle_path(line: &str) -> Option<String> {
    if let Some(idx) = line.find("Writing video subtitles to: ") {
        return Some(line[idx + "Writing video subtitles to: ".len()..].trim().to_owned());
    }
    None
}

pub fn parse_destination(line: &str) -> Option<String> {
    if let Some(idx) = line.find("Destination: ") {
        return Some(line[idx + "Destination: ".len()..].trim().to_owned());
    }
    None
}

/// Portão por tempo (250ms); sem olhar conteúdo. Função pura p/ teste.
fn progress_emit_due(
    last_emit: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    match last_emit {
        None => true,
        Some(t) => now.duration_since(t) >= std::time::Duration::from_millis(250),
    }
}

/// Pós-processamento silencioso (merge/recode); sem sinal a UI congela. Função pura p/ teste.
fn is_postprocess_line(line: &str) -> bool {
    line.starts_with("[ExtractAudio]")
        || line.starts_with("[VideoRemuxer]")
        || line.starts_with("[VideoConverter]")
        || line.starts_with("[Merger]")
}

/// Caminho do merge (`Merging formats into "..."`).
pub fn parse_merge(line: &str) -> Option<String> {
    let p = "Merging formats into \"";
    if let Some(idx) = line.find(p) {
        let rest = &line[idx + p.len()..];
        if let Some(end) = rest.find('"') {
            return Some(rest[..end].to_owned());
        }
    }
    None
}

/// Fragmento HLS/DASH (`Downloading fragment 12 of 120`): download sem %
/// nenhum — sem este sinal a UI congela em 0% até o merge. Função pura.
fn parse_fragment(line: &str) -> Option<(u64, u64)> {
    let p = "[download] Downloading fragment ";
    let rest = line.trim().strip_prefix(p)?;
    let (cur, tot) = rest.split_once(" of ")?;
    Some((cur.trim().parse().ok()?, tot.trim().parse().ok()?))
}

/// Retry de fragmento/rede do yt-dlp; sem ele o card congela no fim. Função pura p/ teste.
pub fn parse_retry_signal(line: &str) -> bool {
    line.contains("Retrying fragment ")
        || line.contains("Retrying (")
        || (line.contains("Sleeping ") && line.contains(" seconds"))
}

/// Eleição do arquivo final p/ reconciliação (botão Verificar Lista + boot).
/// O `destination` guardado no frontend pode estar obsoleto: merge trocou o
/// container, retry renomeou com sufixo. Elege pelo mesmo radical no
/// diretório do hint, ignorando temporários (.part, -Frag, .cuttmp…).
/// Prefere mesmo radical (container trocado) a prefixo (sufixo de retry).
/// `hasPart` acusa parcial em voo com o mesmo radical: com ele, nunca curar.
/// Retorna null quando nada é elegível. Só leitura.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_elect_finished(app: AppHandle, hint_path: String) -> Result<serde_json::Value, String> {
    let pb = PathBuf::from(&hint_path);
    if !destination::is_allowed_path(&app, &pb).await {
        return Ok(serde_json::Value::Null);
    }
    tokio::task::spawn_blocking(move || elect_finished_sync(&hint_path))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(target_os = "android")]
#[tauri::command]
pub fn fs_elect_finished(hint_path: String) -> Result<serde_json::Value, String> {
    elect_finished_sync(&hint_path)
}

fn elect_finished_sync(hint_path: &str) -> Result<serde_json::Value, String> {
    let hint = PathBuf::from(hint_path);
    let parent = match hint.parent() {
        Some(p) => p.to_path_buf(),
        None => return Ok(serde_json::Value::Null),
    };
    let stem = match hint.file_stem().and_then(|s| s.to_str()) {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => return Ok(serde_json::Value::Null),
    };
    let entries: Vec<PathBuf> = match std::fs::read_dir(&parent) {
        Ok(r) => r.flatten().map(|e| e.path()).collect(),
        Err(_) => return Ok(serde_json::Value::Null),
    };
    let mut best_same: Option<(SystemTime, PathBuf, u64)> = None;
    let mut best_prefix: Option<(SystemTime, PathBuf, u64)> = None;
    let mut has_part = false;
    for e in &entries {
        let name = match e.file_name().and_then(|s| s.to_str()) {
            Some(n) => n.to_owned(),
            None => continue,
        };
        let entry_stem = e.file_stem().and_then(|s| s.to_str());
        let same_stem = if cfg!(windows) {
            entry_stem.is_some_and(|s| s.eq_ignore_ascii_case(&stem))
        } else {
            entry_stem == Some(stem.as_str())
        };
        let prefix = if cfg!(windows) {
            name.len() > stem.len() && name.to_lowercase().starts_with(&stem.to_lowercase())
        } else {
            name.starts_with(stem.as_str()) && name.len() > stem.len()
        };
        if is_temp_artifact_name(&name) {
            if same_stem || prefix {
                has_part = true;
            }
            continue;
        }
        let m = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !m.is_file() || m.len() == 0 {
            continue;
        }
        let t = match m.modified() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let slot = if same_stem {
            &mut best_same
        } else if prefix {
            &mut best_prefix
        } else {
            continue;
        };
        if slot.as_ref().is_none_or(|(lt, _, _)| t > *lt) {
            *slot = Some((t, e.clone(), m.len()));
        }
    }
    match best_same.or(best_prefix) {
        Some((_, p, size)) => Ok(serde_json::json!({
            "path": p.to_string_lossy(),
            "size": size,
            "hasPart": has_part,
        })),
        None => Ok(serde_json::Value::Null),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_tail_nao_parte_caractere_multibyte_nao_panic() {
        // Regressão: o coletor antigo fatiava por byte (`len() - 4000`) e
        // panicava fora do limite de caractere com acento/CJK — o panic morria
        // no join e a causa real do erro sumia.
        let nasty = "ERRO: título acentuado 日本語ファイル名 🎬 ".repeat(400);
        let bytes = nasty.as_bytes();
        let tail = stderr_tail(bytes, 4000);
        assert!(tail.chars().count() <= 4000);
        assert!(tail.contains("日本語"));
        // Slice no meio de um char (bytes crus truncados) também não panic.
        let cut = &bytes[..bytes.len() - 1];
        let _ = stderr_tail(cut, 10);
        assert_eq!(stderr_tail("abc".as_bytes(), 2), "bc");
    }

    #[test]
    fn clean_error_drops_ffmpeg_progress_noise() {
        let stderr = "frame=  100 fps=112 q=-1.0 size= 1000KiB time=00:00:05.00 bitrate=1500kbits/s speed=1.8x\n\
            elapsed=0:00:05.00 frame=100 fps=112 q=-1.0\n\
            [info] downloading\n\
            ERROR: Postprocessing: Something broke badly\n";
        let msg = clean_error_message(stderr);
        assert!(!msg.contains("frame="), "{msg}");
        assert!(msg.contains("Something broke badly"), "{msg}");
    }

    #[test]
    fn clean_error_falls_back_when_only_noise() {
        let stderr = "frame= 1 fps=1 q=-1.0\nsize= 10KiB time=00:00:01.00\n";
        let msg = clean_error_message(stderr);
        assert!(!msg.is_empty());
    }

    #[test]
    fn clean_error_splits_cr_joined_ffmpeg_noise() {
        // ffmpeg com stderr em pipe separa updates de status com `\r`: sem
        // split, tudo vira uma mega-linha e a causa real se perde (ou o ruído
        // vaza inteiro como "mensagem de erro").
        let stderr = "frame=  100 fps=112 q=-1.0 size= 1000KiB time=00:00:05.00 bitrate=1500kbits/s speed=1.8x\r\
            frame=  200 fps=115 q=-1.0 size= 2000KiB time=00:00:10.00 bitrate=1600kbits/s speed=1.9x\r\
            [https @ 0x1] HTTP error 403 Forbidden\n\
            Error opening input files: Server returned 403 Forbidden (access denied)\n\
            ERROR: ffmpeg exited with code 8\n";
        let msg = clean_error_message(stderr);
        assert!(!msg.contains("frame="), "{msg}");
        assert!(!msg.contains("bitrate="), "{msg}");
        assert!(msg.contains("403 Forbidden"), "{msg}");
    }

    #[test]
    fn clean_error_all_noise_falls_back_to_short_segment() {
        let stderr = "frame= 1 fps=1 q=-1.0 size= 10KiB time=00:00:01.00 bitrate=9kbits/s speed=1x\rframe= 2 fps=1 q=-1.0 size= 20KiB time=00:00:02.00";
        let msg = clean_error_message(stderr);
        assert!(!msg.contains('\r'), "{msg}");
        assert!(msg.chars().count() <= 500, "{msg}");
    }

    #[test]
    fn postprocess_lines_detected_for_processing_signal() {
        // Fase silenciosa do yt-dlp (merge/recode/extract): sem este sinal a
        // UI congela no último % com velocidade fantasma ("travado").
        // UI congela no último % com velocidade fantasma ("travado").
        assert!(is_postprocess_line("[Merger] Merging formats into \"a.mp4\""));
        assert!(is_postprocess_line("[ExtractAudio] Destination: a.mp3"));
        assert!(is_postprocess_line("[VideoRemuxer] Not remuxing"));
        assert!(is_postprocess_line("[VideoConverter] Converting"));
        assert!(!is_postprocess_line("[download]  95.5% of 11.50MiB at 17.40MiB/s"));
        assert!(!is_postprocess_line("[info] Test"));
        assert!(!is_postprocess_line(""));
    }

    #[test]
    fn retry_lines_detected_for_activity_signal() {
        // Cauda silenciosa (fragmentos 429/403 com backoff): formatos
        // oficiais de RetryManager.report_retry — sem este sinal o card
        // congela na última % ("para no final").
        assert!(parse_retry_signal("[download] Got error: HTTP Error 429: Too Many Requests. Retrying fragment 12 (3/10)..."));
        assert!(parse_retry_signal("[download] Got error: HTTP Error 403: Forbidden. Retrying (2/10)..."));
        assert!(parse_retry_signal("Sleeping 2.00 seconds ..."));
        assert!(!parse_retry_signal("download:LF_PROG:86.7%|29.7MiB|NA|10000000|11500000"));
        assert!(!parse_retry_signal("[Merger] Merging formats into \"a.mp4\""));
        assert!(!parse_retry_signal("[download] Destination: /dl/a.mp4"));
        assert!(!parse_retry_signal(""));
    }

    #[test]
    fn fragment_lines_yield_activity_counts() {
        assert_eq!(
            parse_fragment("[download] Downloading fragment 12 of 120"),
            Some((12, 120))
        );
        assert_eq!(parse_fragment("[download] Downloading fragment 1 of 1"), Some((1, 1)));
        assert_eq!(parse_fragment("download:LF_PROG:86.7%|29.7MiB|NA|10000000|11500000"), None);
        assert_eq!(parse_fragment("[Merger] Merging formats into \"a.mp4\""), None);
        assert_eq!(parse_fragment(""), None);
    }

    #[test]
    fn progress_emit_due_time_only() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        // Sem emissão anterior: sempre emite (primeira linha nunca é engolida).
        assert!(progress_emit_due(None, now));
        // Janela fechada (<250ms): segura, qualquer que seja o conteúdo.
        assert!(!progress_emit_due(Some(now), now));
        assert!(!progress_emit_due(
            Some(now.checked_sub(Duration::from_millis(100)).unwrap()),
            now
        ));
        // Janela aberta (>=250ms): emite.
        assert!(progress_emit_due(
            Some(now.checked_sub(Duration::from_millis(250)).unwrap()),
            now
        ));
        assert!(progress_emit_due(
            Some(now.checked_sub(Duration::from_secs(5)).unwrap()),
            now
        ));
    }

    #[test]
    fn parse_section_range_formats() {
        assert_eq!(
            parse_section_range("*01:00-02:00"),
            Some((Some(60.0), Some(120.0)))
        );
        assert_eq!(
            parse_section_range("*1:02:03-2:00:00"),
            Some((Some(3723.0), Some(7200.0)))
        );
        assert_eq!(parse_section_range("*01:00-"), Some((Some(60.0), None)));
        assert_eq!(parse_section_range("*-02:00"), Some((None, Some(120.0))));
        // Degenerados: erro antes de iniciar o download.
        assert_eq!(parse_section_range("*abc-00:20"), None);
        assert_eq!(parse_section_range("*00:20-inf"), None);
        assert_eq!(parse_section_range("*-00:00"), None);
        assert_eq!(parse_section_range("*00:00-00:00"), None);
        assert_eq!(parse_section_range("*02:00-01:00"), None);
        assert_eq!(parse_section_range(""), None);
        assert_eq!(parse_section_range("*abc-def"), None);
    }

    #[test]
    fn temp_artifact_names_detected() {
        for n in [
            "video.mp4.part",
            "video.mp4.part-Frag12",
            "video.mp4-Frag3.part",
            "video.mp4.ytdl",
            "video.mp4.temp",
            "video.mp4.tmp",
            "yt-dlp.new",
            "video.mp4.cuttmp.mp4",
        ] {
            assert!(is_temp_artifact_name(n), "{n}");
        }
        for n in [
            "video.mp4",
            "audio.mp3",
            "subs.pt.srt",
            "thumb.webp",
            "video (1).mp4",
            "infojson.info.json",
        ] {
            assert!(!is_temp_artifact_name(n), "{n}");
        }
    }

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "linkfetcher-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remove_temp_variants_keeps_final_and_siblings() {
        let dir = unique_tmp_dir("variants");
        let base = dir.join("video.mp4");
        std::fs::write(&base, b"final").unwrap();
        std::fs::write(dir.join("video.mp4.part"), b"p").unwrap();
        std::fs::write(dir.join("video.mp4.ytdl"), b"y").unwrap();
        std::fs::write(dir.join("video.mp4.cuttmp.mp4"), b"c").unwrap();
        std::fs::write(dir.join("video.mp4-Frag7.part"), b"f").unwrap();
        // Homônimo de outro download: intocado.
        std::fs::write(dir.join("video.mp4 (1)"), b"sibling").unwrap();

        let removed = remove_temp_variants(&base);
        assert_eq!(removed, 4);
        assert!(base.is_file());
        assert!(dir.join("video.mp4 (1)").is_file());
        assert!(!dir.join("video.mp4.part").exists());
        assert!(!dir.join("video.mp4.ytdl").exists());
        assert!(!dir.join("video.mp4.cuttmp.mp4").exists());
        assert!(!dir.join("video.mp4-Frag7.part").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn remove_temp_variants_handles_part_base() {
        let dir = unique_tmp_dir("partbase");
        let part = dir.join("video.mp4.part");
        std::fs::write(&part, b"p").unwrap();
        let removed = remove_temp_variants(&part);
        assert!(removed >= 1);
        assert!(!part.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn elect_finished_prefers_same_stem_over_prefix() {
        let dir = unique_tmp_dir("elect");
        // Mesmo radical, container trocado pelo merge (.mp4 → .mkv).
        std::fs::write(dir.join("show.mkv"), b"merged").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        // Retry com sufixo: mais novo, mas só vale se não houver mesmo radical.
        std::fs::write(dir.join("show (1).mp4"), b"retry").unwrap();
        let got = elect_finished_sync(&dir.join("show.mp4").to_string_lossy()).unwrap();
        assert_eq!(got["path"].as_str().unwrap(), dir.join("show.mkv").to_string_lossy().as_ref());
        assert_eq!(got["size"].as_u64().unwrap(), 6);
        assert!(!got["hasPart"].as_bool().unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn elect_finished_reports_part_and_ignores_temps() {
        let dir = unique_tmp_dir("electpart");
        std::fs::write(dir.join("show.mp4"), b"v").unwrap();
        // .part mais novo com o mesmo radical: acusa parcial em voo.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("show.mp4.part"), b"p").unwrap();
        std::fs::write(dir.join("show.mp4-Frag3.part"), b"f").unwrap();
        let got = elect_finished_sync(&dir.join("show.webm").to_string_lossy()).unwrap();
        assert_eq!(got["path"].as_str().unwrap(), dir.join("show.mp4").to_string_lossy().as_ref());
        assert!(got["hasPart"].as_bool().unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn elect_finished_returns_null_without_match() {
        let dir = unique_tmp_dir("electnull");
        std::fs::write(dir.join("other.mp4"), b"v").unwrap();
        let got = elect_finished_sync(&dir.join("show.mp4").to_string_lossy()).unwrap();
        assert!(got.is_null());
        let got_empty = elect_finished_sync("").unwrap();
        assert!(got_empty.is_null());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn subtitle_path_parsing() {
        assert_eq!(
            parse_subtitle_path("[info] Writing video subtitles to: /dl/v.en.srt"),
            Some("/dl/v.en.srt".to_owned())
        );
        assert_eq!(parse_subtitle_path("[download] Destination: /dl/v.mp4"), None);
        assert_eq!(parse_subtitle_path(""), None);
    }

    #[test]
    fn sub_flags_stripped_keeping_rest() {
        let argv = vec![
            "--format".to_owned(),
            "best".to_owned(),
            "--write-subs".to_owned(),
            "--write-auto-subs".to_owned(),
            "--sub-langs".to_owned(),
            "en".to_owned(),
            "--sub-format".to_owned(),
            "srt".to_owned(),
            "--embed-subs".to_owned(),
            "--concurrent-fragments".to_owned(),
            "8".to_owned(),
            "https://x/y".to_owned(),
        ];
        assert_eq!(
            strip_sub_flags(argv),
            vec![
                "--format",
                "best",
                "--concurrent-fragments",
                "8",
                "https://x/y",
            ]
        );
    }

    #[test]
    fn subs_retry_eligibility() {
        use crate::ytdlp::args::DownloadParams;
        let with_subs = DownloadParams {
            write_subs: Some(true),
            ..Default::default()
        };
        // Falha citando legenda + saída natural + 1ª vez → elegível.
        assert!(should_retry_without_subs(
            &with_subs,
            "unable to download video subtitles for 'en': http error 429",
            Some(1),
        ));
        // Sem citar legenda (falha do vídeo) → não.
        assert!(!should_retry_without_subs(&with_subs, "http error 429", Some(1)));
        // Kill (sem código) → não.
        assert!(!should_retry_without_subs(
            &with_subs,
            "unable to download video subtitles for 'en'",
            None,
        ));
        // Sem legendas pedidas → não.
        assert!(!should_retry_without_subs(
            &DownloadParams::default(),
            "unable to download video subtitles for 'en'",
            Some(1),
        ));
        // Segunda vez (já com fallback) → não (evita loop).
        let second = DownloadParams {
            write_subs: Some(true),
            subs_fallback: Some("x".into()),
            ..Default::default()
        };
        assert!(!should_retry_without_subs(
            &second,
            "unable to download video subtitles for 'en'",
            Some(1),
        ));
    }

    #[test]
    fn android_retry_eligibility() {
        use crate::ytdlp::args::DownloadParams;
        // 403 na mídia + saída natural + 1ª vez → elegível.
        assert!(should_retry_with_android_client(
            &DownloadParams::default(),
            "unable to download video data: http error 403: forbidden",
            Some(1),
        ));
        // Erro sem 403 (ex. 429 de legenda) → não.
        assert!(!should_retry_with_android_client(
            &DownloadParams::default(),
            "unable to download video subtitles for 'en': http error 429",
            Some(1),
        ));
        // Kill (sem código) → não.
        assert!(!should_retry_with_android_client(
            &DownloadParams::default(),
            "unable to download video data: http error 403",
            None,
        ));
        // Segunda vez (já com fallback) → não (evita loop).
        let second = DownloadParams {
            client_fallback: Some("android".into()),
            ..Default::default()
        };
        assert!(!should_retry_with_android_client(
            &second,
            "unable to download video data: http error 403",
            Some(1),
        ));
    }

    #[test]
    fn best_format_retry_eligibility() {
        use crate::ytdlp::args::DownloadParams;
        let strict = DownloadParams {
            format: Some("bv*[height<=1080]+ba/b[height<=1080]".into()),
            ..Default::default()
        };
        // Formato pedido indisponível + saída natural → elegível.
        assert!(should_retry_with_best_format(
            &strict,
            "requested format is not available",
            Some(1),
        ));
        // Kill (sem código) → não.
        assert!(!should_retry_with_best_format(
            &strict,
            "requested format is not available",
            None,
        ));
        // Erro alheio a formato (ex. 403) → não.
        assert!(!should_retry_with_best_format(
            &strict,
            "unable to download video data: http error 403",
            Some(1),
        ));
        // Já resiliente (vídeo/áudio/best) → não (evita loop).
        for fmt in ["bestvideo+bestaudio/best", "bestaudio/best", "best"] {
            let p = DownloadParams {
                format: Some(fmt.into()),
                ..Default::default()
            };
            assert!(
                !should_retry_with_best_format(&p, "format is not available", Some(1)),
                "{fmt} não deveria repetir"
            );
        }
    }
}

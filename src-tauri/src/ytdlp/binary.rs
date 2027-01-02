//! Resolução e auto-download de yt-dlp + ffmpeg (zero-config, SHA + rename atômico).
//! Contrato: docs/reference/media-binaries.md.

use sha2::Digest;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

const YTDLP_TAG: &str = "2026.08.19";
const FFMPEG_TAG: &str = "latest";
#[cfg(target_os = "windows")]
const FFMPEG_WIN_SHA256: &str = "3fb73caf23f562bffb1db4c1218c7f3a8c9e6346b55d95a7d5d223b8afab802d";
#[cfg(not(target_os = "windows"))]
const FFMPEG_LINUX_SHA256: &str =
    "073a09ba3e17535ef2233e655f3b3517268745ce42108dee97b00607b1d1a35e";

#[cfg(target_os = "windows")]
const YTDLP_ASSET: &str = "yt-dlp.exe";
#[cfg(not(target_os = "windows"))]
const YTDLP_ASSET: &str = "yt-dlp_linux";
#[cfg(target_os = "windows")]
const FFMPEG_ASSET: &str = "ffmpeg-n8.1-latest-win64-gpl-8.1.zip";
#[cfg(not(target_os = "windows"))]
const FFMPEG_ASSET: &str = "ffmpeg-n8.1-latest-linux64-gpl-8.1.tar.xz";

#[cfg(target_os = "windows")]
const YTDLP_BIN: &str = "yt-dlp.exe";
#[cfg(not(target_os = "windows"))]
const YTDLP_BIN: &str = "yt-dlp";
#[cfg(target_os = "windows")]
const FFMPEG_BIN: &str = "ffmpeg.exe";
#[cfg(not(target_os = "windows"))]
const FFMPEG_BIN: &str = "ffmpeg";
#[cfg(target_os = "windows")]
const FFPROBE_BIN: &str = "ffprobe.exe";
#[cfg(not(target_os = "windows"))]
const FFPROBE_BIN: &str = "ffprobe";

// Tamanho esperado do yt-dlp p/ checagem rápida.
#[cfg(target_os = "windows")]
const YTDLP_EXPECTED_SIZE: u64 = 17_840_399;
#[cfg(not(target_os = "windows"))]
const YTDLP_EXPECTED_SIZE: u64 = 40_446_224;

/// Teto anti-exaustão de disco no streaming (folga 3x do ffmpeg).
const MAX_BYTES: u64 = 600 * 1024 * 1024;

const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

#[derive(Clone, serde::Serialize)]
struct BinaryProgress {
    stage: &'static str, // "progress" | "done" | "error"
    file: &'static str,  // "yt-dlp" | "ffmpeg"
    received: u64,
    total: u64,
    percent: u8,
    note: Option<String>,
    error: Option<String>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BinStatus {
    pub ready: bool,
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    /// Versão do extrator (diagnóstico na UI; ausente = desconhecida).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

pub fn bin_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("LINKFETCHER_BIN_DIR") {
        let dir = PathBuf::from(p);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        return Ok(dir);
    }
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("bin");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn env_override(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

pub fn ytdlp_path(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(p) = env_override("YTDLP_PATH") {
        return Ok(p);
    }
    Ok(bin_dir(app)?.join(YTDLP_BIN))
}

pub fn ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(p) = env_override("FFMPEG_PATH") {
        return Ok(p);
    }
    Ok(bin_dir(app)?.join(FFMPEG_BIN))
}

/// ffprobe precisa estar ao lado do ffmpeg (SponsorBlock/capítulos/thumbnail).
pub fn ffprobe_path(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(p) = env_override("FFPROBE_PATH") {
        return Ok(p);
    }
    Ok(bin_dir(app)?.join(FFPROBE_BIN))
}

/// Localiza executável no PATH.
#[cfg(unix)]
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(m) = std::fs::metadata(&p) {
                    if m.permissions().mode() & 0o111 != 0 {
                        return Some(p);
                    }
                    continue;
                }
            }
            return Some(p);
        }
    }
    None
}

#[cfg(not(unix))]
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        // No Windows, exige .exe (evita shims POSIX sem extensão do Git Bash no PATH).
        let p = dir.join(format!("{name}.exe"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Runtime JS p/ extração moderna do YouTube; vazio = extração degradada.
// Detectado uma vez e cacheado (evita stat em todo o PATH a cada probe/download).
pub fn js_runtime_args() -> Vec<String> {
    static CACHED: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        for name in ["deno", "node", "quickjs", "bun"] {
            if let Some(p) = find_in_path(name) {
                return vec![
                    "--js-runtimes".to_owned(),
                    format!("{name}:{}", p.to_string_lossy()),
                ];
            }
        }
        Vec::new()
    });
    CACHED.clone()
}

/// Rename com retry curto no Windows para locks transitórios do Defender/AV após `smoke()`.
async fn rename_with_retry(from: &Path, to: &Path) -> Result<(), String> {
    let mut attempt = 0;
    loop {
        match tokio::fs::rename(from, to).await {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 5 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(80 * attempt)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// `{ready, missing, binaryPath}` p/ overlay/reference/spec.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_status(app: AppHandle) -> Result<BinStatus, String> {
    let version = crate::mobile_ytdlp::engine_version(&app)
        .await
        .ok()
        .filter(|v| !v.is_empty());
    Ok(BinStatus {
        ready: true,
        missing: Vec::new(),
        binary_path: Some("embedded:youtubedl-android".to_string()),
        version,
    })
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_status(app: AppHandle) -> Result<BinStatus, String> {
    let ytdlp = ytdlp_path(&app)?;
    let ffmpeg = ffmpeg_path(&app)?;
    let ffprobe = ffprobe_path(&app)?;
    let mut missing = Vec::new();
    let present = ytdlp.is_file();
    if !present {
        missing.push("yt-dlp".to_owned());
    }
    if !ffmpeg.is_file() {
        missing.push("ffmpeg".to_owned());
    }
    if !ffprobe.is_file() {
        missing.push("ffprobe".to_owned());
    }
    // Versão p/ diagnóstico (best-effort: binário ausente/quebrado → None).
    let version = if present {
        diagnostic_version(&ytdlp).await
    } else {
        None
    };
    Ok(BinStatus {
        ready: missing.is_empty(),
        missing,
        binary_path: Some(ytdlp.to_string_lossy().into_owned()),
        version,
    })
}

#[cfg(not(target_os = "android"))]
#[derive(PartialEq)]
struct FileStamp {
    path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
}

#[cfg(not(target_os = "android"))]
impl FileStamp {
    async fn read(path: &Path) -> Option<Self> {
        let metadata = tokio::fs::metadata(path).await.ok()?;
        Some(Self {
            path: path.to_owned(),
            size: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

#[cfg(not(target_os = "android"))]
async fn diagnostic_version(path: &Path) -> Option<String> {
    static CACHE: tokio::sync::Mutex<Option<(FileStamp, String)>> =
        tokio::sync::Mutex::const_new(None);
    // Coalesce consultas simultâneas. O cache não decide prontidão ou integridade.
    let mut cache = CACHE.lock().await;
    let stamp = FileStamp::read(path).await;
    if let Some((old, version)) = cache.as_ref() {
        if stamp.as_ref() == Some(old) {
            return Some(version.clone());
        }
    }
    *cache = None;
    let mut cmd = tokio::process::Command::new(path);
    cmd.args(["--ignore-config", "--version"])
        .kill_on_drop(true);
    crate::proc::hide_console(&mut cmd);
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), cmd.output())
        .await
        .ok()?
        .ok()?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || version.is_empty() {
        return None;
    }
    if let Some(stamp) = stamp {
        if FileStamp::read(path).await.as_ref() == Some(&stamp) {
            *cache = Some((stamp, version.clone()));
        }
    }
    Some(version)
}

fn build_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("LinkFetcher-setup")
        .https_only(true)
        // Limite de inatividade por leitura sem teto para o download inteiro.
        .read_timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let host_ok = attempt.url().host_str().is_some_and(|h| {
                ALLOWED_HOSTS
                    .iter()
                    .any(|a| h == *a || h.ends_with(&format!(".{a}")))
            });
            if attempt.url().scheme() == "https" && host_ok && attempt.previous().len() < 10 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|e| e.to_string())
}

fn emit_progress(
    app: &AppHandle,
    stage: &'static str,
    file: &'static str,
    received: u64,
    total: u64,
    note: Option<&str>,
    error: Option<String>,
) {
    let percent = if total > 0 {
        (received as u128 * 100 / total as u128).min(100) as u8
    } else {
        0
    };
    let _ = app.emit(
        "binary-download",
        BinaryProgress {
            stage,
            file,
            received,
            total,
            percent,
            note: note.map(|s| s.to_owned()),
            error,
        },
    );
}

/// Condições de retomada para uma resposta ao pedido Range.
#[derive(Debug, PartialEq)]
enum Transfer {
    Full,
    Append(u64),
    VerifyLocal,
    Restart,
}

fn transfer(
    status: reqwest::StatusCode,
    offset: u64,
    range: Option<&str>,
    content_length: Option<u64>,
) -> Result<Transfer, String> {
    use reqwest::StatusCode;
    match status {
        StatusCode::OK => Ok(Transfer::Full),
        // 416 não prova que o arquivo está completo. Sempre verifique o SHA.
        StatusCode::RANGE_NOT_SATISFIABLE if offset > 0 => Ok(Transfer::VerifyLocal),
        StatusCode::PARTIAL_CONTENT if offset > 0 => {
            let interval = range.and_then(|value| {
                let (chunk, total) = value.strip_prefix("bytes ")?.split_once('/')?;
                let (from, to) = chunk.split_once('-')?;
                Some((
                    from.parse::<u64>().ok()?,
                    to.parse::<u64>().ok()?,
                    total.parse::<u64>().ok()?,
                ))
            });
            match interval {
                Some((from, to, total))
                    if from == offset
                        && total > offset
                        && total <= MAX_BYTES
                        && to == total - 1
                        && content_length.is_none_or(|n| n == total - offset) =>
                {
                    Ok(Transfer::Append(total))
                }
                _ => Ok(Transfer::Restart),
            }
        }
        _ => Err(format!("HTTP {status}")),
    }
}

struct Asset<'a> {
    file: &'static str,
    url: &'a str,
    part: &'a Path,
    digest: &'a str,
    size: Option<u64>,
}

impl Asset<'_> {
    async fn resume_offset(&self) -> Result<u64, String> {
        let part = self.part;
        let offset = match tokio::fs::symlink_metadata(part).await {
            Ok(m) if m.is_file() && m.len() <= self.size.unwrap_or(MAX_BYTES) => m.len(),
            Ok(_) => {
                tokio::fs::remove_file(part)
                    .await
                    .map_err(|e| e.to_string())?;
                0
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.to_string()),
        };
        Ok(offset)
    }

    // false autoriza exatamente uma nova tentativa, sempre sem prefixo.
    async fn verify_or_retry(
        &self,
        offset: u64,
        received: u64,
        total: u64,
        actual: &str,
    ) -> Result<bool, String> {
        if (total == 0 || received == total) && self.valid(received, actual) {
            return Ok(true);
        }
        tokio::fs::remove_file(self.part)
            .await
            .map_err(|e| e.to_string())?;
        if offset > 0 {
            return Ok(false);
        }
        Err(if self.file == "yt-dlp" {
            "yt-dlp: SHA-512 não confere".into()
        } else {
            "ffmpeg: SHA-256 não confere".into()
        })
    }

    fn valid(&self, size: u64, actual: &str) -> bool {
        size > 0
            && size <= MAX_BYTES
            && self.size.is_none_or(|expected| size == expected)
            && self.digest.eq_ignore_ascii_case(actual)
    }
}

// A releitura do prefixo (até centenas de MB) não ocupa um worker async.
async fn prefix_hash<D>(part: &Path, offset: u64) -> Result<D, String>
where
    D: Digest + std::io::Write + Send + 'static,
{
    if offset == 0 {
        return Ok(D::new());
    }
    let path = part.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut hash = D::new();
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let n = std::io::copy(&mut file.take(offset + 1), &mut hash).map_err(|e| e.to_string())?;
        if n != offset {
            return Err("Arquivo parcial mudou durante a retomada".to_owned());
        }
        Ok(hash)
    })
    .await
    .map_err(|_| "Falha ao ler arquivo parcial".to_owned())?
}

/// Um único retry sem Range se o prefixo estiver obsoleto ou corrompido.
/// Falhas de rede preservam os bytes já gravados para o próximo setup.
async fn download_streamed<D>(
    client: &reqwest::Client,
    app: &AppHandle,
    asset: Asset<'_>,
) -> Result<u64, String>
where
    D: Digest + std::io::Write + Send + 'static,
{
    let Asset {
        file, url, part, ..
    } = asset;
    let mut offset = asset.resume_offset().await?;
    loop {
        let mut req = client.get(url);
        if offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let network_error = |e: reqwest::Error| format!("download {file}: {}", e.without_url());
        let mut resp = req.send().await.map_err(network_error)?;
        let range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok());
        let plan = transfer(resp.status(), offset, range, resp.content_length())
            .map_err(|e| format!("download {file}: {e}"))?;
        let total = match plan {
            Transfer::Full => {
                offset = 0;
                resp.content_length().unwrap_or(0)
            }
            Transfer::Append(total) => total,
            Transfer::VerifyLocal => offset,
            Transfer::Restart => {
                tokio::fs::remove_file(part)
                    .await
                    .map_err(|e| e.to_string())?;
                offset = 0;
                continue;
            }
        };
        if total > MAX_BYTES {
            return Err(format!("download {file}: tamanho acima do limite"));
        }
        let mut hash = prefix_hash::<D>(part, offset).await?;
        let mut received = offset;
        if plan != Transfer::VerifyLocal {
            let output = tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .append(offset > 0)
                .truncate(offset == 0)
                .open(part)
                .await
                .map_err(|e| e.to_string())?;
            let mut out = tokio::io::BufWriter::with_capacity(128 * 1024, output);
            let mut last_percent = 0;
            emit_progress(app, "progress", file, received, total, None, None);
            loop {
                let bytes = match resp.chunk().await {
                    Ok(Some(bytes)) => bytes,
                    result => {
                        out.flush().await.map_err(|e| e.to_string())?;
                        result.map_err(network_error)?;
                        break;
                    }
                };
                received += bytes.len() as u64;
                if received > MAX_BYTES {
                    drop(out);
                    let _ = tokio::fs::remove_file(part).await;
                    return Err(format!("download {file}: acima do limite"));
                }
                Digest::update(&mut hash, &bytes);
                out.write_all(&bytes).await.map_err(|e| e.to_string())?;
                if let Some(percent) = (received * 100).checked_div(total) {
                    if percent != last_percent {
                        last_percent = percent;
                        emit_progress(app, "progress", file, received, total, None, None);
                    }
                }
            }
        }
        emit_progress(
            app,
            "progress",
            file,
            received,
            received,
            Some(if file == "yt-dlp" {
                "Verificando integridade do yt-dlp…"
            } else {
                "Verificando integridade do ffmpeg…"
            }),
            None,
        );
        if asset
            .verify_or_retry(offset, received, total, &hex::encode(hash.finalize()))
            .await?
        {
            return Ok(received);
        }
        offset = 0;
    }
}

async fn fetch_sum(
    client: &reqwest::Client,
    url: &str,
    asset: &str,
    digits: usize,
) -> Result<String, String> {
    let mut resp = client
        .get(url)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!("Lista de hashes: HTTP {}", resp.status()));
    }
    let mut data = Vec::new();
    while let Some(bytes) = resp
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        if data.len() + bytes.len() > 1024 * 1024 {
            return Err("Lista de hashes excede o limite".into());
        }
        data.extend_from_slice(&bytes);
    }
    parse_sums(&String::from_utf8_lossy(&data), asset)
        .filter(|hash| hash.len() == digits && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| format!("Hash ausente ou inválido para {asset}"))
}

/// Extrai o hash do asset de somas estilo GNU.
fn parse_sums(text: &str, asset: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let hash = it.next()?;
        let name = it.next()?.trim_start_matches('*');
        if name == asset || name.ends_with(&format!("/{asset}")) {
            Some(hash.to_owned())
        } else {
            None
        }
    })
}

/// SHA pinado de fallback (primário é a lista publicada na hora).
#[cfg(target_os = "windows")]
fn pinned_ffmpeg_sha() -> &'static str {
    FFMPEG_WIN_SHA256
}

/// SHA pinado de fallback (primário é a lista publicada na hora).
#[cfg(not(target_os = "windows"))]
fn pinned_ffmpeg_sha() -> &'static str {
    FFMPEG_LINUX_SHA256
}

#[cfg(unix)]
fn make_executable(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(p)
        .map_err(|e| e.to_string())?
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(p, perms).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_p: &Path) -> Result<(), String> {
    Ok(())
}

async fn smoke(bin: &Path, file: &str) -> Result<(), String> {
    // ffmpeg/ffprobe usam `-version`; yt-dlp usa `--version`.
    let flag = if file == "ffmpeg" || file == "ffprobe" {
        "-version"
    } else {
        "--version"
    };
    let mut cmd = tokio::process::Command::new(bin);
    if file == "yt-dlp" {
        cmd.arg("--ignore-config");
    }
    cmd.arg(flag);
    cmd.kill_on_drop(true);
    crate::proc::hide_console(&mut cmd);
    // Binário quebrado/pentente pode nunca responder: sem deadline o setup
    // fica preso e `ENSURE_RUNNING` nunca libera.
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), cmd.status())
        .await
        .map_err(|_| format!("smoke {file}: tempo esgotado (30s)"))?
        .map_err(|e| format!("smoke {file}: {e}"))?;
    if out.success() {
        Ok(())
    } else {
        Err(format!("smoke {file}: {out}"))
    }
}

async fn ensure_ytdlp(client: &reqwest::Client, app: &AppHandle) -> Result<PathBuf, String> {
    let dest = ytdlp_path(app)?;
    // Cache válido: smoke passa, sem rede.
    if dest.is_file() {
        if smoke(&dest, "yt-dlp").await.is_ok() {
            emit_progress(app, "done", "yt-dlp", 1, 1, None, None);
            return Ok(dest);
        }
        if env_override("YTDLP_PATH").is_some() {
            return Err("O yt-dlp configurado não passou no teste".into());
        }
    }
    let url =
        format!("https://github.com/yt-dlp/yt-dlp/releases/download/{YTDLP_TAG}/{YTDLP_ASSET}");
    let part = dest.with_extension("part");
    let sums_url =
        format!("https://github.com/yt-dlp/yt-dlp/releases/download/{YTDLP_TAG}/SHA2-512SUMS");
    emit_progress(app, "progress", "yt-dlp", 0, 0, None, None);
    let expected = fetch_sum(client, &sums_url, YTDLP_ASSET, 128)
        .await
        .map_err(|e| format!("yt-dlp sums: {e}"))?;
    let total = download_streamed::<sha2::Sha512>(
        client,
        app,
        Asset {
            file: "yt-dlp",
            url: &url,
            part: &part,
            digest: &expected,
            size: Some(YTDLP_EXPECTED_SIZE),
        },
    )
    .await?;
    emit_progress(
        app,
        "progress",
        "yt-dlp",
        total,
        total,
        Some("Testando yt-dlp…"),
        None,
    );
    // Mantém a extensão .exe no Windows durante o teste.
    let tmp = dest.with_file_name(format!("new-{YTDLP_BIN}"));
    make_executable(&part)?;
    tokio::fs::rename(&part, &tmp)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(e) = smoke(&tmp, "yt-dlp").await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    if let Err(e) = rename_with_retry(&tmp, &dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    emit_progress(app, "done", "yt-dlp", total, total, None, None);
    Ok(dest)
}

#[cfg(target_os = "windows")]
fn install_ffmpeg(
    part: &Path,
    ffmpeg_dest: &Path,
    ffprobe_dest: &Path,
    _app: &AppHandle,
    _total: u64,
) -> Result<(), String> {
    let file = std::fs::File::open(part).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut got_ffmpeg = false;
    let mut got_probe = false;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // zip 9: name() virou ZipResult<Cow<str>> (decodificação pode falhar).
        let name = entry.name().map_err(|e| e.to_string())?.replace('\\', "/");
        let dest = if name.ends_with("bin/ffmpeg.exe") {
            got_ffmpeg = true;
            Some(ffmpeg_dest)
        } else if name.ends_with("bin/ffprobe.exe") {
            got_probe = true;
            Some(ffprobe_dest)
        } else {
            None
        };
        if let Some(d) = dest {
            let mut out = std::fs::File::create(d).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
        if got_ffmpeg && got_probe {
            break;
        }
    }
    if !got_ffmpeg {
        return Err("ffmpeg.exe não encontrado no zip".into());
    }
    if !got_probe {
        return Err("ffprobe.exe não encontrado no zip".into());
    }
    Ok(())
}

/// Conta bytes e emite progresso na extração.
struct ProgressReader<R> {
    inner: R,
    app: AppHandle,
    total: u64,
    read: u64,
    last_percent: u8,
}

impl<R: std::io::Read> std::io::Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        let percent = if self.total > 0 {
            (self.read as u128 * 100 / self.total as u128).min(100) as u8
        } else {
            0
        };
        if percent != self.last_percent {
            self.last_percent = percent;
            emit_progress(
                &self.app,
                "progress",
                "ffmpeg",
                self.read,
                self.total,
                Some("Extraindo ffmpeg…"),
                None,
            );
        }
        Ok(n)
    }
}

impl<R: std::io::BufRead> std::io::BufRead for ProgressReader<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt)
    }
}

#[cfg(not(target_os = "windows"))]
fn install_ffmpeg(
    part: &Path,
    ffmpeg_dest: &Path,
    ffprobe_dest: &Path,
    app: &AppHandle,
    total: u64,
) -> Result<(), String> {
    // Extração em stream xz→tar (sem `.tar` temporário).
    let src = match std::fs::File::open(part) {
        Ok(f) => f,
        Err(e) => return Err(e.to_string()),
    };
    let reader = ProgressReader {
        inner: std::io::BufReader::new(src),
        app: app.clone(),
        total,
        read: 0,
        last_percent: u8::MAX,
    };
    let decoder = xz2::read::XzDecoder::new(reader);
    let mut archive = tar::Archive::new(decoder);
    let mut got_ffmpeg = false;
    let mut got_probe = false;
    let entries = match archive.entries() {
        Ok(e) => e,
        Err(e) => return Err(e.to_string()),
    };
    for entry in entries {
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => return Err(e.to_string()),
        };
        let name = match entry.path() {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(e) => return Err(e.to_string()),
        };
        let dest = if name.ends_with("bin/ffmpeg") {
            got_ffmpeg = true;
            Some(ffmpeg_dest)
        } else if name.ends_with("bin/ffprobe") {
            got_probe = true;
            Some(ffprobe_dest)
        } else {
            None
        };
        if let Some(d) = dest {
            if let Err(e) = entry.unpack(d) {
                return Err(e.to_string());
            }
        }
        if got_ffmpeg && got_probe {
            break;
        }
    }
    if !got_ffmpeg {
        return Err("bin/ffmpeg não encontrado no tar.xz".into());
    }
    if !got_probe {
        return Err("bin/ffprobe não encontrado no tar.xz".into());
    }
    Ok(())
}

async fn ensure_ffmpeg(client: &reqwest::Client, app: &AppHandle) -> Result<PathBuf, String> {
    let dest = ffmpeg_path(app)?;
    let probe_dest = ffprobe_path(app)?;
    let (ffmpeg_ok, probe_ok) = tokio::join!(
        async { dest.is_file() && smoke(&dest, "ffmpeg").await.is_ok() },
        async { probe_dest.is_file() && smoke(&probe_dest, "ffprobe").await.is_ok() },
    );
    if ffmpeg_ok && probe_ok {
        let total = dest.metadata().map_err(|e| e.to_string())?.len();
        emit_progress(app, "done", "ffmpeg", total, total, None, None);
        return Ok(dest);
    }
    let custom_ffmpeg = env_override("FFMPEG_PATH").is_some();
    let custom_probe = env_override("FFPROBE_PATH").is_some();
    if (custom_ffmpeg && !ffmpeg_ok) || (custom_probe && !probe_ok) {
        return Err("O FFmpeg ou ffprobe configurado não passou no teste".into());
    }
    let url = format!(
        "https://github.com/BtbN/FFmpeg-Builds/releases/download/{FFMPEG_TAG}/{FFMPEG_ASSET}"
    );
    let dir = bin_dir(app)?;
    let part = dir.join(FFMPEG_BIN).with_extension("part");
    let sums_url = format!(
        "https://github.com/BtbN/FFmpeg-Builds/releases/download/{FFMPEG_TAG}/checksums.sha256"
    );
    emit_progress(app, "progress", "ffmpeg", 0, 0, None, None);
    let expected = fetch_sum(client, &sums_url, FFMPEG_ASSET, 64)
        .await
        .unwrap_or_else(|_| pinned_ffmpeg_sha().to_owned());
    let received = download_streamed::<sha2::Sha256>(
        client,
        app,
        Asset {
            file: "ffmpeg",
            url: &url,
            part: &part,
            digest: &expected,
            size: None,
        },
    )
    .await?;

    // Extrai no disco do destino e publica só depois dos dois testes.
    let tmp = dir.join(format!("new-{FFMPEG_BIN}"));
    let probe_tmp = dir.join(format!("new-{FFPROBE_BIN}"));
    emit_progress(
        app,
        "progress",
        "ffmpeg",
        received,
        received,
        Some("Extraindo ffmpeg…"),
        None,
    );
    let install = async {
        let source = part.clone();
        let ff = tmp.clone();
        let probe = probe_tmp.clone();
        let handle = app.clone();
        tokio::task::spawn_blocking(move || {
            install_ffmpeg(&source, &ff, &probe, &handle, received)?;
            make_executable(&ff)?;
            make_executable(&probe)
        })
        .await
        .map_err(|_| "Falha ao extrair FFmpeg".to_owned())??;
        emit_progress(
            app,
            "progress",
            "ffmpeg",
            received,
            received,
            Some("Testando ffmpeg…"),
            None,
        );
        let (ff, probe) = tokio::join!(smoke(&tmp, "ffmpeg"), smoke(&probe_tmp, "ffprobe"));
        ff?;
        probe?;
        if !custom_ffmpeg {
            rename_with_retry(&tmp, &dest).await?;
        }
        if !custom_probe {
            rename_with_retry(&probe_tmp, &probe_dest).await?;
        }
        Ok::<(), String>(())
    }
    .await;
    for path in [&part, &tmp, &probe_tmp] {
        let _ = tokio::fs::remove_file(path).await;
    }
    install?;
    let total = dest.metadata().map_err(|e| e.to_string())?.len();
    emit_progress(app, "done", "ffmpeg", total, total, None, None);
    Ok(dest)
}

async fn ensure_binaries(app: &AppHandle) -> Result<(), String> {
    let client = build_client()?;
    // Sequencial: yt-dlp primeiro, ffmpeg depois.
    ensure_ytdlp(&client, app).await?;
    ensure_ffmpeg(&client, app).await?;
    Ok(())
}

/// Trava anti-duplo: colapsa execuções concorrentes numa só.
static ENSURE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Dispara `ensure_binaries` em background; progresso via evento.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn ytdlp_ensure_binaries(_app: AppHandle) -> Result<(), String> {
    Ok(())
}

/// Libera `ENSURE_RUNNING` em qualquer saída do task (erro, pânico ou early
/// return). Com o `store` manual no fim, um pânico no meio do setup deixava a
/// trava acesa para sempre: `ytdlp_ensure_binaries` virava no-op silencioso e
/// o overlay de setup girava ao infinito.
struct EnsureGuard;

impl EnsureGuard {
    fn acquire() -> Option<Self> {
        if ENSURE_RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for EnsureGuard {
    fn drop(&mut self) {
        ENSURE_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn ytdlp_ensure_binaries(app: AppHandle) -> Result<(), String> {
    let Some(guard) = EnsureGuard::acquire() else {
        return Ok(());
    };
    let handle = app;
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        if let Err(e) = ensure_binaries(&handle).await {
            let _ = handle.emit(
                "binary-download",
                BinaryProgress {
                    stage: "error",
                    file: "",
                    received: 0,
                    total: 0,
                    percent: 0,
                    note: None,
                    error: Some(e),
                },
            );
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sums_btbn_format() {
        let text = "469a44b4d951eae7e6f6b61858e948104d541a631322ef26efc5e17b3a521062  ffmpeg-n8.1-latest-linux64-gpl-8.1.tar.xz\n3fb73caf23f562bffb1db4c1218c7f3a8c9e6346b55d95a7d5d223b8afab802d *ffmpeg-n8.1-latest-win64-gpl-8.1.zip\n";
        assert_eq!(
            parse_sums(text, "ffmpeg-n8.1-latest-linux64-gpl-8.1.tar.xz"),
            Some("469a44b4d951eae7e6f6b61858e948104d541a631322ef26efc5e17b3a521062".to_owned())
        );
        assert_eq!(
            parse_sums(text, "ffmpeg-n8.1-latest-win64-gpl-8.1.zip"),
            Some("3fb73caf23f562bffb1db4c1218c7f3a8c9e6346b55d95a7d5d223b8afab802d".to_owned())
        );
        assert_eq!(parse_sums(text, "inexistente.tar.xz"), None);
    }

    #[test]
    fn js_runtime_args_shape() {
        // Depende do PATH da máquina: ou vazio, ou ["--js-runtimes", "nome:/caminho"].
        let args = js_runtime_args();
        if args.is_empty() {
            return;
        }
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--js-runtimes");
        let (name, path) = args[1].split_once(':').expect("nome:/caminho");
        assert!(["deno", "node", "quickjs", "bun"].contains(&name));
        assert!(std::path::Path::new(path).is_file());
    }

    #[test]
    fn resume_requires_complete_matching_content_range() {
        use reqwest::StatusCode as Code;
        assert_eq!(
            transfer(Code::OK, 4, None, Some(10)).unwrap(),
            Transfer::Full
        );
        assert_eq!(
            transfer(Code::PARTIAL_CONTENT, 4, Some("bytes 4-9/10"), Some(6)).unwrap(),
            Transfer::Append(10)
        );
        for (range, len) in [
            (None, None),
            (Some("bytes 0-9/10"), Some(10)),
            (Some("bytes 4-9/10"), Some(5)),
            (Some("bytes 4-8/10"), None),
            (Some("bytes 4-9/*"), None),
            (Some("bytes 4-9/0"), None),
        ] {
            assert_eq!(
                transfer(Code::PARTIAL_CONTENT, 4, range, len).unwrap(),
                Transfer::Restart
            );
        }
        assert!(transfer(Code::PARTIAL_CONTENT, 0, None, None).is_err());
        assert!(transfer(Code::RANGE_NOT_SATISFIABLE, 0, None, None).is_err());
        assert_eq!(
            transfer(Code::RANGE_NOT_SATISFIABLE, 4, None, None).unwrap(),
            Transfer::VerifyLocal
        );
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[tokio::test]
    async fn partial_file_must_pass_size_and_digest_even_on_416() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("asset.part");
        let digest = hex::encode(sha2::Sha512::digest(b"abcdef"));
        let asset = Asset {
            file: "yt-dlp",
            part: &path,
            url: "",
            size: Some(6),
            digest: &digest,
        };
        assert_eq!(asset.resume_offset().await.unwrap(), 0);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(asset.resume_offset().await.unwrap(), 0);
        assert!(!asset.valid(0, &digest));
        std::fs::write(&path, b"oversize").unwrap();
        assert_eq!(asset.resume_offset().await.unwrap(), 0);
        assert!(!path.exists());

        std::fs::write(&path, b"abc").unwrap();
        let offset = asset.resume_offset().await.unwrap();
        assert_eq!(offset, 3);
        let mut prefix = prefix_hash::<sha2::Sha512>(&path, offset).await.unwrap();
        prefix.update(b"def");
        assert!(asset.valid(6, &hex::encode(prefix.finalize())));
        assert!(!asset.valid(5, &digest));

        std::fs::write(&path, b"broken").unwrap();
        assert!(prefix_hash::<sha2::Sha512>(&path, offset).await.is_err());
        let bad = prefix_hash::<sha2::Sha512>(&path, 6).await.unwrap();
        let bad = hex::encode(bad.finalize());
        assert!(!asset.verify_or_retry(6, 6, 6, &bad).await.unwrap());
        assert!(!path.exists());
        std::fs::write(&path, b"broken").unwrap();
        assert!(asset.verify_or_retry(0, 6, 6, &bad).await.is_err());
        assert!(!path.exists());
        std::fs::write(&path, b"abcdef").unwrap();
        let good = prefix_hash::<sha2::Sha512>(&path, 6).await.unwrap();
        assert!(asset
            .verify_or_retry(6, 6, 6, &hex::encode(good.finalize()))
            .await
            .unwrap());
        assert!(path.is_file());
    }

    #[test]
    fn guard_allows_only_one_pending_setup() {
        let pending = EnsureGuard::acquire().unwrap();
        assert!(EnsureGuard::acquire().is_none());
        drop(pending);
        assert!(EnsureGuard::acquire().is_some());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn version_is_cached_for_unchanged_file_and_reloaded_after_replacement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yt-dlp");
        let count = dir.path().join("calls");
        let install = |version| {
            std::fs::write(
                &path,
                format!("#!/bin/sh\necho hit >> \"${{0%/*}}/calls\"\necho {version}\n"),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        install("v1");
        let (a, b) = tokio::join!(diagnostic_version(&path), diagnostic_version(&path));
        assert_eq!(a.as_deref(), Some("v1"));
        assert_eq!(a, b);
        assert_eq!(std::fs::read_to_string(&count).unwrap(), "hit\n");
        install("v222");
        assert_eq!(diagnostic_version(&path).await.as_deref(), Some("v222"));
        assert_eq!(std::fs::read_to_string(&count).unwrap(), "hit\nhit\n");
    }
}

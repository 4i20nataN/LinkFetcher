//! Arquivos auxiliares: descrição, capa (download anti-SSRF + gravação) e validação de destino.
#[cfg(not(target_os = "android"))]
use super::destination;
use std::path::{Path, PathBuf};
use tauri::AppHandle;

/// Salva arquivo de texto (.txt/.md) na pasta de downloads ou destino concedido.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_save_description(
    app: AppHandle,
    filename: String,
    content: String,
    output_dir: Option<String>,
) -> Result<serde_json::Value, String> {
    let downloads = destination::directory(&app, output_dir.as_deref()).await?;
    tokio::task::spawn_blocking(move || write_description_file(&downloads, &filename, &content))
        .await
        .map_err(|e| e.to_string())?
}

/// No Android: mesma lógica, na pasta do app + publicação em Downloads públicos.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn fs_save_description(
    app: AppHandle,
    filename: String,
    content: String,
    #[allow(non_snake_case)] publicSubdir: Option<String>,
) -> Result<serde_json::Value, String> {
    let dir = crate::mobile_ytdlp::downloads_dir(&app).await?;
    let res = tokio::task::spawn_blocking(move || write_description_file(&dir, &filename, &content))
        .await
        .map_err(|e| e.to_string())??;
    if let Some(fp) = res.get("filePath").and_then(|v| v.as_str()) {
        let _ = crate::mobile_ytdlp::call_mobile::<_, serde_json::Value>(
            &app,
            "publishFile",
            &serde_json::json!({ "path": fp, "subdir": publicSubdir }),
        )
        .await;
    }
    Ok(res)
}

fn sanitize_description_name(raw: &str) -> (String, &'static str) {
    let trimmed = raw.trim().trim_matches(|c| c == '\'' || c == '"');
    let only_name = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("description");
    let cleaned: String = only_name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            other => other,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    let (raw_stem, raw_ext) = match cleaned.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, e.to_ascii_lowercase()),
        _ => (cleaned.as_str(), String::new()),
    };
    // Allowlist de extensão para evitar gravação de scripts/executáveis via IPC.
    let ext: &'static str = match raw_ext.as_str() {
        "md" => "md",
        _ => "txt",
    };
    let mut stem = raw_stem
        .trim()
        .trim_end_matches([' ', '.'])
        .chars()
        .take(160)
        .collect::<String>();
    if stem.is_empty() || stem == "." || stem == ".." {
        stem = "description".to_owned();
    }
    let upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if is_reserved {
        stem = format!("_{stem}");
    }
    (stem, ext)
}

fn write_binary_unique(
    dir: &Path,
    stem: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    use std::io::Write;
    for counter in 0..1000u32 {
        let name = if counter == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}_{counter}.{ext}")
        };
        let file_path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)
        {
            Ok(mut f) => {
                f.write_all(bytes).map_err(|e| e.to_string())?;
                return Ok(file_path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Não há nome livre para salvar o arquivo".into())
}

/// Salva capa (bytes base64) no destino autorizado (desktop) ou pasta privada + Downloads públicos (Android).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_save_cover(
    app: AppHandle,
    filename: String,
    #[allow(non_snake_case)] dataBase64: String,
    #[allow(non_snake_case)] outputDir: Option<String>,
) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(dataBase64.as_bytes())
        .map_err(|_| "Dados da capa inválidos".to_string())?;
    if bytes.is_empty() || bytes.len() > 25 * 1024 * 1024 {
        return Err("Tamanho de capa inválido".into());
    }
    let dir = destination::directory(&app, outputDir.as_deref()).await?;
    let (mut stem, _) = sanitize_description_name(&filename);
    let raw_ext = filename.rsplit('.').next().unwrap_or("jpg").to_ascii_lowercase();
    let ext = match raw_ext.as_str() {
        "png" => "png",
        "webp" => "webp",
        _ => "jpg",
    };
    if stem == "description" {
        stem = "cover".to_owned();
    }
    let size = bytes.len();
    let file_path = tokio::task::spawn_blocking(move || write_binary_unique(&dir, &stem, ext, &bytes))
        .await
        .map_err(|e| e.to_string())??;
    Ok(serde_json::json!({
        "success": true,
        "filePath": file_path.to_string_lossy(),
        "size": size,
        "ext": ext,
    }))
}

#[cfg(target_os = "android")]
#[tauri::command]
pub async fn fs_save_cover(
    app: AppHandle,
    filename: String,
    #[allow(non_snake_case)] dataBase64: String,
    #[allow(non_snake_case)] publicSubdir: Option<String>,
) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(dataBase64.as_bytes())
        .map_err(|_| "Dados da capa inválidos".to_string())?;
    if bytes.is_empty() || bytes.len() > 25 * 1024 * 1024 {
        return Err("Tamanho de capa inválido".into());
    }
    let dir = crate::mobile_ytdlp::downloads_dir(&app).await?;
    let (mut stem, _) = sanitize_description_name(&filename);
    let raw_ext = filename.rsplit('.').next().unwrap_or("jpg").to_ascii_lowercase();
    let ext = match raw_ext.as_str() {
        "png" => "png",
        "webp" => "webp",
        _ => "jpg",
    };
    if stem == "description" {
        stem = "cover".to_owned();
    }
    let size = bytes.len();
    let file_path = tokio::task::spawn_blocking(move || write_binary_unique(&dir, &stem, ext, &bytes))
        .await
        .map_err(|e| e.to_string())??;
    let fp_str = file_path.to_string_lossy().into_owned();
    let pub_res = crate::mobile_ytdlp::call_mobile::<_, serde_json::Value>(
        &app,
        "publishFile",
        &serde_json::json!({ "path": fp_str, "subdir": publicSubdir }),
    )
    .await
    .ok();
    let public_uri = pub_res
        .as_ref()
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    Ok(serde_json::json!({
        "success": true,
        "filePath": fp_str,
        "publicUri": public_uri,
        "size": size,
        "ext": ext,
    }))
}

/// Valida se um `outputDir` está acessível/concedido (no boot ou Configurações).
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn fs_validate_destination(
    app: AppHandle,
    #[allow(non_snake_case)] outputDir: Option<String>,
) -> Result<bool, String> {
    Ok(destination::directory(&app, outputDir.as_deref()).await.is_ok())
}

#[cfg(target_os = "android")]
#[tauri::command]
pub async fn fs_validate_destination() -> Result<bool, String> {
    Ok(true)
}

fn write_description_file(
    downloads: &Path,
    filename: &str,
    content: &str,
) -> Result<serde_json::Value, String> {
    use std::io::Write;
    let (base, ext) = sanitize_description_name(filename);
    for counter in 0..1000u32 {
        let name = if counter == 0 {
            format!("{base}.{ext}")
        } else {
            format!("{base}_{counter}.{ext}")
        };
        let file_path = downloads.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)
        {
            Ok(mut f) => {
                f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
                return Ok(serde_json::json!({
                    "success": true,
                    "filePath": file_path.to_string_lossy(),
                    "dir": downloads.to_string_lossy(),
                }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Não há nome livre para salvar a descrição".into())
}

/// Extensão pela content-type.
fn content_type_ext(ct: &str) -> Option<&'static str> {
    let mime = ct.split(';').next()?.trim().to_lowercase();
    match mime.as_str() {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/avif" => Some("avif"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

/// Extensão pelo path da URL.
fn url_path_ext(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let ext = path.rsplit('.').next()?;
    if ext.len() >= 2
        && ext.len() <= 5
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !path.ends_with('/')
    {
        Some(if ext.eq_ignore_ascii_case("jpeg") {
            "jpg".to_owned()
        } else {
            ext.to_lowercase()
        })
    } else {
        None
    }
}

/// Hosts bloqueados p/ capa (SSRF): sem metadata/local/IP literal.
fn cover_host_blocked(url: &str) -> bool {
    let Some(after_scheme) = url.split("://").nth(1) else {
        return true;
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.starts_with('[') {
        return true;
    }
    let bare = host.split(':').next().unwrap_or("").trim_end_matches('.');
    let lower = bare.to_lowercase();
    if lower.is_empty() || lower == "localhost" || lower.starts_with("localhost.") {
        return true;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    if lower.contains(':') {
        return true;
    }
    false
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            let cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            let benchmark = o[0] == 198 && (o[1] == 18 || o[1] == 19);
            let test_net = (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113);
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || v4.is_unspecified()
                || cgnat
                || benchmark
                || test_net
                || o[0] == 0)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ip(std::net::IpAddr::V4(mapped));
            }
            let seg = v6.segments();
            let ula = (seg[0] & 0xfe00) == 0xfc00;
            let link_local = (seg[0] & 0xffc0) == 0xfe80;
            let doc = seg[0] == 0x2001 && seg[1] == 0x0db8;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ula
                || link_local
                || doc)
        }
    }
}

/// Resolve o host de uma URL HTTPS e garante que TODOS os IPs sejam públicos.
/// Devolve `(Url, host, SocketAddr)` para fixar no client e impedir DNS rebinding.
async fn resolve_public_cover_url(raw: &str) -> Result<(reqwest::Url, String, std::net::SocketAddr), String> {
    let parsed = reqwest::Url::parse(raw).map_err(|_| "URL de capa inválida".to_string())?;
    if parsed.scheme() != "https" || cover_host_blocked(raw) {
        return Err("URL de capa inválida".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL de capa inválida".to_string())?
        .trim_end_matches('.')
        .to_owned();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| "Não foi possível resolver o host da capa".to_string())?
        .collect();
    if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
        return Err("URL de capa aponta para endereço privado ou inválido".into());
    }
    Ok((parsed, host, addrs[0]))
}

/// Baixa a capa via HTTPS com validação de IP resolvido (anti-SSRF/DNS rebinding)
/// e leitura em streaming limitada a 25 MiB (anti-OOM).
#[tauri::command]
pub async fn fs_fetch_cover(url: String) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    const MAX_COVER: u64 = 25 * 1024 * 1024;
    let mut current = url.trim().to_owned();
    let mut resp = None;
    for hop in 0..=5 {
        let (parsed, host, addr) = resolve_public_cover_url(&current).await?;
        let client = reqwest::Client::builder()
            .user_agent("LinkFetcher")
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .resolve(&host, addr)
            .build()
            .map_err(|e| e.to_string())?;
        let r = client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|e| format!("baixar capa: {e}"))?;
        if r.status().is_redirection() {
            if hop == 5 {
                return Err("capa: excesso de redirecionamentos".into());
            }
            let loc = r
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "capa: redirecionamento sem destino".to_string())?;
            current = parsed
                .join(loc)
                .map_err(|_| "capa: redirecionamento inválido".to_string())?
                .to_string();
            continue;
        }
        resp = Some(r);
        break;
    }
    let mut resp = resp.ok_or_else(|| "capa: resposta ausente".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("capa: HTTP {}", resp.status()));
    }
    let ext = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(content_type_ext)
        .map(str::to_owned)
        .or_else(|| url_path_ext(&current))
        .unwrap_or_else(|| "jpg".to_owned());
    if resp.content_length().is_some_and(|n| n > MAX_COVER) {
        return Err("capa grande demais".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("ler capa: {e}"))? {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_COVER {
            return Err("capa grande demais".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::json!({
        "success": true,
        "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
        "ext": ext,
        "size": bytes.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[test]
    fn cover_host_blocklist() {
        assert!(!cover_host_blocked("https://i.ytimg.com/vi/x/hqdefault.jpg"));
        assert!(!cover_host_blocked("https://cdn.example.com/a.png?w=100"));
        assert!(cover_host_blocked("http://169.254.169.254/latest/meta-data"));
        assert!(cover_host_blocked("https://169.254.169.254/x.jpg"));
        assert!(cover_host_blocked("http://127.0.0.1:8080/x.jpg"));
        assert!(cover_host_blocked("https://localhost/x.jpg"));
        assert!(cover_host_blocked("https://localhost./x.jpg"));
        assert!(cover_host_blocked("https://[::1]/x.jpg"));
        assert!(cover_host_blocked("https://user:pass@10.0.0.1/x.jpg"));
        assert!(!cover_host_blocked("ftp://cdn.example.com/x.jpg"));
        assert!(cover_host_blocked("not-a-url"));
    }

    #[test]
    fn public_ip_rejects_private_cgnat_and_mapped_v6() {
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(!is_public_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_public_ip(IpAddr::V6(Ipv4Addr::new(127, 0, 0, 1).to_ipv6_mapped())));
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    }

    #[test]
    fn sanitize_description_name_enforces_ext_and_reserved_names() {
        assert_eq!(sanitize_description_name("video.md"), ("video".into(), "md"));
        assert_eq!(sanitize_description_name("evil.sh"), ("evil".into(), "txt"));
        assert_eq!(sanitize_description_name("CON.txt"), ("_CON".into(), "txt"));
        assert_eq!(sanitize_description_name(".."), ("description".into(), "txt"));
    }

    #[test]
    fn cover_ext_from_content_type() {
        assert_eq!(content_type_ext("image/jpeg"), Some("jpg"));
        assert_eq!(content_type_ext("image/jpeg; charset=binary"), Some("jpg"));
        assert_eq!(content_type_ext("IMAGE/PNG"), Some("png"));
        assert_eq!(content_type_ext("image/webp"), Some("webp"));
        assert_eq!(content_type_ext("image/gif"), Some("gif"));
        assert_eq!(content_type_ext("text/html"), None);
        assert_eq!(content_type_ext(""), None);
    }

    #[test]
    fn cover_ext_from_url_path() {
        assert_eq!(
            url_path_ext("https://i.ytimg.com/vi/x/hqdefault.jpg"),
            Some("jpg".to_owned())
        );
        assert_eq!(
            url_path_ext("https://cdn/a.PNG?w=100#frag"),
            Some("png".to_owned())
        );
        assert_eq!(
            url_path_ext("https://cdn/a.JPEG"),
            Some("jpg".to_owned())
        );
        assert_eq!(url_path_ext("https://cdn/noext"), None);
        assert_eq!(url_path_ext("https://cdn/a.toolongext"), None);
    }
}

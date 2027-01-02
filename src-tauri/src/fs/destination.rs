//! O WebView solicita o destino. Somente o seletor nativo concede a pasta
//! adicional, inclusive após reinício. A pasta padrão do SO continua válida.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize)]
struct Selection {
    path: PathBuf,
    target: PathBuf,
}

fn selection_file(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("download-directory.json"))
        .map_err(|e| e.to_string())
}

fn remember(file: &Path, path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_dir() || path.to_str().is_none() {
        return Err("Pasta de destino inválida".into());
    }
    let selection = Selection {
        path: path.to_owned(),
        target: path.canonicalize().map_err(|e| e.to_string())?,
    };
    let parent = file.parent().ok_or("Pasta de configuração inválida")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut temp, &selection).map_err(|e| e.to_string())?;
    temp.persist(file).map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) async fn grant(app: &AppHandle, path: PathBuf) -> Result<String, String> {
    let file = selection_file(app)?;
    tokio::task::spawn_blocking(move || {
        remember(&file, &path)?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Compara dois caminhos considerando Windows (prefixo `\\?\`, `/`→`\` e case-insensitive).
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        fn norm(p: &Path) -> String {
            let s = p.to_string_lossy().replace('/', "\\");
            let stripped = if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
                format!("\\\\{rest}")
            } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
                rest.to_owned()
            } else {
                s
            };
            stripped.trim_end_matches('\\').to_lowercase()
        }
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Bloqueia caminhos UNC (`\\server\share`) no Windows para evitar vazamento NTLM via SMB.
pub(super) fn is_unc_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy().replace('/', "\\");
        s.starts_with("\\\\") && !s.starts_with("\\\\?\\C:\\")
            && !(s.starts_with("\\\\?\\") && s.len() >= 7 && s.as_bytes()[5] == b':')
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Verifica se `path` ou seu diretório pai é o diretório padrão ou o último escolhido.
pub(super) async fn is_allowed_path(app: &AppHandle, path: &Path) -> bool {
    if is_unc_path(path) {
        return false;
    }
    let candidate = if path.is_dir() {
        path
    } else {
        match path.parent() {
            Some(p) => p,
            None => return false,
        }
    };
    let Some(cand_str) = candidate.to_str() else {
        return false;
    };
    directory(app, Some(cand_str)).await.is_ok()
}

fn resolve(
    default: &Path,
    file: &Path,
    requested: Option<&str>,
) -> Result<PathBuf, String> {
    let Some(requested) = requested.filter(|p| !p.is_empty() && *p != "Downloads") else {
        return Ok(default.to_owned());
    };
    let dir = Path::new(requested);
    if is_unc_path(dir) {
        return Err("Pasta de rede UNC não é permitida".into());
    }
    if same_path(dir, default) {
        return Ok(default.to_owned());
    }
    let reselect = "Selecione a pasta de destino novamente nas configurações";
    let saved: Selection = std::fs::File::open(file)
        .ok()
        .and_then(|f| serde_json::from_reader(f).ok())
        .ok_or(reselect)?;
    if dir.is_absolute()
        && same_path(dir, &saved.path)
        && dir.is_dir()
        && dir.canonicalize().ok().is_some_and(|c| same_path(&c, &saved.target))
    {
        Ok(saved.path)
    } else {
        Err(reselect.into())
    }
}

pub(super) async fn directory(
    app: &AppHandle,
    requested: Option<&str>,
) -> Result<PathBuf, String> {
    let default = app.path().download_dir().map_err(|e| e.to_string())?;
    let file = selection_file(app)?;
    let requested = requested.map(str::to_owned);
    tokio::task::spawn_blocking(move || resolve(&default, &file, requested.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_default_and_last_native_choice_are_available() {
        let dir = tempfile::tempdir().unwrap();
        let default = dir.path().join("downloads");
        let grant = dir.path().join("config/selected.json");
        let first = dir.path().join("mídia");
        let second = dir.path().join("outra");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        for request in [None, Some(""), Some("Downloads"), default.to_str()] {
            assert_eq!(resolve(&default, &grant, request).unwrap(), default);
        }
        assert!(resolve(&default, &grant, first.to_str()).is_err());
        remember(&grant, &first).unwrap();
        assert_eq!(resolve(&default, &grant, first.to_str()).unwrap(), first);
        assert!(resolve(&default, &grant, second.to_str()).is_err());
        remember(&grant, &second).unwrap();
        assert!(resolve(&default, &grant, first.to_str()).is_err());
        std::fs::remove_dir(&second).unwrap();
        assert!(resolve(&default, &grant, second.to_str()).is_err());
        std::fs::write(&grant, "{").unwrap();
        assert!(resolve(&default, &grant, first.to_str()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn changed_symlink_requires_another_selection() {
        let dir = tempfile::tempdir().unwrap();
        let grant = dir.path().join("selected.json");
        let link = dir.path().join("disco");
        let other = dir.path().join("outra");
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        remember(&grant, &link).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert!(resolve(dir.path(), &grant, link.to_str()).is_err());
    }
}

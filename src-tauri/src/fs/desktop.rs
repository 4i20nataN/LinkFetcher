//! Uma inscrição dura o download inteiro, inclusive retries e corte local.
use super::{clean_error_message, stderr_tail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{LazyLock, Mutex};
use tempfile::TempPath;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{sleep, Duration};

// read_until preserva bytes parciais se outro braço de select! estiver pronto.
async fn read_line(
    stdout: &mut (impl AsyncBufRead + Unpin),
    bytes: &mut Vec<u8>,
) -> Result<usize, String> {
    const MAX_LINE: usize = 16 * 1024 * 1024;
    let n = stdout
        .take((MAX_LINE + 1 - bytes.len()) as u64)
        .read_until(b'\n', bytes)
        .await
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_LINE {
        return Err("Linha de saída maior que 16 MiB".into());
    }
    Ok(n)
}

static JOBS: LazyLock<Mutex<HashMap<String, watch::Sender<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn active_ids() -> std::collections::HashSet<String> {
    JOBS.lock().unwrap().keys().cloned().collect()
}

pub(super) fn cancel(id: &str, cleanup: bool) -> bool {
    let jobs = JOBS.lock().unwrap();
    let Some(tx) = jobs.get(id) else { return false };
    if cleanup {
        super::mark_cleanup_intent(id);
    }
    tx.send_replace(true);
    true
}

pub(crate) struct Job {
    id: String,
    cancelled: watch::Receiver<bool>,
    registered: bool,
}

impl Job {
    pub(crate) fn start(id: &str) -> Result<Self, String> {
        let mut jobs = JOBS.lock().unwrap();
        if jobs.contains_key(id) {
            return Err("Download já ativo com esse id".into());
        }
        super::take_cleanup_intent(id);
        let (tx, cancelled) = watch::channel(false);
        jobs.insert(id.to_owned(), tx);
        Ok(Self {
            id: id.to_owned(),
            cancelled,
            registered: true,
        })
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if *self.cancelled.borrow() {
            Err("Download cancelado".into())
        } else {
            Ok(())
        }
    }

    // Sob o mesmo lock de cancel(), define quem ganhou a corrida imediatamente
    // antes de publicar. Nenhum lock é mantido durante I/O ou await.
    pub(crate) fn commit(&mut self) -> Result<(), String> {
        let mut jobs = JOBS.lock().unwrap();
        self.check()?;
        jobs.remove(&self.id);
        self.registered = false;
        Ok(())
    }

    // Drena stdout e stderr desde o spawn. Ao sair, o filho ainda pode ter
    // linhas no pipe, inclusive after_move. Um neto herdando os pipes não
    // pode bloquear o término indefinidamente.
    pub(crate) async fn run(
        &mut self,
        cmd: &mut Command,
        mut line: impl FnMut(&str),
    ) -> Result<(ExitStatus, String), String> {
        self.check()?;
        // Força UTF-8 nos pipes Python/yt-dlp (evita cp1252 no Windows).
        cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
        crate::proc::hide_console(cmd);
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
        let mut stderr = child.stderr.take().expect("stderr pipe");
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut bytes = Vec::new();
        let (mut out_done, mut err_done) = (false, false);
        let mut status = None;
        let deadline = sleep(Duration::ZERO);
        tokio::pin!(deadline);
        loop {
            if out_done && err_done {
                if let Some(status) = status {
                    return Ok((status, stderr_tail(&raw, 4000)));
                }
            }
            tokio::select! {
                _ = self.cancelled.changed() => {
                    if status.is_none() {
                        // No Windows, yt-dlp.exe é bootloader PyInstaller: encerra a árvore inteira.
                        #[cfg(windows)]
                        if let Some(pid) = child.id() {
                            let mut tk = Command::new("taskkill");
                            tk.args(["/F", "/T", "/PID", &pid.to_string()])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null());
                            crate::proc::hide_console(&mut tk);
                            let _ = tk.status().await;
                        }
                        let _ = child.kill().await;
                    }
                    return Err("Download cancelado".into());
                }
                exit = child.wait(), if status.is_none() => {
                    status = Some(exit.map_err(|e| e.to_string())?);
                    deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(5));
                }
                n = read_line(&mut stdout, &mut bytes), if !out_done => {
                    out_done = n? == 0 && bytes.is_empty();
                    if !out_done {
                        line(String::from_utf8_lossy(&bytes).trim());
                        bytes.clear();
                    }
                }
                n = stderr.read(&mut buf), if !err_done => {
                    let n = n.map_err(|e| e.to_string())?;
                    err_done = n == 0;
                    raw.extend_from_slice(&buf[..n]);
                    if raw.len() > 16_000 {
                        raw.drain(..raw.len() - 16_000);
                    }
                }
                _ = &mut deadline, if status.is_some() => {
                    return Err("Tempo esgotado ao ler a saída do processo".into());
                }
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.registered {
            JOBS.lock().unwrap().remove(&self.id);
        }
    }
}

#[derive(Default)]
pub(super) struct Output {
    path: Option<String>,
    invalid: bool,
}

impl Output {
    pub(super) fn record(&mut self, json: &str) {
        match serde_json::from_str::<String>(json) {
            Ok(path) if self.path.is_none() => self.path = Some(path),
            _ => self.invalid = true,
        }
    }

    pub(super) async fn resolve(self, dir: &Path) -> Result<(String, u64), String> {
        let path = self
            .path
            .filter(|_| !self.invalid)
            .ok_or("yt-dlp não identificou um único arquivo final")?;
        let file = Path::new(&path);
        if !file.parent().is_some_and(|p| super::destination::same_path(p, dir)) {
            return Err("Destino diferente da pasta de downloads".into());
        }
        let metadata = tokio::fs::symlink_metadata(file)
            .await
            .map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err("Arquivo final vazio ou inválido".into());
        }
        Ok((path, metadata.len()))
    }
}

// O arquivo já pode existir antes da tarefa ou ser usado em outro recorte.
// Nunca substitua o original, inclusive se o nome do trecho já existir.
fn publish(mut tmp: TempPath, source: &Path) -> Result<PathBuf, String> {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Nome inválido")?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("Extensão inválida")?;
    for index in 0..1000 {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!(" ({index})")
        };
        let target = source.with_file_name(format!("{stem} [clip]{suffix}.{ext}"));
        let mut attempt = 0;
        loop {
            match tmp.persist_noclobber(&target) {
                Ok(()) => return Ok(target),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    tmp = e.path;
                    break;
                }
                // Defender/AV no Windows pode travar o arquivo por alguns ms após o ffmpeg sair.
                Err(e) if cfg!(windows) && e.error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 5 => {
                    tmp = e.path;
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(50 * attempt as u64));
                }
                Err(e) => return Err(format!("Finalizar corte: {}", e.error)),
            }
        }
    }
    Err("Não há nome livre para o trecho".into())
}

pub(super) async fn cut(
    job: &mut Job,
    ffmpeg: &Path,
    full_path: &str,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<(String, u64), String> {
    let source = PathBuf::from(full_path);
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("Extensão inválida")?;
    let tmp = tempfile::Builder::new()
        .prefix(".linkfetcher.cuttmp.")
        .suffix(&format!(".{ext}"))
        .tempfile_in(source.parent().ok_or("Pasta inválida")?)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-y"]);
    if let Some(st) = start {
        cmd.arg("-ss").arg(st.to_string());
    }
    cmd.arg("-i").arg(&source);
    if let Some(en) = end {
        cmd.arg("-t").arg((en - start.unwrap_or(0.0)).to_string());
    }
    cmd.args(["-c", "copy"]).arg(&tmp);
    let (status, stderr) = job.run(&mut cmd, |_| {}).await?;
    if !status.success() {
        let message = clean_error_message(&stderr);
        return Err(if message.is_empty() {
            format!("ffmpeg: {status}")
        } else {
            message
        });
    }
    let size = tokio::fs::metadata(&tmp)
        .await
        .map_err(|e| e.to_string())?
        .len();
    if size == 0 {
        return Err("O recorte ficou vazio".into());
    }
    job.commit()?;
    let path = tokio::task::spawn_blocking(move || publish(tmp, &source))
        .await
        .map_err(|e| e.to_string())??;
    Ok((path.to_string_lossy().into_owned(), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_unique_after_move_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Vídeo final.mkv");
        std::fs::write(&path, b"full").unwrap();
        std::fs::write(dir.path().join("other.mp4"), b"other").unwrap();
        let json = serde_json::to_string(&path).unwrap();
        let mut one = Output::default();
        one.record(&json);
        assert_eq!(
            one.resolve(dir.path()).await.unwrap(),
            (path.to_string_lossy().into_owned(), 4)
        );

        for markers in [vec![], vec!["NA"], vec![&json, &json], vec!["NA", &json]] {
            let mut output = Output::default();
            for marker in markers {
                output.record(marker);
            }
            assert!(output.resolve(dir.path()).await.is_err());
        }
        std::fs::write(&path, b"").unwrap();
        let mut empty = Output::default();
        empty.record(&json);
        assert!(empty.resolve(dir.path()).await.is_err());
    }

    #[test]
    fn concurrent_cuts_keep_original_and_existing_clip() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("video.mp4");
        let existing = dir.path().join("video [clip].mp4");
        std::fs::write(&source, b"original").unwrap();
        std::fs::write(&existing, b"previous").unwrap();
        let create = |bytes: &[u8]| {
            let tmp = tempfile::NamedTempFile::new_in(dir.path())
                .unwrap()
                .into_temp_path();
            std::fs::write(&tmp, bytes).unwrap();
            publish(tmp, &source).unwrap()
        };
        let (first, second) = std::thread::scope(|scope| {
            let a = scope.spawn(|| create(b"first"));
            let b = scope.spawn(|| create(b"second"));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        assert_eq!(std::fs::read(second).unwrap(), b"second");
        assert_eq!(std::fs::read(source).unwrap(), b"original");
        assert_eq!(std::fs::read(existing).unwrap(), b"previous");
    }

    #[test]
    fn cancellation_between_stages_wins_and_retry_is_independent() {
        let id = "lf-test-between-stages";
        let mut first = Job::start(id).unwrap();
        assert!(Job::start(id).is_err());
        assert!(cancel(id, false));
        assert!(first.commit().is_err());
        drop(first);
        let mut second = Job::start(id).unwrap();
        second.commit().unwrap();
        assert!(!cancel(id, false));
    }

    // O próprio executável de testes é o processo filho, sem shell ou Python.
    #[test]
    fn pipe_fixture() {
        use std::io::Write;
        let Ok(mode) = std::env::var("LF_PIPE_FIXTURE") else {
            return;
        };
        if mode == "long" {
            println!("LF_STARTED");
            std::io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(20));
        } else {
            for _ in 0..256 {
                std::io::stdout().write_all(&[b'x'; 4096]).unwrap();
                std::io::stderr().write_all(&[b'y'; 4096]).unwrap();
            }
            println!();
            eprintln!("LF_TAIL");
            print!("LF_FINAL=é");
            std::io::stdout().flush().unwrap();
            std::process::exit(0);
        }
    }

    fn fixture(mode: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "fs::desktop::tests::pipe_fixture", "--nocapture"])
            .env("LF_PIPE_FIXTURE", mode);
        cmd
    }

    #[tokio::test]
    async fn drains_large_interleaved_output_and_last_line_without_newline() {
        let mut job = Job::start("lf-test-pipes").unwrap();
        let mut last = String::new();
        let mut cmd = fixture("large");
        let (status, stderr) = tokio::time::timeout(
            Duration::from_secs(10),
            job.run(&mut cmd, |line| last = line.to_owned()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(status.success());
        assert_eq!(last, "LF_FINAL=é");
        assert!(stderr.trim().ends_with("LF_TAIL"));
        assert!(stderr.len() <= 4000);
    }

    #[tokio::test]
    async fn second_process_can_be_cancelled_before_commit() {
        let id = "lf-test-cut-cancel";
        let mut job = Job::start(id).unwrap();
        let mut cmd = fixture("long");
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            job.run(&mut cmd, |line| {
                if line.contains("LF_STARTED") {
                    assert!(cancel(id, false));
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "Download cancelado");
        assert!(job.commit().is_err());
    }

    #[tokio::test]
    async fn failed_cut_keeps_original_and_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("video.mp4");
        std::fs::write(&source, b"full").unwrap();
        let mut job = Job::start("lf-test-cut-failure").unwrap();
        let ffmpeg = dir.path().join("missing-ffmpeg");
        assert!(
            cut(&mut job, &ffmpeg, source.to_str().unwrap(), None, Some(1.0))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"full");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_active_cut_removes_only_its_temporary_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = dir.path().join("ffmpeg");
        let source = dir.path().join("video.mp4");
        let ready = dir.path().join("ready");
        std::fs::write(&source, b"original").unwrap();
        std::fs::write(
            &ffmpeg,
            r#"#!/bin/sh
for dest do :; done
printf partial > "$dest"
touch "$(dirname "$0")/ready"
exec sleep 20
"#,
        )
        .unwrap();
        std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
        let id = "lf-test-active-cut";
        let mut job = Job::start(id).unwrap();
        let stop = async {
            while !ready.exists() {
                sleep(Duration::from_millis(5)).await;
            }
            assert!(cancel(id, false));
        };
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                cut(&mut job, &ffmpeg, source.to_str().unwrap(), None, Some(1.0)),
                stop
            )
            .0
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "Download cancelado");
        assert_eq!(std::fs::read(&source).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[tokio::test]
    async fn output_line_is_bounded() {
        let mut reader = BufReader::new(tokio::io::repeat(b'x'));
        let mut bytes = Vec::new();
        assert!(read_line(&mut reader, &mut bytes).await.is_err());
        assert_eq!(bytes.len(), 16 * 1024 * 1024 + 1);
    }
}

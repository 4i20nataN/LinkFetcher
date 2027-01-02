//! Abrange o intervalo entre o pedido da UI e a entrada na fila Kotlin.
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

static JOBS: LazyLock<Mutex<HashMap<String, watch::Sender<Option<bool>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) struct Job {
    id: String,
    cancel: watch::Receiver<Option<bool>>,
}

pub(super) fn cancel(id: &str, cleanup: bool) -> bool {
    let jobs = JOBS.lock().unwrap();
    let Some(tx) = jobs.get(id) else { return false };
    tx.send_modify(|request| *request = Some(request.unwrap_or(false) || cleanup));
    true
}

impl Job {
    pub(super) fn start(id: &str) -> Result<Self, String> {
        let mut jobs = JOBS.lock().unwrap();
        if id.trim().is_empty() || jobs.contains_key(id) {
            return Err("Identificador de download inválido ou em uso".into());
        }
        let (tx, cancel) = watch::channel(None);
        jobs.insert(id.to_owned(), tx);
        Ok(Self {
            id: id.to_owned(),
            cancel,
        })
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.cancel.borrow().is_some() {
            Err("Download cancelado".into())
        } else {
            Ok(())
        }
    }

    // O execute continua sendo aguardado até o Kotlin liberar o processo e
    // o .part. Nenhum callback de uma tentativa anterior alcança a retomada.
    pub(super) async fn run<T, F, C, R>(&mut self, execute: F, stop: C) -> Result<T, String>
    where
        F: std::future::Future<Output = Result<T, String>>,
        C: Fn(bool) -> R,
        R: std::future::Future<Output = Result<bool, String>>,
    {
        self.check()?;
        tokio::pin!(execute);
        let mut stopping = false;
        loop {
            tokio::select! {
                result = &mut execute => {
                    self.check()?;
                    return result;
                }
                _ = self.cancel.changed(), if !stopping => {
                    stopping = true;
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(50)), if stopping => {}
            }
            let cleanup = self.cancel.borrow().unwrap_or(false);
            if stop(cleanup).await? {
                let _ = execute.await;
                return Err("Download cancelado".into());
            }
            // O registro Kotlin pode ainda estar em trânsito na primeira tentativa.
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        JOBS.lock().unwrap().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_before_plugin_prevents_start_and_allows_reuse() {
        let id = "mobile-before";
        let mut job = Job::start(id).unwrap();
        assert!(Job::start(id).is_err());
        assert!(cancel(id, false));
        let result: Result<(), String> = job
            .run(async { panic!("started") }, |_| async { panic!("stop") })
            .await;
        assert!(result.is_err());
        drop(job);
        assert!(Job::start(id).is_ok());
    }

    #[tokio::test]
    async fn cancellation_reaches_native_registration_even_when_late() {
        use std::cell::Cell;
        let id = "mobile-after";
        let mut job = Job::start(id).unwrap();
        let attempts = Cell::new(0);
        let finished = tokio::sync::Notify::new();
        let run = job.run(
            async {
                cancel(id, true);
                finished.notified().await;
                Ok(())
            },
            |cleanup| {
                assert!(cleanup);
                attempts.set(attempts.get() + 1);
                if attempts.get() == 2 {
                    finished.notify_one();
                }
                std::future::ready(Ok(attempts.get() == 2))
            },
        );
        assert!(tokio::time::timeout(std::time::Duration::from_secs(2), run)
            .await
            .unwrap()
            .is_err());
        assert_eq!(attempts.get(), 2);
    }
}

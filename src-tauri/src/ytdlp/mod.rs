pub mod binary;
pub mod probe;
pub mod search;
pub mod args;

#[cfg(not(target_os = "android"))]
fn next_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}-internal-{}", SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

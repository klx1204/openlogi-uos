//! The `tracing` setup every OpenLogi process shares.
//!
//! Which variable holds the filter and what a process logs without it are one
//! decision ([`crate::env::LOG`], [`crate::env::LOG_DEFAULT`]); so is turning
//! the two into a filter. A process that spells that step itself can fall back
//! to something else, or to nothing, and nobody would notice until a bug report
//! arrives without logs. Behind the `logging` feature so the portable core
//! stays free of `tracing-subscriber`.

use tracing_subscriber::EnvFilter;

/// The filter every process installs: [`crate::env::LOG`] when it is set and
/// parses, otherwise [`crate::env::LOG_DEFAULT`].
#[must_use]
pub fn env_filter() -> EnvFilter {
    EnvFilter::try_from_env(crate::env::LOG)
        .unwrap_or_else(|_| EnvFilter::new(crate::env::LOG_DEFAULT))
}

/// Log to stderr through [`env_filter`] — the whole setup for a process that,
/// unlike the agent, keeps no log file of its own.
///
/// # Panics
///
/// If a global `tracing` subscriber is already installed; call it once, first
/// thing in `main`.
pub fn init_stderr() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env_filter())
        .init();
    install_log_bridge();
}

/// Forward the `log` crate (wgpu, GPUI's platform layer) into `tracing`.
///
/// GPUI and wgpu log through `log`, while OpenLogi configures only `tracing`;
/// without this bridge driver errors and adapter details never reach stderr.
///
/// Repeated identical messages are rate-limited per window. A broken Wayland
/// connection (for example KWin rejecting Mali's `mali_buffer_sharing`
/// extension on UOS 20) makes `wayland-backend` log the same protocol error
/// on every event-loop dispatch; without this guard that turns a 5 µs loop
/// into a journal flood that can bring the whole system down.
fn install_log_bridge() {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    const DUPLICATE_WINDOW: Duration = Duration::from_secs(60);
    const MAX_TRACKED_MESSAGES: usize = 256;

    struct Entry {
        first: Instant,
        suppressed: u64,
    }

    /// Returns `None` when this message should be dropped, or the number of
    /// suppressed repeats since the previous emission.
    fn allow(level: log::Level, target: &str, message: &str) -> Option<u64> {
        static STATE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
        let now = Instant::now();
        let key = format!("{level}|{target}|{message}");
        let mut map = STATE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() > MAX_TRACKED_MESSAGES {
            map.clear();
        }
        match map.get_mut(&key) {
            Some(entry) if now.duration_since(entry.first) < DUPLICATE_WINDOW => {
                entry.suppressed = entry.suppressed.saturating_add(1);
                None
            }
            Some(entry) => {
                let suppressed = entry.suppressed;
                entry.first = now;
                entry.suppressed = 0;
                Some(suppressed)
            }
            None => {
                map.insert(
                    key,
                    Entry {
                        first: now,
                        suppressed: 0,
                    },
                );
                Some(0)
            }
        }
    }

    struct Bridge;
    impl log::Log for Bridge {
        fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            let target = record.target();
            let message = record.args().to_string();
            let Some(suppressed) = allow(record.level(), target, &message) else {
                return;
            };
            let suffix = if suppressed > 0 {
                format!(" (repeated {suppressed} more times)")
            } else {
                String::new()
            };
            match record.level() {
                log::Level::Error => {
                    tracing::error!("{target}: {message}{suffix}");
                }
                log::Level::Warn => {
                    tracing::warn!("{target}: {message}{suffix}");
                }
                log::Level::Info => {
                    tracing::info!("{target}: {message}{suffix}");
                }
                log::Level::Debug => {
                    tracing::debug!("{target}: {message}{suffix}");
                }
                log::Level::Trace => {
                    tracing::trace!("{target}: {message}{suffix}");
                }
            }
        }
        fn flush(&self) {}
    }
    static BRIDGE: Bridge = Bridge;
    if log::set_logger(&BRIDGE).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
}

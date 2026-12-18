//! Exit diagnostics: make sure the log file records *why* the bot stopped.
//!
//! Panics normally print only to stderr (the terminal), which is lost when the
//! window closes. The hook below also writes them to the log file.

use std::{
    any::Any,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use azalea::Client;
use tokio::sync::broadcast::error::RecvError;
use tracing::{info, warn};

use crate::state::State;

/// Extracts a readable message from a panic payload.
pub fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Builds the single log entry written for a panic.
pub fn format_panic_report(
    thread: &str,
    location: Option<(&str, u32)>,
    message: &str,
    backtrace: &str,
) -> String {
    let at = match location {
        Some((file, line)) => format!("{file}:{line}"),
        None => "unknown location".to_owned(),
    };
    format!("PANIC in thread '{thread}' at {at}: {message}\nBacktrace:\n{backtrace}")
}

/// Logs panics to the tracing output (and therefore the log file), then runs the
/// default hook so the terminal still shows them.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let report = format_panic_report(
            thread.name().unwrap_or("<unnamed>"),
            info.location().map(|l| (l.file(), l.line())),
            &panic_payload_message(info.payload()),
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        tracing::error!("{report}");
        default_hook(info);
    }));
}

fn uptime_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// How long without a game tick before the watchdog reports a stall.
const TICK_STALL_REPORT_MS: u64 = 5_000;
/// Re-report a continuing stall this often.
const STALL_REPEAT_MS: u64 = 15_000;
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(2);
const HEARTBEAT_EVERY: u64 = 15; // watchdog intervals (30 s)

/// Describes a tick stall for the log line.
pub fn describe_stall(stalled_ms: u64, status: &str) -> String {
    format!(
        "No game ticks for {}s (status: {status}). The connection is dead or the client is \
         frozen; check the server log for why the bot left.",
        stalled_ms / 1000
    )
}

/// Aborts the wrapped task when dropped (so aborting the watchdog also stops its ticker).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Background watchdog: logs when game ticks stop (dead connection or frozen client),
/// when the shared state or world locks stay held for over a second, and a periodic
/// heartbeat so the log shows when the bot was last alive.
pub fn spawn_watchdog(bot: Client, state: State) -> tokio::task::JoinHandle<()> {
    let last_tick = Arc::new(AtomicU64::new(uptime_ms()));

    let ticker_last = last_tick.clone();
    let mut ticks = bot.get_tick_broadcaster();
    let ticker = AbortOnDrop(tokio::spawn(async move {
        loop {
            match ticks.recv().await {
                Ok(()) | Err(RecvError::Lagged(_)) => {
                    ticker_last.store(uptime_ms(), Ordering::Relaxed);
                }
                Err(RecvError::Closed) => {
                    warn!("Game tick broadcaster closed.");
                    break;
                }
            }
        }
    }));

    tokio::spawn(async move {
        let mut stalled_since: Option<u64> = None;
        let mut last_report = 0_u64;
        let mut rounds = 0_u64;
        loop {
            tokio::time::sleep(WATCHDOG_INTERVAL).await;
            rounds += 1;
            let now = uptime_ms();
            let since = now.saturating_sub(last_tick.load(Ordering::Relaxed));

            if since >= TICK_STALL_REPORT_MS {
                if stalled_since.is_none() || now.saturating_sub(last_report) >= STALL_REPEAT_MS {
                    let status = state
                        .0
                        .try_lock_for(Duration::from_millis(200))
                        .map_or_else(|| "state locked".to_owned(), |rt| rt.active_status.clone());
                    warn!("{}", describe_stall(since, &status));
                    last_report = now;
                }
                stalled_since.get_or_insert(now);
            } else if let Some(start) = stalled_since.take() {
                info!(
                    "Game ticks resumed after a stall of about {}s.",
                    now.saturating_sub(start) / 1000 + since / 1000
                );
            }

            // Lock probes run on a blocking thread so they can never stall the runtime.
            let probe_state = state.clone();
            let probe_bot = bot.clone();
            let probe = tokio::task::spawn_blocking(move || {
                let state_ok = probe_state.0.try_lock_for(Duration::from_secs(1)).is_some();
                let world_ok = probe_bot.ecs.try_read_for(Duration::from_secs(1)).is_some();
                (state_ok, world_ok)
            });
            if let Ok((state_ok, world_ok)) = probe.await {
                if !state_ok {
                    warn!("Shared bot state has been locked for over 1s (possible deadlock).");
                }
                if !world_ok {
                    warn!("Client ECS lock has been held for over 1s (client may be frozen).");
                }
            }

            if rounds.is_multiple_of(HEARTBEAT_EVERY) {
                let status = state.0.lock().active_status.clone();
                info!("Heartbeat: alive, status={status}, last game tick {since}ms ago");
            }

            if ticker.0.is_finished() {
                break;
            }
        }
    })
}

/// Logs a clear line when the user presses Ctrl+C, then exits.
pub fn spawn_ctrl_c_logger() {
    tokio::spawn(async {
        if tokio::signal::ctrl_c().await.is_ok() {
            tracing::warn!("Ctrl+C received; shutting down.");
            // Give the non-blocking stdout logger thread a brief window to print.
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::process::exit(130);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn stall_message_reports_seconds_and_status() {
        let msg = describe_stall(7_400, "woodcut");
        assert!(msg.contains("7s"));
        assert!(msg.contains("woodcut"));
    }

    use super::*;

    #[test]
    fn payload_message_handles_str_string_and_other() {
        let s: Box<dyn Any + Send> = Box::new("boom");
        assert_eq!(panic_payload_message(&*s), "boom");
        let owned: Box<dyn Any + Send> = Box::new(String::from("bang"));
        assert_eq!(panic_payload_message(&*owned), "bang");
        let other: Box<dyn Any + Send> = Box::new(42_u32);
        assert_eq!(panic_payload_message(&*other), "non-string panic payload");
    }

    #[test]
    fn panic_report_includes_thread_location_and_message() {
        let r = format_panic_report("brain", Some(("src/work.rs", 12)), "oops", "bt");
        assert!(r.contains("thread 'brain'"));
        assert!(r.contains("src/work.rs:12"));
        assert!(r.contains("oops"));
        assert!(format_panic_report("t", None, "m", "bt").contains("unknown location"));
    }
}

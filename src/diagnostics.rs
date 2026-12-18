//! Exit diagnostics: make sure the log file records *why* the bot stopped.
//!
//! Panics normally print only to stderr (the terminal), which is lost when the
//! window closes. The hook below also writes them to the log file.

use std::{any::Any, time::Duration};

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

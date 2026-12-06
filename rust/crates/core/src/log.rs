//! Zero-dependency structured level-filtered logger (`ORPHEUS_LOG` / `--log-level`).

use std::{
    fmt,
    str::FromStr,
    sync::atomic::{AtomicU8, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Log severity ordered from most critical (`Error`) to most verbose (`Trace`).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Error,
            2 => Self::Warn,
            3 => Self::Info,
            4 => Self::Debug,
            5 => Self::Trace,
            _ => Self::Info,
        }
    }
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Ok(Self::Error),
            "warn" | "warning" => Ok(Self::Warn),
            "info" => Ok(Self::Info),
            "debug" => Ok(Self::Debug),
            "trace" => Ok(Self::Trace),
            other => Err(format!(
                "invalid log level '{other}' (expected error, warn, info, debug, or trace)"
            )),
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

static MAX_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Info as u8);

/// Initialize the global log threshold from the `ORPHEUS_LOG` environment variable
/// if set to a valid level name.
pub fn init_from_env() {
    if let Ok(raw) = std::env::var("ORPHEUS_LOG") {
        if let Ok(level) = raw.parse::<LogLevel>() {
            set_log_level(level);
        }
    }
}

/// Set the global maximum log verbosity.
pub fn set_log_level(level: LogLevel) {
    MAX_LEVEL.store(level as u8, Ordering::Relaxed);
}

/// Read the active global maximum log verbosity.
pub fn log_level() -> LogLevel {
    LogLevel::from_u8(MAX_LEVEL.load(Ordering::Relaxed))
}

/// Return `true` when `level` passes the active threshold.
#[inline]
pub fn enabled(level: LogLevel) -> bool {
    (level as u8) <= MAX_LEVEL.load(Ordering::Relaxed)
}

/// Format a single structured log line (separated for deterministic unit testing).
pub fn format_record(level: LogLevel, target: &str, args: fmt::Arguments<'_>) -> String {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = elapsed.as_secs();
    let millis = elapsed.subsec_millis();
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("worker");
    format!("[{secs}.{millis:03}] [{level}] [{thread_name}] {target}: {args}")
}

/// Emit a formatted log line to `stderr` if `level` is enabled.
pub fn emit(level: LogLevel, target: &str, args: fmt::Arguments<'_>) {
    if !enabled(level) {
        return;
    }
    eprintln!("{}", format_record(level, target, args));
}

#[macro_export]
macro_rules! log_error {
    ($target:expr, $($arg:tt)+) => {
        if $crate::log::enabled($crate::log::LogLevel::Error) {
            $crate::log::emit($crate::log::LogLevel::Error, $target, format_args!($($arg)+));
        }
    };
}

#[macro_export]
macro_rules! log_warn {
    ($target:expr, $($arg:tt)+) => {
        if $crate::log::enabled($crate::log::LogLevel::Warn) {
            $crate::log::emit($crate::log::LogLevel::Warn, $target, format_args!($($arg)+));
        }
    };
}

#[macro_export]
macro_rules! log_info {
    ($target:expr, $($arg:tt)+) => {
        if $crate::log::enabled($crate::log::LogLevel::Info) {
            $crate::log::emit($crate::log::LogLevel::Info, $target, format_args!($($arg)+));
        }
    };
}

#[macro_export]
macro_rules! log_debug {
    ($target:expr, $($arg:tt)+) => {
        if $crate::log::enabled($crate::log::LogLevel::Debug) {
            $crate::log::emit($crate::log::LogLevel::Debug, $target, format_args!($($arg)+));
        }
    };
}

#[macro_export]
macro_rules! log_trace {
    ($target:expr, $($arg:tt)+) => {
        if $crate::log::enabled($crate::log::LogLevel::Trace) {
            $crate::log::emit($crate::log::LogLevel::Trace, $target, format_args!($($arg)+));
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_level_parses_and_filters_monotonically() {
        assert_eq!("ERROR".parse::<LogLevel>(), Ok(LogLevel::Error));
        assert_eq!("warn".parse::<LogLevel>(), Ok(LogLevel::Warn));
        assert_eq!("info".parse::<LogLevel>(), Ok(LogLevel::Info));
        assert_eq!("Debug".parse::<LogLevel>(), Ok(LogLevel::Debug));
        assert_eq!("trace".parse::<LogLevel>(), Ok(LogLevel::Trace));
        assert!("verbose".parse::<LogLevel>().is_err());

        set_log_level(LogLevel::Warn);
        assert_eq!(log_level(), LogLevel::Warn);
        assert!(enabled(LogLevel::Error));
        assert!(enabled(LogLevel::Warn));
        assert!(!enabled(LogLevel::Info));
        assert!(!enabled(LogLevel::Debug));
        set_log_level(LogLevel::Info);

        let line = format_record(
            LogLevel::Info,
            "orpheus::test",
            format_args!("ready {}", 42),
        );
        assert!(line.contains("[INFO]"), "{line}");
        assert!(line.contains("orpheus::test: ready 42"), "{line}");
    }
}

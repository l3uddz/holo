//! Once-only conditional default signal registration with RAII restoration.
//!
//! `signal-hook` keeps its OS signal handler installed even after an action is
//! unregistered. Registering a conditional default action once per signal
//! ensures signals fall back to their default disposition whenever no active
//! scope suppresses them.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result, ensure};
use signal_hook::consts::{FORBIDDEN, SIGINT, SIGQUIT};
use signal_hook::flag;

struct Entry {
    signal: i32,
    default_enabled: Arc<AtomicBool>,
    suppressed: usize,
}

static REGISTRY: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Result of inspecting the process's ignored-signal mask (`SigIgn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalFilter {
    /// `/proc/self/status` was readable; holds only the requested signals
    /// whose disposition is not `SIG_IGN`.
    Known(Vec<i32>),
    /// `/proc/self/status` could not be read or parsed.
    Unknown,
}

/// Filters `signals` to those not currently ignored (`SIG_IGN`) according to
/// `/proc/self/status`.
#[must_use]
pub fn unignored(signals: &[i32]) -> SignalFilter {
    unignored_from_status(signals, Path::new("/proc/self/status"))
}

fn unignored_from_status(signals: &[i32], path: &Path) -> SignalFilter {
    let Some(mask) = ignored_signals(path) else {
        return SignalFilter::Unknown;
    };
    let allowed = signals
        .iter()
        .copied()
        .filter(|&signal| {
            u32::try_from(signal.saturating_sub(1))
                .ok()
                .filter(|_| signal > 0)
                .and_then(|bit| 1_u64.checked_shl(bit))
                .is_some_and(|flag| mask & flag == 0)
        })
        .collect();
    SignalFilter::Known(allowed)
}

/// Linux numbers the bits of `SigIgn` from signal 1. Read just that field,
/// since the process name elsewhere in the file need not be UTF-8.
fn ignored_signals(path: &Path) -> Option<u64> {
    let status = std::fs::read(path).ok()?;
    let mask = status
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"SigIgn:"))?;
    u64::from_str_radix(std::str::from_utf8(mask).ok()?.trim(), 16).ok()
}

/// Guard over a set of signals whose conditional default actions are registered
/// once per process.
///
/// Call [`Self::suppress`] to disable default termination while custom signal
/// handling or child handoff runs, and [`Self::restore`] (or drop the guard) to
/// re-enable default handling once no active scope suppresses that signal.
pub struct ConditionalDefaults {
    signals: Vec<i32>,
    suppressed: bool,
}

impl ConditionalDefaults {
    /// Lets a foreground child handle terminal interrupts while its parent waits.
    /// Executing the child resets caught handlers but preserves ignored
    /// signals. Leave inherited ignores alone in both processes. If the
    /// kernel's signal mask is unavailable, preserve both dispositions.
    ///
    /// # Errors
    ///
    /// Fails when `signal-hook` cannot register a signal handler.
    pub fn for_foreground_child() -> Result<Self> {
        Self::foreground_with_status(Path::new("/proc/self/status"))
    }

    fn foreground_with_status(path: &Path) -> Result<Self> {
        // Only install a handler when we know it won't replace an ignore.
        let signals = match unignored_from_status(&[SIGINT, SIGQUIT], path) {
            SignalFilter::Known(signals) => signals,
            SignalFilter::Unknown => Vec::new(),
        };
        let mut guard = Self::register(&signals, "failed to handle terminal interrupts")?;
        guard.suppress();
        Ok(guard)
    }

    /// Ensures a conditional default handler is registered once for each signal
    /// in `signals`. Defaults remain enabled until [`Self::suppress`] is called.
    ///
    /// # Errors
    ///
    /// Fails when `signal-hook` cannot register a signal handler.
    pub fn register(signals: &[i32], context: &'static str) -> Result<Self> {
        for &signal in signals {
            ensure!(
                !FORBIDDEN.contains(&signal),
                "{context}: signal {signal} cannot be handled"
            );
        }
        let mut unique = Vec::with_capacity(signals.len());
        let mut registry = lock_registry();
        for &signal in signals {
            if unique.contains(&signal) {
                continue;
            }
            if !registry.iter().any(|entry| entry.signal == signal) {
                let default_enabled = Arc::new(AtomicBool::new(true));
                flag::register_conditional_default(signal, Arc::clone(&default_enabled))
                    .context(context)?;
                registry.push(Entry {
                    signal,
                    default_enabled,
                    suppressed: 0,
                });
            }
            unique.push(signal);
        }
        Ok(Self {
            signals: unique,
            suppressed: false,
        })
    }

    /// Suppresses default signal termination for this guard's signals.
    pub fn suppress(&mut self) {
        if self.suppressed {
            return;
        }
        let mut registry = lock_registry();
        for &signal in &self.signals {
            if let Some(entry) = registry.iter_mut().find(|entry| entry.signal == signal) {
                entry.suppressed += 1;
                entry.default_enabled.store(false, Ordering::SeqCst);
            }
        }
        self.suppressed = true;
    }

    /// Releases this guard's suppression, restoring default signal termination
    /// once no other guard suppresses the same signal.
    pub fn restore(&mut self) {
        if !self.suppressed {
            return;
        }
        let mut registry = lock_registry();
        for &signal in &self.signals {
            if let Some(entry) = registry.iter_mut().find(|entry| entry.signal == signal) {
                entry.suppressed = entry.suppressed.saturating_sub(1);
                if entry.suppressed == 0 {
                    entry.default_enabled.store(true, Ordering::SeqCst);
                }
            }
        }
        self.suppressed = false;
    }
}

impl Drop for ConditionalDefaults {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Reports whether a conditional default handler is registered for `signal`
/// and currently enabled (`Some(true)`), suppressed (`Some(false)`), or not
/// registered (`None`).
#[must_use]
pub fn default_enabled(signal: i32) -> Option<bool> {
    lock_registry()
        .iter()
        .find(|entry| entry.signal == signal)
        .map(|entry| entry.default_enabled.load(Ordering::SeqCst))
}

fn lock_registry() -> MutexGuard<'static, Vec<Entry>> {
    REGISTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use signal_hook::consts::SIGUSR2;

    use super::*;

    fn is_default_enabled(signal: i32) -> bool {
        lock_registry()
            .iter()
            .find(|entry| entry.signal == signal)
            .is_some_and(|entry| entry.default_enabled.load(Ordering::SeqCst))
    }

    #[test]
    fn unknown_signal_dispositions_leave_both_terminal_signals_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status");
        for input in [None, Some("Name:\tholo\n"), Some("SigIgn:\tinvalid\n")] {
            if let Some(status) = input {
                std::fs::write(&path, status).unwrap();
            }
            let guard = ConditionalDefaults::foreground_with_status(&path).unwrap();
            assert!(guard.signals.is_empty(), "{input:?}: {:?}", guard.signals);
        }
    }

    #[test]
    fn nested_scopes_refcount_default_suppression() {
        let mut outer = ConditionalDefaults::register(&[SIGUSR2], "register SIGUSR2").unwrap();
        let mut inner = ConditionalDefaults::register(&[SIGUSR2], "register SIGUSR2").unwrap();
        assert!(is_default_enabled(SIGUSR2));

        outer.suppress();
        assert!(!is_default_enabled(SIGUSR2));

        inner.suppress();
        assert!(!is_default_enabled(SIGUSR2));

        drop(inner);
        assert!(!is_default_enabled(SIGUSR2));

        outer.restore();
        assert!(is_default_enabled(SIGUSR2));
    }

    #[test]
    fn rejects_forbidden_signals_without_panicking() {
        let err = ConditionalDefaults::register(&[signal_hook::consts::SIGILL], "register")
            .err()
            .expect("SIGILL must fail");
        assert!(err.to_string().contains("cannot be handled"), "{err}");
    }

    #[test]
    fn unignored_filters_ignored_bits_and_distinguishes_unknown() {
        use signal_hook::consts::{SIGHUP, SIGTERM};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status");
        assert_eq!(
            unignored_from_status(&[SIGINT, SIGTERM, SIGHUP], &path),
            SignalFilter::Unknown
        );
        std::fs::write(&path, "Name:\tholo\nSigIgn:\tnot-hex\n").unwrap();
        assert_eq!(
            unignored_from_status(&[SIGINT, SIGTERM, SIGHUP], &path),
            SignalFilter::Unknown
        );

        // SIGHUP=1 (bit 0 -> 0x1), SIGINT=2 (bit 1 -> 0x2), SIGTERM=15 (bit 14 -> 0x4000).
        let mask = (1_u64 << (SIGHUP - 1)) | (1_u64 << (SIGTERM - 1));
        std::fs::write(&path, format!("Name:\tholo\nSigIgn:\t{mask:016x}\n")).unwrap();
        assert_eq!(
            unignored_from_status(&[SIGINT, SIGTERM, SIGHUP], &path),
            SignalFilter::Known(vec![SIGINT])
        );

        std::fs::write(&path, "Name:\tholo\nSigIgn:\t0000000000000000\n").unwrap();
        assert_eq!(
            unignored_from_status(&[SIGINT, SIGTERM, SIGHUP], &path),
            SignalFilter::Known(vec![SIGINT, SIGTERM, SIGHUP])
        );
    }
}

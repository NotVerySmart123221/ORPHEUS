//! Windows 1ms multimedia timer resolution RAII guard (`timeBeginPeriod(1)`).
//!
//! Keeps active game servers on a 1ms OS scheduling quantum on Windows so 62.5 Hz
//! (16ms) tick loops do not suffer default 15.6ms sleep jitter, while releasing the
//! higher timer resolution automatically once no active rooms remain.

use std::sync::atomic::{AtomicUsize, Ordering};

static ACTIVE_GUARDS: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

/// Reference-counted RAII guard holding Windows 1ms system timer resolution.
///
/// Multiple guards may be acquired concurrently across threads; `timeBeginPeriod(1)`
/// is invoked only on the `0 -> 1` transition and `timeEndPeriod(1)` only on `1 -> 0`.
/// On non-Windows platforms this is a zero-cost ref-counted no-op.
#[derive(Debug)]
pub struct HighResTimerGuard {
    active: bool,
}

impl HighResTimerGuard {
    /// Acquire the 1ms timer resolution guard.
    pub fn acquire() -> Self {
        let prev = ACTIVE_GUARDS.fetch_add(1, Ordering::AcqRel);
        if prev == 0 {
            #[cfg(windows)]
            // SAFETY: `timeBeginPeriod(1)` is a process-wide WinMM C API taking a plain `u32`
            // millisecond period. It is paired 1:1 with `timeEndPeriod(1)` on the `1 -> 0`
            // transition in `Drop`.
            unsafe {
                let _ = timeBeginPeriod(1);
            }
        }
        Self { active: true }
    }

    /// Number of currently live `HighResTimerGuard` handles in this process.
    pub fn active_count() -> usize {
        ACTIVE_GUARDS.load(Ordering::Acquire)
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let prev = ACTIVE_GUARDS.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                #[cfg(windows)]
                // SAFETY: Matches the `0 -> 1` `timeBeginPeriod(1)` call in `acquire()`.
                unsafe {
                    let _ = timeEndPeriod(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HighResTimerGuard;

    #[test]
    fn high_res_timer_guard_refcounts_cleanly() {
        let before = HighResTimerGuard::active_count();
        {
            let _g1 = HighResTimerGuard::acquire();
            assert_eq!(HighResTimerGuard::active_count(), before + 1);
            {
                let _g2 = HighResTimerGuard::acquire();
                assert_eq!(HighResTimerGuard::active_count(), before + 2);
            }
            assert_eq!(HighResTimerGuard::active_count(), before + 1);
        }
        assert_eq!(HighResTimerGuard::active_count(), before);
    }
}

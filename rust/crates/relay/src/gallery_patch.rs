//! Portable Win32 gallery-hook 8-byte atomic patch state machine and safe
//! hex-prefix formatter for `owwfd_relay.dll`.
//!
//! Ports the hardening guarantees from PRs `#213`, `#215`, and `#214`:
//! - Safe bounded hex-prefix formatting (48-byte cap, `<unavailable>` fallback).
//! - Explicit `PatchStatus::Indeterminate` when `FlushInstructionCache` or
//!   protection restore fails so callers never `VirtualFree` a published
//!   trampoline.
//! - Wine-only `PAGE_EXECUTE_WRITECOPY` fallback when `PAGE_EXECUTE_READWRITE`
//!   fails with `ERROR_INVALID_PARAMETER (87)` on a committed `MEM_MAPPED`
//!   `PAGE_EXECUTE_READ` page, rolling back with `ERROR_INVALID_DATA (13)` if
//!   the previous protection was not `PAGE_EXECUTE_READ`.

pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_MAPPED: u32 = 0x40000;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;

pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_INVALID_DATA: u32 = 13;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_INVALID_ADDRESS: u32 = 487;
pub const ERROR_RETRY: u32 = 1237;

pub const HEX_LOG_PREFIX_CAP: usize = 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryRegionInfo {
    pub state: u32,
    pub protect: u32,
    pub type_: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatchStatus {
    Applied,
    Rejected,
    Indeterminate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchOutcome {
    pub status: PatchStatus,
    pub error: u32,
    pub previous_protect: u32,
    pub used_execute_writecopy: bool,
    pub flush_failed: bool,
    pub restore_failed: bool,
}

impl PatchOutcome {
    pub const fn applied(&self) -> bool {
        matches!(self.status, PatchStatus::Applied)
    }

    pub const fn indeterminate(&self) -> bool {
        matches!(self.status, PatchStatus::Indeterminate)
    }

    const fn rejected(error: u32) -> Self {
        Self {
            status: PatchStatus::Rejected,
            error,
            previous_protect: 0,
            used_execute_writecopy: false,
            flush_failed: false,
            restore_failed: false,
        }
    }
}

pub trait PatchOps {
    fn is_wine(&self) -> bool;
    fn query_region(&mut self, address: usize) -> Option<MemoryRegionInfo>;
    fn protect8(&mut self, address: usize, new_protect: u32) -> Result<u32, u32>;
    fn compare_exchange8(
        &mut self,
        address: usize,
        expected: [u8; 8],
        replacement: [u8; 8],
    ) -> bool;
    fn flush8(&mut self, address: usize) -> Result<(), u32>;
}

pub fn patch_aligned8_with_ops<O: PatchOps>(
    ops: &mut O,
    address: usize,
    expected: [u8; 8],
    replacement: [u8; 8],
) -> PatchOutcome {
    if address % 8 != 0 {
        return PatchOutcome::rejected(ERROR_INVALID_ADDRESS);
    }

    let (previous_protect, used_execute_writecopy) =
        match ops.protect8(address, PAGE_EXECUTE_READWRITE) {
            Ok(prev) => (prev, false),
            Err(ERROR_INVALID_PARAMETER) if ops.is_wine() => {
                let eligible = ops.query_region(address).is_some_and(|region| {
                    region.state == MEM_COMMIT
                        && region.type_ == MEM_MAPPED
                        && region.protect == PAGE_EXECUTE_READ
                });
                if !eligible {
                    return PatchOutcome::rejected(ERROR_INVALID_PARAMETER);
                }
                match ops.protect8(address, PAGE_EXECUTE_WRITECOPY) {
                    Ok(prev) if prev == PAGE_EXECUTE_READ => (prev, true),
                    Ok(prev) => {
                        let restore_err = ops.protect8(address, prev).err();
                        if let Some(err) = restore_err {
                            return PatchOutcome {
                                status: PatchStatus::Indeterminate,
                                error: err,
                                previous_protect: prev,
                                used_execute_writecopy: true,
                                flush_failed: false,
                                restore_failed: true,
                            };
                        }
                        return PatchOutcome {
                            status: PatchStatus::Rejected,
                            error: ERROR_INVALID_DATA,
                            previous_protect: prev,
                            used_execute_writecopy: true,
                            flush_failed: false,
                            restore_failed: false,
                        };
                    }
                    Err(xwc_err) => return PatchOutcome::rejected(xwc_err),
                }
            }
            Err(err) => return PatchOutcome::rejected(err),
        };

    let exchanged = ops.compare_exchange8(address, expected, replacement);
    let flush_err = if exchanged {
        ops.flush8(address).err()
    } else {
        None
    };
    let restore_err = ops.protect8(address, previous_protect).err();

    if flush_err.is_some() || restore_err.is_some() {
        return PatchOutcome {
            status: PatchStatus::Indeterminate,
            error: flush_err.or(restore_err).unwrap_or(ERROR_RETRY),
            previous_protect,
            used_execute_writecopy,
            flush_failed: flush_err.is_some(),
            restore_failed: restore_err.is_some(),
        };
    }

    if exchanged {
        PatchOutcome {
            status: PatchStatus::Applied,
            error: ERROR_SUCCESS,
            previous_protect,
            used_execute_writecopy,
            flush_failed: false,
            restore_failed: false,
        }
    } else {
        PatchOutcome {
            status: PatchStatus::Rejected,
            error: ERROR_RETRY,
            previous_protect,
            used_execute_writecopy,
            flush_failed: false,
            restore_failed: false,
        }
    }
}

pub fn format_hex_prefix(label: &str, seq: i32, bytes: Option<&[u8]>) -> String {
    let Some(slice) = bytes else {
        return format!("  {label}#{seq} hex: <unavailable>");
    };
    let capped = &slice[..slice.len().min(HEX_LOG_PREFIX_CAP)];
    let mut out = String::with_capacity(32 + capped.len() * 3);
    use std::fmt::Write as _;
    let _ = write!(out, "  {label}#{seq} hex[{}]:", capped.len());
    for byte in capped {
        let _ = write!(out, " {byte:02X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeOps {
        wine: bool,
        region: Option<MemoryRegionInfo>,
        protect_results: std::collections::VecDeque<Result<u32, u32>>,
        protect_calls: Vec<u32>,
        cas_result: bool,
        cas_called: bool,
        flush_result: Result<(), u32>,
    }

    impl FakeOps {
        fn new(wine: bool) -> Self {
            Self {
                wine,
                region: Some(MemoryRegionInfo {
                    state: MEM_COMMIT,
                    protect: PAGE_EXECUTE_READ,
                    type_: MEM_MAPPED,
                }),
                protect_results: std::collections::VecDeque::new(),
                protect_calls: Vec::new(),
                cas_result: true,
                cas_called: false,
                flush_result: Ok(()),
            }
        }
    }

    impl PatchOps for FakeOps {
        fn is_wine(&self) -> bool {
            self.wine
        }

        fn query_region(&mut self, _address: usize) -> Option<MemoryRegionInfo> {
            self.region
        }

        fn protect8(&mut self, _address: usize, new_protect: u32) -> Result<u32, u32> {
            self.protect_calls.push(new_protect);
            self.protect_results
                .pop_front()
                .unwrap_or(Ok(PAGE_EXECUTE_READ))
        }

        fn compare_exchange8(
            &mut self,
            _address: usize,
            _expected: [u8; 8],
            _replacement: [u8; 8],
        ) -> bool {
            self.cas_called = true;
            self.cas_result
        }

        fn flush8(&mut self, _address: usize) -> Result<(), u32> {
            self.flush_result
        }
    }

    #[test]
    fn rejects_unaligned_address() {
        let mut ops = FakeOps::new(false);
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1003, [0; 8], [1; 8]);
        assert_eq!(outcome.status, PatchStatus::Rejected);
        assert_eq!(outcome.error, ERROR_INVALID_ADDRESS);
        assert!(ops.protect_calls.is_empty());
    }

    #[test]
    fn native_windows_never_attempts_execute_writecopy_on_error_87() {
        let mut ops = FakeOps::new(false);
        ops.protect_results.push_back(Err(ERROR_INVALID_PARAMETER));
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1000, [0; 8], [1; 8]);
        assert_eq!(outcome.status, PatchStatus::Rejected);
        assert_eq!(outcome.error, ERROR_INVALID_PARAMETER);
        assert_eq!(ops.protect_calls, vec![PAGE_EXECUTE_READWRITE]);
        assert!(!ops.cas_called);
    }

    #[test]
    fn wine_falls_back_to_execute_writecopy_on_mapped_rx_page() {
        let mut ops = FakeOps::new(true);
        ops.protect_results.push_back(Err(ERROR_INVALID_PARAMETER));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READ));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_WRITECOPY));
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1000, [0; 8], [1; 8]);
        assert!(outcome.applied());
        assert!(outcome.used_execute_writecopy);
        assert_eq!(outcome.error, ERROR_SUCCESS);
        assert_eq!(
            ops.protect_calls,
            vec![
                PAGE_EXECUTE_READWRITE,
                PAGE_EXECUTE_WRITECOPY,
                PAGE_EXECUTE_READ
            ]
        );
        assert!(ops.cas_called);
    }

    #[test]
    fn wine_xwc_unexpected_previous_protection_rolls_back_with_invalid_data() {
        let mut ops = FakeOps::new(true);
        ops.protect_results.push_back(Err(ERROR_INVALID_PARAMETER));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READWRITE));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_WRITECOPY));
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1000, [0; 8], [1; 8]);
        assert_eq!(outcome.status, PatchStatus::Rejected);
        assert_eq!(outcome.error, ERROR_INVALID_DATA);
        assert!(!ops.cas_called);
        assert_eq!(
            ops.protect_calls,
            vec![
                PAGE_EXECUTE_READWRITE,
                PAGE_EXECUTE_WRITECOPY,
                PAGE_EXECUTE_READWRITE
            ]
        );
    }

    #[test]
    fn cas_mismatch_restores_protection_and_returns_retry() {
        let mut ops = FakeOps::new(false);
        ops.cas_result = false;
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READ));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READWRITE));
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1000, [0; 8], [1; 8]);
        assert_eq!(outcome.status, PatchStatus::Rejected);
        assert_eq!(outcome.error, ERROR_RETRY);
        assert_eq!(
            ops.protect_calls,
            vec![PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_READ]
        );
    }

    #[test]
    fn flush_or_restore_failure_marks_indeterminate() {
        let mut ops = FakeOps::new(false);
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READ));
        ops.protect_results.push_back(Ok(PAGE_EXECUTE_READWRITE));
        ops.flush_result = Err(5);
        let outcome = patch_aligned8_with_ops(&mut ops, 0x1000, [0; 8], [1; 8]);
        assert!(outcome.indeterminate());
        assert!(outcome.flush_failed);
        assert!(!outcome.restore_failed);
        assert_eq!(outcome.error, 5);

        let mut ops2 = FakeOps::new(false);
        ops2.protect_results.push_back(Ok(PAGE_EXECUTE_READ));
        ops2.protect_results.push_back(Err(998));
        let outcome2 = patch_aligned8_with_ops(&mut ops2, 0x1000, [0; 8], [1; 8]);
        assert!(outcome2.indeterminate());
        assert!(!outcome2.flush_failed);
        assert!(outcome2.restore_failed);
        assert_eq!(outcome2.error, 998);
    }

    #[test]
    fn format_hex_prefix_caps_at_48_bytes_and_handles_unavailable() {
        assert_eq!(
            format_hex_prefix("SEND", 1, None),
            "  SEND#1 hex: <unavailable>"
        );
        assert_eq!(
            format_hex_prefix("RECV", 2, Some(&[0x0A, 0xFF, 0x00])),
            "  RECV#2 hex[3]: 0A FF 00"
        );
        let long = [0xABu8; 64];
        let formatted = format_hex_prefix("SEND", 3, Some(&long));
        assert!(formatted.starts_with("  SEND#3 hex[48]: AB AB"));
        assert_eq!(formatted.matches(" AB").count(), 48);
    }
}

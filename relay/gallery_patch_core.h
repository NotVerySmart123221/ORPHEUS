#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>

namespace gallery_patch {

constexpr uint32_t kMemCommit = 0x1000u;
constexpr uint32_t kMemMapped = 0x40000u;
constexpr uint32_t kPageExecuteRead = 0x20u;
constexpr uint32_t kPageExecuteReadWrite = 0x40u;
constexpr uint32_t kPageExecuteWriteCopy = 0x80u;

constexpr uint32_t kErrSuccess = 0u;
constexpr uint32_t kErrInvalidData = 13u;
constexpr uint32_t kErrInvalidParameter = 87u;
constexpr uint32_t kErrInvalidAddress = 487u;
constexpr uint32_t kErrRetry = 1237u;

struct MemoryRegionInfo {
    uint32_t state = 0;
    uint32_t type = 0;
    uint32_t allocation_protect = 0;
    uint32_t protect = 0;
};

struct PatchOutcome {
    bool rwx_ok = false;
    uint32_t rwx_err = kErrSuccess;
    bool xwc_attempted = false;
    bool xwc_ok = false;
    uint32_t xwc_err = kErrSuccess;
    bool unexpected_prev = false;
    uint32_t previous_prot = 0;
    bool applied = false;
    bool flush_ok = false;
    uint32_t flush_err = kErrSuccess;
    bool restore_ok = false;
    uint32_t restore_err = kErrSuccess;
    uint32_t error = kErrSuccess;

    bool used_xwc() const { return xwc_ok && !unexpected_prev; }
    bool succeeded() const { return applied && flush_ok && restore_ok; }
    bool indeterminate() const {
        return (applied && !flush_ok) || ((rwx_ok || xwc_ok) && !restore_ok);
    }
};

// Perform a guarded 8-byte atomic code entry patch with no I/O between
// protection change and restoration. Native path (allow_wine_xwc == false)
// never attempts PAGE_EXECUTE_WRITECOPY.
template <typename Ops>
inline PatchOutcome patch_aligned8_with_ops(uintptr_t address,
                                            const uint8_t (&expected_bytes)[8],
                                            const uint8_t (&replacement_bytes)[8],
                                            bool allow_wine_xwc,
                                            Ops& ops) {
    PatchOutcome out{};
    if (address % 8 != 0) {
        out.error = kErrInvalidAddress;
        return out;
    }

    uint32_t previous = 0;
    uint32_t protect_err = kErrSuccess;
    if (ops.protect(address, 8, kPageExecuteReadWrite, previous, protect_err)) {
        out.rwx_ok = true;
        out.previous_prot = previous;
    } else {
        out.rwx_err = protect_err;
        if (!allow_wine_xwc || protect_err != kErrInvalidParameter) {
            out.error = protect_err;
            return out;
        }
        MemoryRegionInfo region{};
        if (!ops.query(address, region) ||
            region.state != kMemCommit ||
            region.type != kMemMapped ||
            region.protect != kPageExecuteRead) {
            out.error = protect_err;
            return out;
        }
        out.xwc_attempted = true;
        uint32_t xwc_err = kErrSuccess;
        if (!ops.protect(address, 8, kPageExecuteWriteCopy, previous, xwc_err)) {
            out.xwc_err = xwc_err;
            out.error = xwc_err;
            return out;
        }
        out.xwc_ok = true;
        out.previous_prot = previous;
        if (previous != kPageExecuteRead) {
            out.unexpected_prev = true;
            uint32_t unused = 0;
            uint32_t restore_err = kErrSuccess;
            out.restore_ok = ops.protect(address, 8, previous, unused, restore_err);
            out.restore_err = out.restore_ok ? kErrSuccess : restore_err;
            out.error = kErrInvalidData;
            return out;
        }
    }

    int64_t expected = 0;
    int64_t replacement = 0;
    std::memcpy(&expected, expected_bytes, 8);
    std::memcpy(&replacement, replacement_bytes, 8);
    out.applied = ops.cas64(address, expected, replacement);

    uint32_t flush_err = kErrSuccess;
    out.flush_ok = ops.flush(address, 8, flush_err);
    out.flush_err = out.flush_ok ? kErrSuccess : flush_err;

    uint32_t unused = 0;
    uint32_t restore_err = kErrSuccess;
    out.restore_ok = ops.protect(address, 8, previous, unused, restore_err);
    out.restore_err = out.restore_ok ? kErrSuccess : restore_err;

    if (!out.applied) {
        out.error = !out.restore_ok ? out.restore_err : kErrRetry;
    } else if (!out.flush_ok) {
        out.error = out.flush_err;
    } else if (!out.restore_ok) {
        out.error = out.restore_err;
    }
    return out;
}

}  // namespace gallery_patch

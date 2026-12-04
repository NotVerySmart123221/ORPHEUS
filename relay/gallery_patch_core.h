#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>

namespace gallery_patch {

constexpr uint32_t kPageExecuteReadWrite = 0x40u;

constexpr uint32_t kErrSuccess = 0u;
constexpr uint32_t kErrInvalidAddress = 487u;
constexpr uint32_t kErrRetry = 1237u;

struct PatchOutcome {
    bool rwx_ok = false;
    uint32_t rwx_err = kErrSuccess;
    uint32_t previous_prot = 0;
    bool applied = false;
    bool flush_ok = false;
    uint32_t flush_err = kErrSuccess;
    bool restore_ok = false;
    uint32_t restore_err = kErrSuccess;
    uint32_t error = kErrSuccess;

    bool succeeded() const { return applied && flush_ok && restore_ok; }
    bool indeterminate() const {
        return (applied && !flush_ok) || (rwx_ok && !restore_ok);
    }
};

// Perform a guarded 8-byte atomic code entry patch with no I/O between
// protection change and restoration.
template <typename Ops>
inline PatchOutcome patch_aligned8_with_ops(uintptr_t address,
                                            const uint8_t (&expected_bytes)[8],
                                            const uint8_t (&replacement_bytes)[8],
                                            Ops& ops) {
    PatchOutcome out{};
    if (address % 8 != 0) {
        out.error = kErrInvalidAddress;
        return out;
    }

    uint32_t previous = 0;
    uint32_t protect_err = kErrSuccess;
    if (!ops.protect(address, 8, kPageExecuteReadWrite, previous, protect_err)) {
        out.rwx_err = protect_err;
        out.error = protect_err;
        return out;
    }
    out.rwx_ok = true;
    out.previous_prot = previous;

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

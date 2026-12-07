//! Windows DLL entrypoint and Win32/Winsock plaintext WFD transport relay
//! (`owwfd_relay.dll`), porting `relay/owwfd_relay.cpp`, `gallery_roster.h`,
//! and `gallery_preview.h` 1:1 in pure Rust.

use std::{
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU32, AtomicUsize, Ordering},
    },
};

use crate::{
    gallery_patch::{
        HEX_LOG_PREFIX_CAP, MemoryRegionInfo, PatchOps, PatchOutcome, format_hex_prefix,
        patch_aligned8_with_ops,
    },
    gallery_policy::{
        DisplayBuilder,
        gallery_roster::{BRANCH_RVA, CODE_SIZE, GRID_CALL_RVA, ROWS_CALL_RVA, rel32, write_code},
        needs_display_filter, retain_display_components, select_resource,
    },
    parse_ipv4_host_order,
};

const DLL_PROCESS_ATTACH: u32 = 1;
const BS_VT_RVA: usize = 0x298E2F8;
const SOCK_RECV_SLOT: usize = 2;
const SOCK_SEND_SLOT: usize = 3;
const VT_COPY: usize = 64;
const DEFAULT_SRV_IP: u32 = 0x7F00_0001; // 127.0.0.1
const DEFAULT_RELAY_PORT: u16 = 21119;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_FREE: u32 = 0x10000;
const MEM_PRIVATE: u32 = 0x20000;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_GUARD: u32 = 0x100;

const ERROR_SUCCESS: u32 = 0;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_BAD_EXE_FORMAT: u32 = 193;
const GET_MODULE_HANDLE_EX_FLAG_PIN: u32 = 0x1;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;

const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const IPPROTO_TCP: i32 = 6;
const WSAEWOULDBLOCK: i32 = 10035;
const INVALID_SOCKET: usize = !0usize;

#[repr(C)]
struct SystemInfo {
    dw_oem_id: u32,
    dw_page_size: u32,
    lp_minimum_application_address: *mut c_void,
    lp_maximum_application_address: *mut c_void,
    dw_active_processor_mask: usize,
    dw_number_of_processors: u32,
    dw_processor_type: u32,
    dw_allocation_granularity: u32,
    w_processor_level: u16,
    w_processor_revision: u16,
}

#[repr(C)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    _pad0: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    type_: u32,
    _pad1: u32,
}

#[repr(C)]
struct WsaData {
    w_version: u16,
    w_high_version: u16,
    i_max_sockets: u16,
    i_max_udp_dg: u16,
    lp_vendor_info: *mut u8,
    sz_description: [u8; 257],
    sz_system_status: [u8; 129],
}

#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: u32,
    sin_zero: [u8; 8],
}

#[repr(C)]
struct FdSet {
    fd_count: u32,
    fd_array: [usize; 64],
}

#[repr(C)]
struct TimeVal {
    tv_sec: i32,
    tv_usec: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DisableThreadLibraryCalls(module: *mut c_void) -> i32;
    fn CreateThread(
        attrs: *mut c_void,
        stack_size: usize,
        start: unsafe extern "system" fn(*mut c_void) -> u32,
        param: *mut c_void,
        flags: u32,
        thread_id: *mut u32,
    ) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(err: u32);
    fn CreateMutexW(attrs: *mut c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, size: u32) -> u32;
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32;
    fn GetSystemInfo(info: *mut SystemInfo);
    fn VirtualQuery(addr: *const c_void, info: *mut MemoryBasicInformation, len: usize) -> usize;
    fn VirtualAlloc(addr: *mut c_void, size: usize, alloc_type: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(addr: *mut c_void, size: usize, free_type: u32) -> i32;
    fn VirtualProtect(
        addr: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
    fn FlushInstructionCache(process: *mut c_void, base: *const c_void, size: usize) -> i32;
    fn ReadProcessMemory(
        process: *mut c_void,
        base: *const c_void,
        buf: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn WriteProcessMemory(
        process: *mut c_void,
        base: *mut c_void,
        buf: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn OutputDebugStringA(text: *const u8);
    fn Sleep(ms: u32);
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut WsaData) -> i32;
    fn WSAGetLastError() -> i32;
    fn socket(af: i32, kind: i32, protocol: i32) -> usize;
    fn connect(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
    fn send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;
    fn recv(s: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
    fn select(
        nfds: i32,
        readfds: *mut FdSet,
        writefds: *mut FdSet,
        exceptfds: *mut FdSet,
        timeout: *const TimeVal,
    ) -> i32;
    fn closesocket(s: usize) -> i32;
}

#[derive(Clone, Copy)]
struct RelayEntry {
    client_sock: usize,
    port: u16,
    sock: usize,
}

struct RelayTable {
    entries: [RelayEntry; 64],
    count: usize,
}

impl RelayTable {
    const fn new() -> Self {
        Self {
            entries: [RelayEntry {
                client_sock: 0,
                port: 0,
                sock: INVALID_SOCKET,
            }; 64],
            count: 0,
        }
    }
}

static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);
static RELAY_HOST: AtomicU32 = AtomicU32::new(DEFAULT_SRV_IP);
static RELAY_PORT: AtomicU16 = AtomicU16::new(DEFAULT_RELAY_PORT);
static IMG_BASE: AtomicUsize = AtomicUsize::new(0);
static IMG_HI: AtomicUsize = AtomicUsize::new(0);
static BS_VA: AtomicUsize = AtomicUsize::new(0);
static SOCK_VT_ORIG: AtomicUsize = AtomicUsize::new(0);
static SOCK_VT_HEAP: AtomicUsize = AtomicUsize::new(0);
static BS_VT_HEAP: AtomicUsize = AtomicUsize::new(0);
static IS_WINE: AtomicBool = AtomicBool::new(false);
static WSA_INIT: AtomicBool = AtomicBool::new(false);
static SCAN_STOPPED: AtomicBool = AtomicBool::new(false);
static SWAPS: AtomicI32 = AtomicI32::new(0);
static SENDS: AtomicI32 = AtomicI32::new(0);
static RECVS: AtomicI32 = AtomicI32::new(0);
static STATE_CALLS: AtomicI32 = AtomicI32::new(0);
static RELAY_ERRS: AtomicI32 = AtomicI32::new(0);

static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);
static RELAYS: Mutex<RelayTable> = Mutex::new(RelayTable::new());

fn log_line(msg: &str) {
    if let Ok(mut guard) = LOG_FILE.lock() {
        if let Some(file) = guard.as_mut() {
            let _ = writeln!(file, "[wfd] {msg}");
            let _ = file.flush();
        }
    }
    let mut debug = String::with_capacity(msg.len() + 8);
    debug.push_str("[wfd] ");
    debug.push_str(msg);
    debug.push('\n');
    debug.push('\0');
    unsafe {
        OutputDebugStringA(debug.as_ptr());
    }
}

fn in_image(p: usize) -> bool {
    let base = IMG_BASE.load(Ordering::Relaxed);
    let hi = IMG_HI.load(Ordering::Relaxed);
    base <= p && p < hi
}

fn in_heap(p: usize) -> bool {
    if (p & 7) != 0 {
        return false;
    }
    if (0x0000_0100_0000_0000..0x0000_7FF0_0000_0000).contains(&p) {
        return true;
    }
    IS_WINE.load(Ordering::Relaxed) && (0x0001_0000..0x8000_0000).contains(&p)
}

unsafe fn read_local(addr: usize, dst: *mut u8, size: usize) -> bool {
    let mut n = 0usize;
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const c_void,
            dst.cast(),
            size,
            &mut n,
        ) != 0
            && n == size
    }
}

unsafe fn rd64(addr: usize, default: u64) -> u64 {
    let mut value = 0u64;
    if unsafe { read_local(addr, (&raw mut value).cast(), 8) } {
        value
    } else {
        default
    }
}

unsafe fn rd32(addr: usize, default: u32) -> u32 {
    let mut value = 0u32;
    if unsafe { read_local(addr, (&raw mut value).cast(), 4) } {
        value
    } else {
        default
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum WriteResult {
    Ok,
    None,
    Partial,
}

unsafe fn scan_write64(addr: usize, value: u64) -> WriteResult {
    let mut written = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            addr as *mut c_void,
            (&raw const value).cast(),
            8,
            &mut written,
        ) != 0
    };
    if ok && written == 8 {
        WriteResult::Ok
    } else if written == 0 {
        WriteResult::None
    } else {
        WriteResult::Partial
    }
}

unsafe extern "C" fn state_thunk(_bs: *mut c_void) -> i32 {
    STATE_CALLS.fetch_add(1, Ordering::Relaxed);
    1
}

fn get_relay(client_sock: usize) -> usize {
    let Ok(mut table) = RELAYS.lock() else {
        return INVALID_SOCKET;
    };
    for i in 0..table.count {
        if table.entries[i].client_sock == client_sock {
            if table.entries[i].sock == INVALID_SOCKET {
                if !WSA_INIT.swap(true, Ordering::AcqRel) {
                    let mut wsa: WsaData = unsafe { std::mem::zeroed() };
                    unsafe {
                        let _ = WSAStartup(0x0202, &mut wsa);
                    }
                }
                let s = unsafe { socket(AF_INET, SOCK_STREAM, IPPROTO_TCP) };
                if s != INVALID_SOCKET {
                    let host_be = RELAY_HOST.load(Ordering::Relaxed).to_be();
                    let addr = SockAddrIn {
                        sin_family: AF_INET as u16,
                        sin_port: table.entries[i].port.to_be(),
                        sin_addr: host_be,
                        sin_zero: [0; 8],
                    };
                    if unsafe { connect(s, &addr, std::mem::size_of::<SockAddrIn>() as i32) } == 0 {
                        table.entries[i].sock = s;
                        log_line(&format!(
                            "*** relay CONNECTED to port {} for clientSock={:016X} ***",
                            table.entries[i].port, client_sock
                        ));
                    } else {
                        let err = unsafe { WSAGetLastError() };
                        log_line(&format!(
                            "relay connect() port {} failed {err}",
                            table.entries[i].port
                        ));
                        unsafe {
                            let _ = closesocket(s);
                        }
                    }
                }
            }
            return table.entries[i].sock;
        }
    }
    INVALID_SOCKET
}

unsafe fn hexlog(label: &str, seq: i32, ptr: *const c_void, total_len: usize) {
    let saved_err = unsafe { GetLastError() };
    let take = total_len.min(HEX_LOG_PREFIX_CAP);
    let mut buf = [0u8; HEX_LOG_PREFIX_CAP];
    let slice = if take == 0 {
        Some(&buf[..0])
    } else if !ptr.is_null() && unsafe { read_local(ptr as usize, buf.as_mut_ptr(), take) } {
        Some(&buf[..take])
    } else {
        None
    };
    log_line(&format_hex_prefix(label, seq, slice));
    unsafe { SetLastError(saved_err) };
}

unsafe extern "C" fn send_thunk(
    self_ptr: *mut c_void,
    buf: *mut c_void,
    len: u64,
    out: *mut u64,
) -> i32 {
    let n = SENDS.fetch_add(1, Ordering::Relaxed) + 1;
    let r = get_relay(self_ptr as usize);
    let buf_addr = buf as usize;
    if n <= 8 || (n % 500) == 0 {
        log_line(&format!(
            "SEND #{n} self={:016X} len={len} relay={r}",
            self_ptr as usize
        ));
        if n <= 8 {
            unsafe { hexlog("SEND", n, buf, len as usize) };
        }
    }
    if r != INVALID_SOCKET && (in_heap(buf_addr) || in_image(buf_addr)) {
        let mut off = 0u64;
        let mut guard = 0u32;
        while off < len && guard < 10_000 {
            guard += 1;
            let chunk = (len - off).min(i32::MAX as u64) as i32;
            let sent = unsafe { send(r, buf.cast::<u8>().add(off as usize), chunk, 0) };
            if sent > 0 {
                off += sent as u64;
            } else {
                let e = unsafe { WSAGetLastError() };
                if e == WSAEWOULDBLOCK {
                    unsafe { Sleep(0) };
                    continue;
                }
                log_line(&format!("  send() err {e}"));
                RELAY_ERRS.fetch_add(1, Ordering::Relaxed);
                break;
            }
        }
    }
    if !out.is_null() {
        unsafe { *out = len };
    }
    0
}

unsafe extern "C" fn recv_thunk(
    self_ptr: *mut c_void,
    dst: *mut c_void,
    maxlen: u64,
    out: *mut u64,
) -> i32 {
    let n = RECVS.fetch_add(1, Ordering::Relaxed) + 1;
    let r = get_relay(self_ptr as usize);
    if r == INVALID_SOCKET {
        if !out.is_null() {
            unsafe { *out = 0 };
        }
        return 0;
    }
    let mut rd = FdSet {
        fd_count: 1,
        fd_array: [0; 64],
    };
    rd.fd_array[0] = r;
    let tv = TimeVal {
        tv_sec: 0,
        tv_usec: 0,
    };
    let sel = unsafe { select(0, &mut rd, ptr::null_mut(), ptr::null_mut(), &tv) };
    if sel > 0 && rd.fd_count > 0 && rd.fd_array[0] == r {
        let cap = maxlen.min(i32::MAX as u64) as i32;
        let got = unsafe { recv(r, dst.cast::<u8>(), cap, 0) };
        if got > 0 {
            if !out.is_null() {
                unsafe { *out = got as u64 };
            }
            if n <= 8 || (n % 500) == 0 {
                log_line(&format!(
                    "RECV #{n} self={:016X} got={got}",
                    self_ptr as usize
                ));
                if n <= 8 {
                    unsafe { hexlog("RECV", n, dst, got as usize) };
                }
            }
            return 0;
        }
        if got == 0 {
            if !out.is_null() {
                unsafe { *out = 0 };
            }
            if n <= 8 {
                log_line(&format!("RECV #{n} server closed"));
            }
            return 0;
        }
        let e = unsafe { WSAGetLastError() };
        if e != WSAEWOULDBLOCK && n <= 8 {
            log_line(&format!("RECV #{n} recv err {e}"));
        }
    }
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    0
}

unsafe fn stage_vts(svt: usize) -> Option<(*mut u64, *mut u64)> {
    let bs_va = BS_VA.load(Ordering::Relaxed);
    let sock_vt = unsafe {
        VirtualAlloc(
            ptr::null_mut(),
            VT_COPY * 8,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    }
    .cast::<u64>();
    if sock_vt.is_null() {
        return None;
    }
    let bs_vt = unsafe {
        VirtualAlloc(
            ptr::null_mut(),
            VT_COPY * 8,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    }
    .cast::<u64>();
    if bs_vt.is_null() {
        unsafe {
            let _ = VirtualFree(sock_vt.cast(), 0, MEM_RELEASE);
        }
        return None;
    }
    if !unsafe { read_local(svt, sock_vt.cast(), VT_COPY * 8) }
        || !unsafe { read_local(bs_va, bs_vt.cast(), VT_COPY * 8) }
    {
        unsafe {
            let _ = VirtualFree(sock_vt.cast(), 0, MEM_RELEASE);
            let _ = VirtualFree(bs_vt.cast(), 0, MEM_RELEASE);
        }
        return None;
    }
    unsafe {
        *sock_vt.add(SOCK_RECV_SLOT) = recv_thunk as *const () as usize as u64;
        *sock_vt.add(SOCK_SEND_SLOT) = send_thunk as *const () as usize as u64;
        *bs_vt.add(1) = state_thunk as *const () as usize as u64;
    }
    std::sync::atomic::fence(Ordering::SeqCst);
    Some((sock_vt, bs_vt))
}

unsafe fn scan() {
    if SCAN_STOPPED.load(Ordering::Relaxed) {
        return;
    }
    let bs_va = BS_VA.load(Ordering::Relaxed) as u64;
    let base = IMG_BASE.load(Ordering::Relaxed);
    let mut si: SystemInfo = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    let mut addr = si.lp_minimum_application_address as usize;
    let max_addr = si.lp_maximum_application_address as usize;
    let mut mbi: MemoryBasicInformation = unsafe { std::mem::zeroed() };
    let mut values = vec![0u64; 8192];

    while addr < max_addr
        && unsafe {
            VirtualQuery(
                addr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        } != 0
    {
        let rb = mbi.base_address as usize;
        let rs = mbi.region_size;
        let readable_rw = mbi.state == MEM_COMMIT
            && mbi.type_ == MEM_PRIVATE
            && in_heap(rb)
            && (mbi.protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE)) != 0
            && (mbi.protect & PAGE_GUARD) == 0
            && rs <= 0x800_0000;
        if readable_rw {
            let mut p = rb;
            while p + 0xC0 <= rb + rs {
                let count = ((rb + rs - 0xC0 - p) / 8 + 1).min(values.len());
                let chunk_ok = unsafe { read_local(p, values.as_mut_ptr().cast(), count * 8) };
                let mut page_off = 0usize;
                while page_off < count {
                    let page_count = (count - page_off).min(512);
                    if !chunk_ok
                        && !unsafe {
                            read_local(
                                p + page_off * 8,
                                values[page_off..].as_mut_ptr().cast(),
                                page_count * 8,
                            )
                        }
                    {
                        page_off += 512;
                        continue;
                    }
                    for (rel_idx, &vt) in values[page_off..page_off + page_count].iter().enumerate()
                    {
                        if vt != bs_va {
                            continue;
                        }
                        let bs = p + (page_off + rel_idx) * 8;
                        let sock = unsafe { rd64(bs + 0x48, 0) } as usize;
                        if !in_heap(sock) {
                            continue;
                        }
                        let svt = unsafe { rd64(sock, 0) } as usize;
                        if !in_image(svt) {
                            continue;
                        }
                        let sock_vt_heap = SOCK_VT_HEAP.load(Ordering::Acquire);
                        if sock_vt_heap != 0 && svt == sock_vt_heap {
                            continue;
                        }
                        let sock_vt_orig = SOCK_VT_ORIG.load(Ordering::Acquire);
                        if sock_vt_orig != 0 && svt != sock_vt_orig {
                            continue;
                        }
                        let port = (unsafe { rd32(bs + 0xA8, 0) } & 0xFFFF) as u16;
                        let st = unsafe { rd32(bs + 0x20, 0) };

                        let has_room = RELAYS.lock().ok().is_some_and(|t| {
                            t.entries[..t.count].iter().any(|e| e.client_sock == sock)
                                || t.count < t.entries.len()
                        });
                        if !has_room {
                            continue;
                        }
                        let staged = if sock_vt_heap == 0 {
                            match unsafe { stage_vts(svt) } {
                                Some(pair) => Some(pair),
                                None => continue,
                            }
                        } else {
                            None
                        };

                        let (added_idx, target_sock_vt, target_bs_vt) = {
                            let Ok(mut table) = RELAYS.lock() else {
                                if let Some((s, b)) = staged {
                                    unsafe {
                                        let _ = VirtualFree(s.cast(), 0, MEM_RELEASE);
                                        let _ = VirtualFree(b.cast(), 0, MEM_RELEASE);
                                    }
                                }
                                continue;
                            };
                            let found = table.entries[..table.count]
                                .iter()
                                .any(|e| e.client_sock == sock);
                            let room = found || table.count < table.entries.len();
                            let valid = room
                                && unsafe { rd64(bs, 0) } == bs_va
                                && unsafe { rd64(bs + 0x48, 0) } as usize == sock
                                && unsafe { rd64(sock, 0) } as usize == svt;
                            if !valid {
                                if let Some((s, b)) = staged {
                                    unsafe {
                                        let _ = VirtualFree(s.cast(), 0, MEM_RELEASE);
                                        let _ = VirtualFree(b.cast(), 0, MEM_RELEASE);
                                    }
                                }
                                continue;
                            }
                            let added_idx = if !found {
                                let idx = table.count;
                                table.entries[idx] = RelayEntry {
                                    client_sock: sock,
                                    port: RELAY_PORT.load(Ordering::Relaxed),
                                    sock: INVALID_SOCKET,
                                };
                                table.count += 1;
                                Some(idx)
                            } else {
                                None
                            };
                            let ts = staged
                                .map(|(s, _)| s as usize)
                                .unwrap_or_else(|| SOCK_VT_HEAP.load(Ordering::Acquire));
                            let tb = staged
                                .map(|(_, b)| b as usize)
                                .unwrap_or_else(|| BS_VT_HEAP.load(Ordering::Acquire));
                            (added_idx, ts, tb)
                        };

                        let sock_write = unsafe { scan_write64(sock, target_sock_vt as u64) };
                        if sock_write == WriteResult::None {
                            if let Some(idx) = added_idx {
                                if let Ok(mut table) = RELAYS.lock() {
                                    if idx + 1 == table.count
                                        && table.entries[idx].client_sock == sock
                                        && table.entries[idx].sock == INVALID_SOCKET
                                    {
                                        table.count -= 1;
                                    }
                                }
                            }
                            if let Some((s, b)) = staged {
                                unsafe {
                                    let _ = VirtualFree(s.cast(), 0, MEM_RELEASE);
                                    let _ = VirtualFree(b.cast(), 0, MEM_RELEASE);
                                }
                            }
                            continue;
                        }
                        if let Some((s, b)) = staged {
                            SOCK_VT_ORIG.store(svt, Ordering::Release);
                            SOCK_VT_HEAP.store(s as usize, Ordering::Release);
                            BS_VT_HEAP.store(b as usize, Ordering::Release);
                        }
                        if sock_write != WriteResult::Ok {
                            log_line("socket vptr write partially succeeded; stopping scanner");
                            SCAN_STOPPED.store(true, Ordering::Release);
                            return;
                        }
                        let bs_write = unsafe { scan_write64(bs, target_bs_vt as u64) };
                        if bs_write != WriteResult::Ok {
                            if bs_write == WriteResult::Partial {
                                log_line(
                                    "byte-stream vptr write partially succeeded; stopping scanner",
                                );
                                SCAN_STOPPED.store(true, Ordering::Release);
                                return;
                            }
                            continue;
                        }
                        let sn = SWAPS.fetch_add(1, Ordering::Relaxed) + 1;
                        if sn <= 20 || port != 1119 {
                            log_line(&format!(
                                "BYTE-STREAM bs={bs:016X} sock={sock:016X} sockVt(rva {:X}) state={st} port={port} swaps={sn}",
                                svt.saturating_sub(base)
                            ));
                        }
                    }
                    page_off += 512;
                }
                p += count * 8;
            }
        }
        addr = rb.saturating_add(rs);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InstallState {
    Waiting,
    Installed,
    Failed,
    Indeterminate,
}

impl InstallState {
    const fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Installed => "installed",
            Self::Failed => "failed",
            Self::Indeterminate => "indeterminate",
        }
    }
}

struct InstallResult {
    state: InstallState,
    stage: &'static str,
    error: u32,
}

unsafe fn matches_bytes(addr: usize, expected: &[u8]) -> bool {
    let mut actual = [0u8; 32];
    if expected.len() > actual.len() {
        return false;
    }
    let ok = unsafe { read_local(addr, actual.as_mut_ptr(), expected.len()) };
    ok && &actual[..expected.len()] == expected
}

unsafe fn allocate_near_code(base: usize, end: usize, size: usize) -> Result<*mut u8, u32> {
    let mut si: SystemInfo = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    let mask = si.dw_allocation_granularity as usize - 1;
    let mut address = (end + mask) & !mask;
    let mut last_err = ERROR_NOT_ENOUGH_MEMORY;
    while address < base + 0x7000_0000 {
        let mut region: MemoryBasicInformation = unsafe { std::mem::zeroed() };
        if unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut region,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        } == 0
        {
            last_err = unsafe { GetLastError() };
            break;
        }
        let next = (region.base_address as usize).saturating_add(region.region_size);
        if region.state == MEM_FREE && next >= address + size {
            let code = unsafe {
                VirtualAlloc(
                    address as *mut c_void,
                    size,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            if !code.is_null() {
                return Ok(code.cast());
            }
            last_err = unsafe { GetLastError() };
        }
        address = (next + mask) & !mask;
    }
    Err(last_err)
}

struct Win32PatchOps;

impl PatchOps for Win32PatchOps {
    fn is_wine(&self) -> bool {
        IS_WINE.load(Ordering::Relaxed)
    }

    fn query_region(&mut self, address: usize) -> Option<MemoryRegionInfo> {
        let mut mbi: MemoryBasicInformation = unsafe { std::mem::zeroed() };
        let got = unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut mbi,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if got == 0 {
            return None;
        }
        Some(MemoryRegionInfo {
            state: mbi.state,
            protect: mbi.protect,
            type_: mbi.type_,
        })
    }

    fn protect8(&mut self, address: usize, new_protect: u32) -> Result<u32, u32> {
        let mut prev = 0u32;
        if unsafe { VirtualProtect(address as *mut c_void, 8, new_protect, &mut prev) } == 0 {
            Err(unsafe { GetLastError() })
        } else {
            Ok(prev)
        }
    }

    fn compare_exchange8(
        &mut self,
        address: usize,
        expected: [u8; 8],
        replacement: [u8; 8],
    ) -> bool {
        let expected_u64 = u64::from_ne_bytes(expected);
        let replacement_u64 = u64::from_ne_bytes(replacement);
        let slot = unsafe { &*(address as *const std::sync::atomic::AtomicU64) };
        slot.compare_exchange(
            expected_u64,
            replacement_u64,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok()
    }

    fn flush8(&mut self, address: usize) -> Result<(), u32> {
        if unsafe { FlushInstructionCache(GetCurrentProcess(), address as *const c_void, 8) } == 0 {
            Err(unsafe { GetLastError() })
        } else {
            Ok(())
        }
    }
}

fn log_patch_outcome(stage: &str, address: usize, outcome: PatchOutcome) {
    if outcome.used_execute_writecopy || outcome.flush_failed || outcome.restore_failed {
        log_line(&format!(
            "[gallery] patch {stage} addr={address:016X} status={:?} err={} prev=0x{:X} xwc={} flush_fail={} restore_fail={}",
            outcome.status,
            outcome.error,
            outcome.previous_protect,
            if outcome.used_execute_writecopy { 1 } else { 0 },
            if outcome.flush_failed { 1 } else { 0 },
            if outcome.restore_failed { 1 } else { 0 },
        ));
    }
}

unsafe fn atomic_patch8(
    stage: &str,
    address: usize,
    expected: [u8; 8],
    replacement: [u8; 8],
) -> PatchOutcome {
    let mut ops = Win32PatchOps;
    let outcome = patch_aligned8_with_ops(&mut ops, address, expected, replacement);
    log_patch_outcome(stage, address, outcome);
    outcome
}

unsafe fn install_gallery_roster(base: usize, end: usize) -> InstallResult {
    if end < base || end - base < 0x2F5_E4B4 {
        return InstallResult {
            state: InstallState::Failed,
            stage: "image bounds",
            error: ERROR_BAD_EXE_FORMAT,
        };
    }
    const ORIGINAL: [u8; 8] = [0x0F, 0x84, 0x7C, 0, 0, 0, 0x48, 0x8B];
    const COMPARE: [u8; 7] = [0x80, 0xB8, 0xBC, 0x01, 0, 0, 0];
    const GRID_CALL: [u8; 5] = [0xE8, 0xCB, 0x2F, 0xD7, 0xFF];
    const ROWS_CALL: [u8; 5] = [0xE8, 0xE9, 0x23, 0xD7, 0xFF];
    let address = base + BRANCH_RVA;
    if !unsafe { matches_bytes(address - COMPARE.len(), &COMPARE) }
        || !unsafe { matches_bytes(address, &ORIGINAL) }
        || !unsafe { matches_bytes(base + GRID_CALL_RVA, &GRID_CALL) }
        || !unsafe { matches_bytes(base + ROWS_CALL_RVA, &ROWS_CALL) }
    {
        return InstallResult {
            state: InstallState::Waiting,
            stage: "decrypted signatures",
            error: ERROR_SUCCESS,
        };
    }
    let code = match unsafe { allocate_near_code(base, end, CODE_SIZE) } {
        Ok(ptr) => ptr,
        Err(error) => {
            return InstallResult {
                state: InstallState::Failed,
                stage: "near allocation",
                error,
            };
        }
    };
    let mut buf = [0u8; CODE_SIZE];
    write_code(&mut buf, base, code as usize);
    unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), code, CODE_SIZE) };
    let mut prev = 0u32;
    if unsafe { VirtualProtect(code.cast(), CODE_SIZE, PAGE_EXECUTE_READ, &mut prev) } == 0
        || unsafe { FlushInstructionCache(GetCurrentProcess(), code.cast(), CODE_SIZE) } == 0
    {
        let error = unsafe { GetLastError() };
        unsafe {
            let _ = VirtualFree(code.cast(), 0, MEM_RELEASE);
        }
        return InstallResult {
            state: InstallState::Failed,
            stage: "code protection",
            error,
        };
    }
    let mut patch = [0xE9, 0, 0, 0, 0, 0x90, ORIGINAL[6], ORIGINAL[7]];
    rel32(&mut patch[1..], address + 1, code as usize);
    let outcome = unsafe { atomic_patch8("roster branch", address, ORIGINAL, patch) };
    if !outcome.applied() {
        if !outcome.indeterminate() {
            unsafe {
                let _ = VirtualFree(code.cast(), 0, MEM_RELEASE);
            }
        }
        return InstallResult {
            state: if outcome.indeterminate() {
                InstallState::Indeterminate
            } else {
                InstallState::Failed
            },
            stage: "branch exchange",
            error: outcome.error,
        };
    }
    InstallResult {
        state: InstallState::Installed,
        stage: "complete",
        error: ERROR_SUCCESS,
    }
}

#[repr(C)]
struct NativeValue {
    payload: u64,
    auxiliary: u32,
    type_: u32,
}

static PREVIEW_BASE: AtomicUsize = AtomicUsize::new(0);
static PREVIEW_ORIG_CTOR: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn preview_evaluate(
    _self: *mut c_void,
    scope: *mut c_void,
    state: *mut c_void,
    config: *mut c_void,
    output: *mut NativeValue,
) -> bool {
    let base = PREVIEW_BASE.load(Ordering::Acquire);
    let mut hero = 0u64;
    let mut resource = 0u64;
    let expression = unsafe { *(config.cast::<u8>().add(0x20).cast::<usize>()) };
    if expression != 0 {
        let mut value = NativeValue {
            payload: 0,
            auxiliary: 0,
            type_: 2,
        };
        let evaluator = unsafe { *((expression + 8) as *const *mut c_void) };
        let table = unsafe { *(evaluator as *const *const usize) };
        let eval_fn: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut NativeValue,
        ) -> bool = unsafe { std::mem::transmute(*table.add(4)) };
        if unsafe {
            eval_fn(
                evaluator,
                scope,
                state,
                expression as *mut c_void,
                &mut value,
            )
        } {
            let read_guid: unsafe extern "C" fn(*mut NativeValue, u32) -> u64 =
                unsafe { std::mem::transmute(base + 0xF6_5540) };
            hero = unsafe { read_guid(&mut value, 0) };
        }
        let destroy: unsafe extern "C" fn(*mut NativeValue) =
            unsafe { std::mem::transmute(base + 0xF6_3740) };
        unsafe { destroy(&mut value) };
    }
    let mut valid = false;
    if hero != 0 {
        let load: unsafe extern "C" fn(u64) -> *mut u8 =
            unsafe { std::mem::transmute(base + 0x173_BA30) };
        let def = unsafe { load(hero) };
        if !def.is_null() {
            let table = unsafe { *(def.cast::<*const usize>()) };
            let is_type: unsafe extern "C" fn(*mut c_void, *const c_void) -> bool =
                unsafe { std::mem::transmute(*table.add(2)) };
            valid = unsafe { is_type(def.cast(), (base + 0x2DA_3470) as *const c_void) };
            if valid {
                let playable = unsafe { *def.add(0x1BC) != 0 };
                let preview = unsafe { *(def.add(0x88).cast::<u64>()) };
                let gameplay = unsafe { *(def.add(0x28).cast::<u64>()) };
                resource = select_resource(hero, playable, preview, gameplay);
            }
        }
    }
    if !valid {
        let err_fn: unsafe extern "C" fn(*mut c_void) =
            unsafe { std::mem::transmute(base + 0x1B7_FD20) };
        unsafe { err_fn(state) };
    }
    let write_guid: unsafe extern "C" fn(*mut NativeValue, u64) =
        unsafe { std::mem::transmute(base + 0xF6_7090) };
    unsafe { write_guid(output, resource) };
    true
}

unsafe extern "C" fn preview_construct(builder: *mut c_void, definition: *mut c_void) -> bool {
    let orig = PREVIEW_ORIG_CTOR.load(Ordering::Acquire);
    let ctor: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(orig) };
    if !unsafe { ctor(builder, definition) } {
        return false;
    }
    let resource = unsafe { *(builder.cast::<u8>().add(0x2080).cast::<u64>()) };
    if !needs_display_filter(resource) {
        return true;
    }
    let base = PREVIEW_BASE.load(Ordering::Acquire);
    let absent = unsafe { *((base + 0x323_FFB0) as *const u8) };
    unsafe { retain_display_components(builder.cast::<DisplayBuilder>(), absent) }
}

fn write_abs_jmp(dst: &mut [u8], target: usize) {
    dst[0] = 0x48;
    dst[1] = 0xB8;
    dst[2..10].copy_from_slice(&(target as u64).to_le_bytes());
    dst[10] = 0xFF;
    dst[11] = 0xE0;
}

unsafe fn replace_entry(
    stage: &str,
    address: usize,
    destination: usize,
    original: &[u8],
) -> PatchOutcome {
    let mut expected = [0u8; 8];
    expected.copy_from_slice(&original[..8]);
    let mut bytes = [0xE9, 0, 0, 0, 0, 0x90, 0x90, 0x90];
    rel32(&mut bytes[1..], address + 1, destination);
    unsafe { atomic_patch8(stage, address, expected, bytes) }
}

unsafe fn install_gallery_preview(base: usize, end: usize) -> InstallResult {
    const EXPRESSION_RVA: usize = 0x94_91A0;
    const CONSTRUCTOR_RVA: usize = 0x64_EC30;
    const HOOK_CODE_SIZE: usize = 64;
    if end < base || end - base < 0x323_FFB1 {
        return InstallResult {
            state: InstallState::Failed,
            stage: "preview image bounds",
            error: ERROR_BAD_EXE_FORMAT,
        };
    }
    const EXPRESSION: [u8; 10] = [0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x40];
    const CONSTRUCTOR: [u8; 14] = [
        0x40, 0x53, 0x48, 0x83, 0xEC, 0x60, 0x48, 0x8B, 0xDA, 0xE8, 0x12, 0x4B, 0x18, 0x01,
    ];
    const READ_GUID: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x44, 0x8B, 0x41, 0x0C];
    const DESTROY: [u8; 8] = [0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x41];
    const WRITE_GUID: [u8; 8] = [0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83];
    const LOAD: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x4C, 0x8B, 0xC1, 0x48];
    const ERROR_CODE: [u8; 8] = [0x48, 0x85, 0xC9, 0x0F, 0x85, 0xA7, 0x2D, 0xFF];
    if !unsafe { matches_bytes(base + EXPRESSION_RVA, &EXPRESSION) }
        || !unsafe { matches_bytes(base + CONSTRUCTOR_RVA, &CONSTRUCTOR) }
        || !unsafe { matches_bytes(base + 0xF6_5540, &READ_GUID) }
        || !unsafe { matches_bytes(base + 0xF6_3740, &DESTROY) }
        || !unsafe { matches_bytes(base + 0xF6_7090, &WRITE_GUID) }
        || !unsafe { matches_bytes(base + 0x173_BA30, &LOAD) }
        || !unsafe { matches_bytes(base + 0x1B7_FD20, &ERROR_CODE) }
    {
        return InstallResult {
            state: InstallState::Waiting,
            stage: "preview decrypted signatures",
            error: ERROR_SUCCESS,
        };
    }
    let code = match unsafe { allocate_near_code(base, end, HOOK_CODE_SIZE) } {
        Ok(ptr) => ptr,
        Err(error) => {
            return InstallResult {
                state: InstallState::Failed,
                stage: "preview allocation",
                error,
            };
        }
    };
    let mut buf = [0u8; HOOK_CODE_SIZE];
    write_abs_jmp(&mut buf[0..12], preview_evaluate as *const () as usize);
    write_abs_jmp(&mut buf[16..28], preview_construct as *const () as usize);
    buf[32..32 + CONSTRUCTOR.len()].copy_from_slice(&CONSTRUCTOR);
    rel32(&mut buf[42..], code as usize + 42, base + 0x17D_3750);
    buf[46] = 0xE9;
    rel32(&mut buf[47..], code as usize + 47, base + 0x64_EC3E);
    unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), code, HOOK_CODE_SIZE) };
    let mut prev = 0u32;
    if unsafe { VirtualProtect(code.cast(), HOOK_CODE_SIZE, PAGE_EXECUTE_READ, &mut prev) } == 0
        || unsafe { FlushInstructionCache(GetCurrentProcess(), code.cast(), HOOK_CODE_SIZE) } == 0
    {
        let error = unsafe { GetLastError() };
        unsafe {
            let _ = VirtualFree(code.cast(), 0, MEM_RELEASE);
        }
        return InstallResult {
            state: InstallState::Failed,
            stage: "preview code protection",
            error,
        };
    }
    PREVIEW_BASE.store(base, Ordering::Release);
    PREVIEW_ORIG_CTOR.store(code as usize + 32, Ordering::Release);
    let ctor_outcome = unsafe {
        replace_entry(
            "preview constructor",
            base + CONSTRUCTOR_RVA,
            code as usize + 16,
            &CONSTRUCTOR,
        )
    };
    if !ctor_outcome.applied() {
        if !ctor_outcome.indeterminate() {
            unsafe {
                let _ = VirtualFree(code.cast(), 0, MEM_RELEASE);
            }
        }
        return InstallResult {
            state: if ctor_outcome.indeterminate() {
                InstallState::Indeterminate
            } else {
                InstallState::Failed
            },
            stage: "preview constructor exchange",
            error: ctor_outcome.error,
        };
    }
    let expr_outcome = unsafe {
        replace_entry(
            "preview expression",
            base + EXPRESSION_RVA,
            code as usize,
            &EXPRESSION,
        )
    };
    if !expr_outcome.applied() {
        // Constructor already points into `code`; never VirtualFree it.
        return InstallResult {
            state: InstallState::Indeterminate,
            stage: "preview expression exchange",
            error: expr_outcome.error,
        };
    }
    InstallResult {
        state: InstallState::Installed,
        stage: "preview complete",
        error: ERROR_SUCCESS,
    }
}

fn read_env_ascii(name: &[u8]) -> Option<String> {
    let mut buf = [0u8; 64];
    let len = unsafe { GetEnvironmentVariableA(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || (len as usize) >= buf.len() {
        return None;
    }
    std::str::from_utf8(&buf[..len as usize])
        .ok()
        .map(str::to_owned)
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn worker(_param: *mut c_void) -> u32 {
    if let Some(port_text) = read_env_ascii(b"ORPHEUS_RELAY_RPC_PORT\0") {
        if let Ok(port) = port_text.trim().parse::<u16>() {
            if port > 0 {
                RELAY_PORT.store(port, Ordering::Relaxed);
            }
        }
    }
    if let Some(host_text) = read_env_ascii(b"ORPHEUS_RELAY_HOST\0") {
        if let Some(ip) = parse_ipv4_host_order(&host_text) {
            RELAY_HOST.store(ip, Ordering::Relaxed);
        }
    }
    let port = RELAY_PORT.load(Ordering::Relaxed);
    let module = MODULE_HANDLE.load(Ordering::Acquire) as *mut c_void;
    let mut path_buf = vec![0u16; 32768];
    let path_len =
        unsafe { GetModuleFileNameW(module, path_buf.as_mut_ptr(), path_buf.len() as u32) };
    if path_len > 0 && (path_len as usize) < path_buf.len() {
        let full = String::from_utf16_lossy(&path_buf[..path_len as usize]);
        if let Some(parent) = PathBuf::from(full).parent() {
            let log_dir = parent.join("log");
            let _ = fs::create_dir_all(&log_dir);
            let file_name = if port == DEFAULT_RELAY_PORT {
                "wfd.log".to_owned()
            } else {
                format!("wfd-{port}.log")
            };
            if let Ok(file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_dir.join(file_name))
            {
                if let Ok(mut guard) = LOG_FILE.lock() {
                    *guard = Some(file);
                }
            }
        }
    }

    let ntdll_w = wide_str("ntdll.dll");
    let ntdll = unsafe { GetModuleHandleW(ntdll_w.as_ptr()) };
    let is_wine = !ntdll.is_null()
        && !unsafe { GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()) }.is_null();
    IS_WINE.store(is_wine, Ordering::Relaxed);

    let ow_w = wide_str("Overwatch.exe");
    let mut base = unsafe { GetModuleHandleW(ow_w.as_ptr()) } as usize;
    if base == 0 {
        base = unsafe { GetModuleHandleW(ptr::null()) } as usize;
    }
    let e_lfanew = unsafe { rd32(base + 0x3C, 0) } as usize;
    let size_of_image = unsafe { rd32(base + e_lfanew + 0x50, 0) } as usize;
    let img_hi = base.saturating_add(size_of_image);
    IMG_BASE.store(base, Ordering::Release);
    IMG_HI.store(img_hi, Ordering::Release);
    BS_VA.store(base + BS_VT_RVA, Ordering::Release);

    let pid = unsafe { GetCurrentProcessId() };
    log_line(&format!(
        "==== owwfd_relay (Rust) pid={pid} (plaintext pipe -> port {port}) base={base:016X} bsVt={:016X} imageSize={size_of_image:X} wine={} ====",
        base + BS_VT_RVA,
        if is_wine { 1 } else { 0 }
    ));

    let mutex_name = wide_str(&format!("Local\\OrpheusGalleryInstaller_{pid}"));
    let gallery_mutex = unsafe { CreateMutexW(ptr::null_mut(), 0, mutex_name.as_ptr()) };
    let mutex_err = unsafe { GetLastError() };
    let mut preview = InstallState::Waiting;
    let mut gallery = InstallState::Waiting;
    if gallery_mutex.is_null() || mutex_err == ERROR_ALREADY_EXISTS {
        log_line(&format!(
            "[gallery] skipped: installer mutex already held or unavailable (err={mutex_err})"
        ));
        if !gallery_mutex.is_null() {
            unsafe {
                let _ = CloseHandle(gallery_mutex);
            }
        }
        preview = InstallState::Failed;
        gallery = InstallState::Failed;
    } else {
        let mut pinned: *mut c_void = ptr::null_mut();
        let pin_ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                worker as *const () as *const u16,
                &mut pinned,
            ) != 0
        };
        if !pin_ok {
            let err = unsafe { GetLastError() };
            log_line(&format!(
                "[gallery] skipped: failed to pin relay module (err={err})"
            ));
            preview = InstallState::Failed;
            gallery = InstallState::Failed;
        }
    }
    let _keep_gallery_mutex_alive = gallery_mutex;
    let mut loop_idx: u64 = 0;
    loop {
        if preview == InstallState::Waiting && loop_idx % 20 == 0 {
            let res = unsafe { install_gallery_preview(base, img_hi) };
            preview = res.state;
            if preview != InstallState::Waiting {
                log_line(&format!(
                    "[gallery] NPC preview resources {}: stage={} error={}",
                    preview.label(),
                    res.stage,
                    res.error
                ));
            }
        }
        if gallery == InstallState::Waiting
            && preview == InstallState::Installed
            && loop_idx % 20 == 0
        {
            let res = unsafe { install_gallery_roster(base, img_hi) };
            gallery = res.state;
            if gallery != InstallState::Waiting {
                log_line(&format!(
                    "[gallery] NPC roster extension {}: stage={} error={}",
                    gallery.label(),
                    res.stage,
                    res.error
                ));
            }
        }
        unsafe { scan() };
        if loop_idx % 80 == 0 {
            let relays = RELAYS.lock().map(|t| t.count).unwrap_or(0);
            log_line(&format!(
                "[poll] loop={loop_idx} swaps={} send={} recv={} stateCalls={} relays={relays} err={}",
                SWAPS.load(Ordering::Relaxed),
                SENDS.load(Ordering::Relaxed),
                RECVS.load(Ordering::Relaxed),
                STATE_CALLS.load(Ordering::Relaxed),
                RELAY_ERRS.load(Ordering::Relaxed),
            ));
        }
        unsafe { Sleep(8) };
        loop_idx = loop_idx.wrapping_add(1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    module: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE_HANDLE.store(module as usize, Ordering::Release);
        unsafe {
            let _ = DisableThreadLibraryCalls(module);
            let thread = CreateThread(
                ptr::null_mut(),
                0,
                worker,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
            if !thread.is_null() {
                let _ = CloseHandle(thread);
            }
        }
    }
    1
}

//! Windows `kernel32.dll` `LoadLibraryW` DLL injector for `owwfd_relay.dll`.
//!
//! This module is the sole `unsafe` FFI boundary in the workspace, compiled
//! exclusively on `#[cfg(windows)]`.

use std::{
    ffi::{OsStr, c_void},
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr,
    time::{Duration, Instant},
};

const PROCESS_CREATE_THREAD: u32 = 0x0002;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;
const WAIT_OBJECT_0: u32 = 0x0000_0000;
const WAIT_TIMEOUT: u32 = 0x0000_0102;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;
const ERROR_NO_MORE_FILES: i32 = 18;
const ERROR_BAD_LENGTH: i32 = 24;
const ERROR_PARTIAL_COPY: i32 = 299;
const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

#[repr(C)]
struct ModuleEntry32W {
    dw_size: u32,
    th32_module_id: u32,
    th32_process_id: u32,
    glblcnt_usage: u32,
    proccnt_usage: u32,
    mod_base_addr: *mut u8,
    mod_base_size: u32,
    h_module: *mut c_void,
    sz_module: [u16; 256],
    sz_exe_path: [u16; 260],
}

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn VirtualAllocEx(
        process: *mut c_void,
        address: *mut c_void,
        size: usize,
        allocation_type: u32,
        protect: u32,
    ) -> *mut c_void;
    fn VirtualFreeEx(
        process: *mut c_void,
        address: *mut c_void,
        size: usize,
        free_type: u32,
    ) -> i32;
    fn WriteProcessMemory(
        process: *mut c_void,
        base_address: *mut c_void,
        buffer: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
    fn GetModuleHandleExW(flags: u32, module_name: *const c_void, module: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(module: *mut c_void, filename: *mut u16, size: u32) -> u32;
    fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *mut c_void;
    fn CreateRemoteThread(
        process: *mut c_void,
        thread_attributes: *mut c_void,
        stack_size: usize,
        start_address: *mut c_void,
        parameter: *mut c_void,
        creation_flags: u32,
        thread_id: *mut u32,
    ) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const *mut c_void,
        wait_all: i32,
        milliseconds: u32,
    ) -> u32;
    fn CreateWaitableTimerW(
        security_attributes: *mut c_void,
        manual_reset: i32,
        timer_name: *const u16,
    ) -> *mut c_void;
    fn SetWaitableTimer(
        timer: *mut c_void,
        due_time: *const i64,
        period: i32,
        completion_routine: *mut c_void,
        arg: *mut c_void,
        resume: i32,
    ) -> i32;
    fn GetProcessTimes(
        process: *mut c_void,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn GetExitCodeThread(thread: *mut c_void, exit_code: *mut u32) -> i32;
    fn QueryFullProcessImageNameW(
        process: *mut c_void,
        flags: u32,
        exe_name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut c_void;
    fn Module32FirstW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
    fn Module32NextW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
    fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
}

pub(crate) struct OwnedHandle(*mut c_void);

impl OwnedHandle {
    fn valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }

    /// Creation `FILETIME` of a process handle.
    pub(crate) fn creation_time(&self) -> io::Result<u64> {
        let mut created = FileTime::default();
        let mut exited = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let ok =
            unsafe { GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(u64::from(created.high) << 32 | u64::from(created.low))
    }

    /// Image path of a process handle.
    pub(crate) fn image_path(&self) -> io::Result<PathBuf> {
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(self.0, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }

    /// Fail when the process of this handle has exited.
    pub(crate) fn require_alive(&self) -> io::Result<()> {
        match unsafe { WaitForSingleObject(self.0, 0) } {
            WAIT_TIMEOUT => Ok(()),
            WAIT_OBJECT_0 => Err(io::Error::other("target process has exited")),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

/// Why a DLL injection did not complete.
pub(crate) enum InjectError {
    Failed(io::Error),
    /// The loader thread may still run: do not retry.
    Unknown(io::Error),
}

impl From<io::Error> for InjectError {
    fn from(err: io::Error) -> Self {
        Self::Failed(err)
    }
}

impl From<InjectError> for io::Error {
    fn from(err: InjectError) -> Self {
        match err {
            InjectError::Failed(err) | InjectError::Unknown(err) => err,
        }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.valid() {
            let closed = unsafe { CloseHandle(self.0) };
            debug_assert_ne!(closed, 0, "CloseHandle failed");
        }
    }
}

fn wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn normalize_win_path(path: &Path) -> String {
    let full = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let lossy = full.to_string_lossy();
    let stripped = lossy.strip_prefix(r"\\?\").unwrap_or(&lossy);
    stripped.to_ascii_lowercase()
}

fn is_transient_snapshot_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(ERROR_NO_MORE_FILES | ERROR_BAD_LENGTH | ERROR_PARTIAL_COPY)
    )
}

fn snapshot_modules_once(pid: u32) -> io::Result<Vec<(String, String, usize)>> {
    let snap = OwnedHandle(unsafe {
        CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
    });
    if !snap.valid() {
        return Err(io::Error::last_os_error());
    }
    let mut entry = ModuleEntry32W {
        dw_size: std::mem::size_of::<ModuleEntry32W>() as u32,
        th32_module_id: 0,
        th32_process_id: 0,
        glblcnt_usage: 0,
        proccnt_usage: 0,
        mod_base_addr: ptr::null_mut(),
        mod_base_size: 0,
        h_module: ptr::null_mut(),
        sz_module: [0; 256],
        sz_exe_path: [0; 260],
    };
    if unsafe { Module32FirstW(snap.0, &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut modules = Vec::new();
    loop {
        let name = utf16_z_to_string(&entry.sz_module);
        let exe_path = utf16_z_to_string(&entry.sz_exe_path);
        modules.push((name, exe_path, entry.mod_base_addr as usize));
        if unsafe { Module32NextW(snap.0, &mut entry) } == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_NO_MORE_FILES) {
                return Ok(modules);
            }
            return Err(err);
        }
    }
}

fn wait_interval_sync(interval: Duration) {
    let timer = OwnedHandle(unsafe { CreateWaitableTimerW(ptr::null_mut(), 1, ptr::null()) });
    if !timer.valid() {
        return;
    }
    let ticks_100ns = -((interval.as_nanos() / 100).max(1) as i64);
    if unsafe {
        SetWaitableTimer(
            timer.0,
            &ticks_100ns,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
        )
    } != 0
    {
        let timeout_ms = (interval.as_millis() as u32).saturating_add(50);
        let _wait = unsafe { WaitForSingleObject(timer.0, timeout_ms) };
    }
}

fn snapshot_modules_with_retry(
    pid: u32,
    patience: Duration,
) -> io::Result<Vec<(String, String, usize)>> {
    let deadline = Instant::now() + patience;
    loop {
        match snapshot_modules_once(pid) {
            Ok(modules) => return Ok(modules),
            Err(err) if is_transient_snapshot_error(&err) && Instant::now() < deadline => {
                wait_interval_sync(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

fn find_loaded_module(pid: u32, dll_path: &Path) -> io::Result<Option<usize>> {
    let wanted = normalize_win_path(dll_path);
    for (_name, exe_path, base) in snapshot_modules_with_retry(pid, Duration::from_secs(2))? {
        if normalize_win_path(Path::new(&exe_path)) == wanted {
            return Ok(Some(base));
        }
    }
    Ok(None)
}

pub(crate) fn resolve_remote_load_library(pid: u32, patience: Duration) -> io::Result<*mut c_void> {
    let k32_name = wide_nul(OsStr::new("kernel32.dll"));
    let k32 = unsafe { GetModuleHandleW(k32_name.as_ptr()) };
    if k32.is_null() {
        return Err(io::Error::last_os_error());
    }
    let addr = unsafe { GetProcAddress(k32, c"LoadLibraryW".as_ptr().cast()) };
    if addr.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut owner: *mut c_void = ptr::null_mut();
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if unsafe { GetModuleHandleExW(flags, addr.cast_const(), &mut owner) } == 0 || owner.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut path_buf = vec![0u16; 32_768];
    let len = unsafe { GetModuleFileNameW(owner, path_buf.as_mut_ptr(), path_buf.len() as u32) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let owner_path = String::from_utf16_lossy(&path_buf[..len as usize]);
    let wanted_name = Path::new(&owner_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("kernel32.dll");
    let offset = (addr as usize).wrapping_sub(owner as usize);

    for (mod_name, mod_path, base) in snapshot_modules_with_retry(pid, patience)? {
        let candidate = Path::new(&mod_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&mod_name);
        if candidate.eq_ignore_ascii_case(wanted_name) {
            return Ok(base.wrapping_add(offset) as *mut c_void);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("loader DLL {wanted_name} not yet present in target PID {pid}"),
    ))
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    let process = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
    if !process.valid() {
        return None;
    }
    process.image_path().ok()
}

/// PID and executable name of every running process.
pub(crate) fn snapshot_processes() -> io::Result<Vec<(u32, String)>> {
    let snap = OwnedHandle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) });
    if !snap.valid() {
        return Err(io::Error::last_os_error());
    }
    let mut entry = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0; 260],
    };
    let mut processes = Vec::new();
    let mut more = unsafe { Process32FirstW(snap.0, &mut entry) };
    while more != 0 {
        processes.push((entry.th32_process_id, utf16_z_to_string(&entry.sz_exe_file)));
        more = unsafe { Process32NextW(snap.0, &mut entry) };
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_NO_MORE_FILES) {
        Ok(processes)
    } else {
        Err(err)
    }
}

fn find_matching_overwatch_pids(exe: &Path) -> Vec<u32> {
    let wanted = normalize_win_path(exe);
    snapshot_processes()
        .unwrap_or_default()
        .into_iter()
        .filter(|(pid, name)| {
            name.eq_ignore_ascii_case("Overwatch.exe")
                && process_image_path(*pid)
                    .is_some_and(|image| normalize_win_path(&image) == wanted)
        })
        .map(|(pid, _)| pid)
        .collect()
}

/// Gracefully close any leftover `Overwatch.exe` from the exact same 1.74 install
/// so it flushes `Settings_v0.ini` cleanly before exit, without touching other
/// installs such as Overwatch 2.
pub(crate) fn close_stale_same_install(exe: &Path, patience: Duration) {
    for force in [false, true] {
        let pids = find_matching_overwatch_pids(exe);
        if pids.is_empty() {
            return;
        }
        let mut wait_handles: Vec<OwnedHandle> = Vec::with_capacity(pids.len());
        for pid in &pids {
            let h = OwnedHandle(unsafe { OpenProcess(SYNCHRONIZE, 0, *pid) });
            if h.valid() {
                wait_handles.push(h);
            }
            let mut cmd = Command::new("taskkill");
            if force {
                cmd.arg("/F");
            }
            cmd.args(["/PID", &pid.to_string()]);
            if let Err(err) = cmd.output() {
                eprintln!("[win_inject] taskkill PID {pid} failed: {err}");
            }
        }
        let timeout = if force {
            Duration::from_secs(2)
        } else {
            patience
        };
        let deadline = Instant::now() + timeout;
        if !wait_handles.is_empty() {
            let raw: Vec<*mut c_void> = wait_handles.iter().map(|h| h.0).collect();
            let ms = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
            let _wait = unsafe { WaitForMultipleObjects(raw.len() as u32, raw.as_ptr(), 1, ms) };
            if find_matching_overwatch_pids(exe).is_empty() {
                return;
            }
        }
        while Instant::now() < deadline {
            if find_matching_overwatch_pids(exe).is_empty() {
                return;
            }
            wait_interval_sync(Duration::from_millis(150));
        }
    }
}

pub(crate) fn wait_and_inject(
    child: &mut Child,
    dll_path: &Path,
    timeout_ms: u32,
) -> io::Result<()> {
    let pid = child.id();
    let full = fs::canonicalize(dll_path).unwrap_or_else(|_| dll_path.to_path_buf());
    // Strip extended-length verbatim prefix `\\?\` for LoadLibraryW compatibility.
    let clean = full.to_string_lossy();
    let clean = clean.strip_prefix(r"\\?\").unwrap_or(&clean);
    let clean_path = Path::new(clean);

    let mut last_err = None;
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let load_lib = loop {
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "Overwatch.exe exited with {status} before owwfd_relay.dll was loaded"
            )));
        }
        match resolve_remote_load_library(pid, Duration::from_millis(500)) {
            Ok(addr) => break addr,
            Err(err) if Instant::now() < deadline => {
                last_err = Some(err);
                wait_interval_sync(Duration::from_millis(40));
            }
            Err(err) => {
                let detail = last_err
                    .map(|prev| format!("{err} (previous: {prev})"))
                    .unwrap_or_else(|| err.to_string());
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out waiting for Overwatch.exe loader initialization: {detail}"),
                ));
            }
        }
    };

    let process = open_for_injection(pid)?;
    inject_dll(&process, pid, clean_path, load_lib, timeout_ms)?;
    Ok(())
}

pub(crate) fn open_for_injection(pid: u32) -> io::Result<OwnedHandle> {
    let access = PROCESS_CREATE_THREAD
        | PROCESS_VM_OPERATION
        | PROCESS_VM_READ
        | PROCESS_VM_WRITE
        | PROCESS_QUERY_INFORMATION
        | SYNCHRONIZE;
    let process = OwnedHandle(unsafe { OpenProcess(access, 0, pid) });
    if !process.valid() {
        return Err(io::Error::last_os_error());
    }
    Ok(process)
}

/// Load `dll_path` with a remote `LoadLibraryW` thread and return its base.
/// A DLL that is already loaded is left alone.
pub(crate) fn inject_dll(
    process: &OwnedHandle,
    pid: u32,
    dll_path: &Path,
    load_lib: *mut c_void,
    timeout_ms: u32,
) -> Result<usize, InjectError> {
    if let Some(base) = find_loaded_module(pid, dll_path)? {
        return Ok(base);
    }
    let wide_dll = wide_nul(dll_path.as_os_str());

    let byte_len = wide_dll.len() * std::mem::size_of::<u16>();
    let remote = unsafe {
        VirtualAllocEx(
            process.0,
            ptr::null_mut(),
            byte_len,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        return Err(io::Error::last_os_error().into());
    }

    let mut written = 0usize;
    let write_ok = unsafe {
        WriteProcessMemory(
            process.0,
            remote,
            wide_dll.as_ptr().cast(),
            byte_len,
            &mut written,
        )
    };
    if write_ok == 0 || written != byte_len {
        let err = io::Error::last_os_error();
        let freed = unsafe { VirtualFreeEx(process.0, remote, 0, MEM_RELEASE) };
        debug_assert_ne!(freed, 0, "VirtualFreeEx failed after WriteProcessMemory");
        return Err(err.into());
    }

    let mut thread_id = 0u32;
    let remote_thread = OwnedHandle(unsafe {
        CreateRemoteThread(
            process.0,
            ptr::null_mut(),
            0,
            load_lib,
            remote,
            0,
            &mut thread_id,
        )
    });
    if !remote_thread.valid() {
        let err = io::Error::last_os_error();
        let freed = unsafe { VirtualFreeEx(process.0, remote, 0, MEM_RELEASE) };
        debug_assert_ne!(freed, 0, "VirtualFreeEx failed after CreateRemoteThread");
        return Err(err.into());
    }

    let wait = unsafe { WaitForSingleObject(remote_thread.0, timeout_ms) };
    // Without a finished thread the remote path is kept until process exit: a slow
    // loader may still read it.
    if wait == WAIT_TIMEOUT {
        return Err(InjectError::Unknown(io::Error::new(
            io::ErrorKind::TimedOut,
            "remote LoadLibraryW timed out",
        )));
    }
    if wait != WAIT_OBJECT_0 {
        return Err(InjectError::Unknown(io::Error::last_os_error()));
    }
    let freed = unsafe { VirtualFreeEx(process.0, remote, 0, MEM_RELEASE) };
    debug_assert_ne!(freed, 0, "VirtualFreeEx failed");
    if let Some(base) = find_loaded_module(pid, dll_path)? {
        return Ok(base);
    }
    let mut exit_code = 0u32;
    if unsafe { GetExitCodeThread(remote_thread.0, &mut exit_code) } == 0 {
        orpheus_core::log_warn!(
            "win_inject",
            "GetExitCodeThread failed: {}",
            io::Error::last_os_error()
        );
    }
    Err(io::Error::other(format!(
        "{} did not load inside PID {pid} (thread exit {exit_code:#x})",
        dll_path.display()
    ))
    .into())
}

//! Windows `kernel32.dll` `LoadLibraryW` DLL injector for `owwfd_relay.dll`.
//!
//! This module is the sole `unsafe` FFI boundary in the workspace, compiled
//! exclusively on `#[cfg(windows)]`.

use std::{
    ffi::{OsStr, c_void},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};

const PROCESS_CREATE_THREAD: u32 = 0x0002;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const SYNCHRONIZE: u32 = 0x0010_0000;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;
const WAIT_OBJECT_0: u32 = 0x0000_0000;
const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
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
    fn GetExitCodeThread(thread: *mut c_void, exit_code: *mut u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut c_void;
    fn Module32FirstW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
    fn Module32NextW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
}

struct OwnedHandle(*mut c_void);

impl OwnedHandle {
    fn valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.valid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn has_kernel32_loaded(pid: u32) -> bool {
    let snap = OwnedHandle(unsafe {
        CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
    });
    if !snap.valid() {
        return false;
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
    let mut ok = unsafe { Module32FirstW(snap.0, &mut entry) };
    while ok != 0 {
        let len = entry
            .sz_module
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_module.len());
        let name = String::from_utf16_lossy(&entry.sz_module[..len]);
        if name.eq_ignore_ascii_case("kernel32.dll") {
            return true;
        }
        ok = unsafe { Module32NextW(snap.0, &mut entry) };
    }
    false
}

pub(crate) fn wait_and_inject(pid: u32, dll_path: &Path, timeout_ms: u32) -> io::Result<()> {
    let full = std::fs::canonicalize(dll_path).unwrap_or_else(|_| dll_path.to_path_buf());
    // Strip extended-length verbatim prefix `\\?\` for LoadLibraryW compatibility.
    let clean = full.to_string_lossy();
    let clean = clean.strip_prefix(r"\\?\").unwrap_or(&clean);
    let wide_dll = wide_nul(OsStr::new(clean));

    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    while !has_kernel32_loaded(pid) {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for Overwatch.exe loader initialization",
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }

    let k32_name = wide_nul(OsStr::new("kernel32.dll"));
    let k32 = unsafe { GetModuleHandleW(k32_name.as_ptr()) };
    if k32.is_null() {
        return Err(io::Error::last_os_error());
    }
    let load_lib = unsafe { GetProcAddress(k32, c"LoadLibraryW".as_ptr().cast()) };
    if load_lib.is_null() {
        return Err(io::Error::last_os_error());
    }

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
        return Err(io::Error::last_os_error());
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
        unsafe {
            let _ = VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        }
        return Err(err);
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
        unsafe {
            let _ = VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        }
        return Err(err);
    }

    let wait = unsafe { WaitForSingleObject(remote_thread.0, timeout_ms) };
    if wait != WAIT_OBJECT_0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("remote LoadLibraryW did not complete (wait={wait})"),
        ));
    }
    unsafe {
        let _ = VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
    }
    let mut exit_code = 0u32;
    if unsafe { GetExitCodeThread(remote_thread.0, &mut exit_code) } == 0 || exit_code == 0 {
        return Err(io::Error::other(format!(
            "LoadLibraryW returned NULL inside Overwatch.exe for {clean}"
        )));
    }
    Ok(())
}

#![allow(dead_code)]

use std::ffi::CString;
use std::os::fd::RawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGKILL: i32 = 9;
pub const SIGTERM: i32 = 15;
pub const SIGCHLD: i32 = 17;

pub const WNOHANG: i32 = 1;
pub const LOCK_EX: i32 = 2;
pub const LOCK_NB: i32 = 4;
pub const X_OK: i32 = 1;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn getuid() -> u32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn flock(fd: RawFd, operation: i32) -> i32;
    fn access(pathname: *const i8, mode: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
    fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
}

extern "C" fn handle_term(_sig: i32) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

extern "C" fn handle_hup(_sig: i32) {
    RELOAD_REQUESTED.store(true, Ordering::SeqCst);
}

pub fn install_signal_handlers() {
    unsafe {
        signal(SIGTERM, handle_term as *const () as usize);
        signal(SIGINT, handle_term as *const () as usize);
        signal(SIGHUP, handle_hup as *const () as usize);
    }
}

pub fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
}

pub fn take_reload_requested() -> bool {
    RELOAD_REQUESTED.swap(false, Ordering::SeqCst)
}

pub fn uid() -> u32 {
    unsafe { getuid() }
}

pub fn send_signal(pid: i32, sig: i32) -> bool {
    unsafe { kill(pid, sig) == 0 }
}

pub fn send_signal_group(pgid: i32, sig: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    unsafe { kill(-pgid, sig) == 0 }
}

pub fn set_own_pgid() -> Result<(), std::io::Error> {
    if unsafe { setpgid(0, 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Set the Linux subreaper flag so orphaned grandchildren get reaped cleanly.
pub fn set_child_subreaper() {
    const PR_SET_CHILD_SUBREAPER: i32 = 36;
    unsafe {
        let _ = prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
}

pub fn try_lock_file(fd: RawFd) -> bool {
    unsafe { flock(fd, LOCK_EX | LOCK_NB) == 0 }
}

pub fn is_executable(path: &Path) -> bool {
    let Ok(cstr) = CString::new(path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    unsafe { access(cstr.as_ptr(), X_OK) == 0 }
}

#[derive(Debug, Clone, Copy)]
pub enum WaitStatus {
    Exited(i32),
    Signaled(i32),
}

pub fn wait_any_nonblocking() -> Option<(i32, WaitStatus)> {
    let mut status: i32 = 0;
    let pid = unsafe { waitpid(-1, &mut status, WNOHANG) };
    if pid <= 0 {
        return None;
    }
    let ws = if (status & 0x7f) == 0 {
        WaitStatus::Exited((status >> 8) & 0xff)
    } else {
        WaitStatus::Signaled(status & 0x7f)
    };
    Some((pid, ws))
}

pub fn resolve_in_path(bin: &str, path_env: &str) -> Option<std::path::PathBuf> {
    let p = Path::new(bin);
    if bin.contains('/') {
        return is_executable(p).then(|| p.to_path_buf());
    }
    for dir in path_env.split(':') {
        if dir.is_empty() {
            continue;
        }
        let cand = Path::new(dir).join(bin);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

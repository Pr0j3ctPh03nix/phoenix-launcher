use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, BOOL, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, FALSE, HANDLE, HWND, LPARAM,
    TRUE,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetPropW, IsIconic, IsWindowVisible, SetForegroundWindow, SetPropW, ShowWindow,
    SW_RESTORE,
};

const WAIT_FOR_PRIMARY: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(50);

static MUTEX: AtomicIsize = AtomicIsize::new(0);

pub fn acquire(id: &str) -> bool {
    let key = key(id);
    let deadline = Instant::now() + WAIT_FOR_PRIMARY;
    loop {
        if claim(&key) {
            return true;
        }
        if let Some(hwnd) = tagged_window(&key) {
            if unsafe { IsWindowVisible(hwnd) } != 0 {
                bring_up(hwnd);
                return false;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

pub fn tag_window(id: &str, hwnd: isize) {
    let key = key(id);
    unsafe { SetPropW(hwnd as HWND, key.as_ptr(), 1 as HANDLE) };
}

pub fn release() {
    let h = MUTEX.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe { CloseHandle(h as HANDLE) };
    }
}

fn key(id: &str) -> Vec<u16> {
    let dev = if cfg!(debug_assertions) { "-dev" } else { "" };
    format!("{id}-instance{dev}").encode_utf16().chain(std::iter::once(0)).collect()
}

fn claim(key: &[u16]) -> bool {
    let h = unsafe { CreateMutexW(std::ptr::null(), TRUE, key.as_ptr()) };
    let err = std::io::Error::last_os_error().raw_os_error();
    if h.is_null() {
        return err != Some(ERROR_ACCESS_DENIED as i32);
    }
    if err == Some(ERROR_ALREADY_EXISTS as i32) {
        unsafe { CloseHandle(h) };
        return false;
    }
    MUTEX.store(h as isize, Ordering::SeqCst);
    true
}

fn tagged_window(key: &[u16]) -> Option<HWND> {
    struct Search {
        key: *const u16,
        found: HWND,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = &mut *(lparam as *mut Search);
        if GetPropW(hwnd, s.key).is_null() {
            return TRUE;
        }
        s.found = hwnd;
        FALSE
    }
    let mut s = Search { key: key.as_ptr(), found: std::ptr::null_mut() };
    unsafe { EnumWindows(Some(visit), &mut s as *mut Search as LPARAM) };
    (!s.found.is_null()).then_some(s.found)
}

fn bring_up(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}

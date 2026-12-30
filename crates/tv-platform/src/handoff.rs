//! Opens a log in the window that's already open. Windows starts a new
//! `traceview.exe` for each log double-clicked, so the new process hands its
//! path to the open window, which shows it in a tab, and ends.
//!
//! Only a window of the same sign-in takes one. A window running as
//! administrator, or as someone else, may not reach the same files: mapped
//! drives belong to a sign-in, and an elevated process has its own.

use crate::window::CLASS_NAME;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::core::{w, Owned, PCWSTR};
use windows::Win32::Foundation::{
    HANDLE, HWND, LPARAM, LUID, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenStatistics, TOKEN_QUERY, TOKEN_STATISTICS,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, OpenProcessToken, ReleaseMutex,
    WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, SendMessageTimeoutW,
    SMTO_ABORTIFHUNG, WM_COPYDATA,
};

/// Marks a `WM_COPYDATA` message as a path to open: "TVop".
const OPEN_PATH: usize = 0x5456_6F70;
/// What the window answers once it has a path. A version from before tabs
/// were shared answers 0, as any window does to a message it doesn't know.
pub(crate) const TAKEN: isize = 0x5456;
/// The longest path Windows allows, in bytes.
const LONGEST: usize = 32_767 * 2;
/// How long to wait for a busy window before opening one of our own.
const PATIENCE_MS: u32 = 3000;
/// How long to wait for another process that's opening its window.
const TURN_MS: u32 = 5000;

/// One process's turn to look for a window or open one. Without turns,
/// several logs opened at once from Explorer would each find no window, and
/// each open its own. It ends when dropped.
pub struct Turn {
    mutex: Option<Owned<HANDLE>>,
}

impl Turn {
    /// Waits for a turn. If one can't be had, it goes ahead without.
    pub fn wait() -> Self {
        // SAFETY: the name is a static string, and `Owned` closes the handle.
        let mutex = unsafe {
            CreateMutexW(None, false, w!(r"Local\TraceViewOpening"))
                .ok()
                .map(|handle| Owned::new(handle))
        };
        let mutex = mutex.filter(|mutex| {
            // SAFETY: the handle is live.
            let waited = unsafe { WaitForSingleObject(**mutex, TURN_MS) };
            waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED
        });
        Self { mutex }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(mutex) = &self.mutex {
            // SAFETY: this thread owns the mutex, as `wait` kept it only then.
            let _ = unsafe { ReleaseMutex(**mutex) };
        }
    }
}

/// Which sign-in a process belongs to. `None` if it can't be read, as for
/// another person's process.
fn sign_in(process: u32) -> Option<LUID> {
    let mut statistics = TOKEN_STATISTICS::default();
    let mut length = 0;
    // SAFETY: both handles are closed by `Owned`, and the buffer is a local of
    // the size given.
    unsafe {
        let process =
            Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?);
        let mut token = HANDLE::default();
        OpenProcessToken(*process, TOKEN_QUERY, &mut token).ok()?;
        let token = Owned::new(token);
        GetTokenInformation(
            *token,
            TokenStatistics,
            Some((&raw mut statistics).cast()),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut length,
        )
        .ok()?;
    }
    Some(statistics.AuthenticationId)
}

/// Has a window that's already open show a path in a tab, and come to the
/// front. Returns false if there's none that can.
pub fn open_in_running_window(path: &Path) -> bool {
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    // SAFETY: takes no arguments.
    let Some(ours) = sign_in(unsafe { GetCurrentProcessId() }) else {
        return false;
    };
    let mut last = None;
    // Windows are found front to back, so the one used last comes first.
    // SAFETY: the class name is a static string, and a stale handle in `last`
    // only ends the search.
    while let Ok(window) = unsafe { FindWindowExW(None, last, CLASS_NAME, PCWSTR::null()) } {
        last = Some(window);
        let mut process = 0;
        // SAFETY: the process ID is a local.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        if sign_in(process) == Some(ours) && send(window, process, &text) {
            return true;
        }
    }
    false
}

fn send(window: HWND, process: u32, text: &[u16]) -> bool {
    let data = COPYDATASTRUCT {
        dwData: OPEN_PATH,
        cbData: size_of_val(text) as u32,
        lpData: text.as_ptr().cast_mut().cast(),
    };
    let mut answer = 0;
    // SAFETY: the data and the text it points to outlive the call, and Windows
    // copies them to the other process, which only reads them.
    unsafe {
        // The person started this process, so it may let the window come forward.
        let _ = AllowSetForegroundWindow(process);
        SendMessageTimeoutW(
            window,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM((&raw const data) as isize),
            SMTO_ABORTIFHUNG,
            PATIENCE_MS,
            Some(&mut answer),
        );
    }
    answer == TAKEN as usize
}

/// The path in a `WM_COPYDATA` message, if it's one of ours. Any program can
/// send one, so only a full path of a possible length is taken.
///
/// # Safety
///
/// `lparam` must be a `WM_COPYDATA` message's, while it's being handled.
pub(crate) unsafe fn path_from(lparam: LPARAM) -> Option<PathBuf> {
    // SAFETY: the caller says it points to this struct, or is null.
    let data = unsafe { (lparam.0 as *const COPYDATASTRUCT).as_ref() }?;
    let length = data.cbData as usize;
    if data.dwData != OPEN_PATH
        || data.lpData.is_null()
        || length > LONGEST
        || !length.is_multiple_of(2)
    {
        return None;
    }
    // SAFETY: Windows copied this many bytes to here. They're read as bytes,
    // so alignment doesn't matter.
    let bytes = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), length) };
    let text: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect();
    if text.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_wide(&text));
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(kind: usize, bytes: &[u8]) -> Option<PathBuf> {
        let data = COPYDATASTRUCT {
            dwData: kind,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr().cast_mut().cast(),
        };
        // SAFETY: it points to a struct whose data outlives the call.
        unsafe { path_from(LPARAM((&raw const data) as isize)) }
    }

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_ne_bytes).collect()
    }

    #[test]
    fn a_path_sent_to_a_window_is_read_back() {
        for path in [
            r"\\PC1\c$\Windows\CCM\Logs\CAS.log",
            r"C:\Logs\größe 日本.log",
        ] {
            assert_eq!(read(OPEN_PATH, &wide(path)), Some(PathBuf::from(path)));
        }
    }

    #[test]
    fn other_messages_are_left_alone() {
        let path = wide(r"C:\a.log");
        assert_eq!(read(1, &path), None, "another program's message");
        assert_eq!(read(OPEN_PATH, &path[1..]), None, "half a character");
        assert_eq!(read(OPEN_PATH, &wide("a.log")), None, "not a full path");
        assert_eq!(read(OPEN_PATH, &wide("C:\\a\0.log")), None);
        assert_eq!(read(OPEN_PATH, &[]), None);
        assert_eq!(read(OPEN_PATH, &vec![65; LONGEST + 2]), None, "too long");
        // SAFETY: a null pointer is allowed.
        assert_eq!(unsafe { path_from(LPARAM(0)) }, None);
    }

    #[test]
    fn a_process_is_in_its_own_sign_in() {
        // SAFETY: takes no arguments.
        let ours = unsafe { GetCurrentProcessId() };
        assert!(sign_in(ours).is_some());
        assert_eq!(sign_in(ours), sign_in(ours));
    }
}

//! Alerts for a watched log: a Windows notification and a flashing taskbar
//! button, for when TraceView isn't the window in front.
//!
//! Notifications go through the notification area (`Shell_NotifyIconW`),
//! which Windows 10 and 11 show as ordinary notifications. That needs no
//! registration, so a portable copy gets them too, where the newer toast API
//! needs an app identity set on a Start menu shortcut. While a notification
//! is up, TraceView has an icon in the notification area, which goes once
//! TraceView is back in front.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_USER, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW,
    NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FlashWindowEx, GetForegroundWindow, IsIconic, LoadIconW, SetForegroundWindow, ShowWindow,
    FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY, SW_RESTORE, WM_APP,
};

/// The message the notification area sends about TraceView's icon.
pub(crate) const WM_TRAY: u32 = WM_APP + 2;
/// The window's one icon in the notification area.
const ICON: u32 = 1;
/// The icon chosen with the keyboard, which Windows sends as `NIN_SELECT`
/// with its key flag.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// Copies text into one of the notification's fixed buffers, cut to fit
/// before its ending zero, and never between the halves of a character.
fn fill(buffer: &mut [u16], text: &str) {
    let mut units: Vec<u16> = text.encode_utf16().take(buffer.len() - 1).collect();
    if units
        .last()
        .is_some_and(|unit| (0xD800..0xDC00).contains(unit))
    {
        units.pop();
    }
    buffer[..units.len()].copy_from_slice(&units);
    buffer[units.len()] = 0;
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON,
        ..Default::default()
    }
}

/// Whether the window is the one in front, which needs no alert.
pub(crate) fn is_in_front(hwnd: HWND) -> bool {
    // SAFETY: takes no arguments and only reads which window is in front.
    unsafe { GetForegroundWindow() == hwnd }
}

/// Shows a notification with TraceView's icon. Returns false if Windows
/// refused it, as it can while Explorer restarts.
pub(crate) fn show(hwnd: HWND, title: &str, text: &str) -> bool {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    // SAFETY: loads the EXE's own icon resource, if it has one. Icons from
    // resources are shared and never freed.
    data.hIcon = unsafe {
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        LoadIconW(instance, PCWSTR(1 as _)).unwrap_or_default()
    };
    fill(&mut data.szTip, "TraceView");
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: the data is a local that outlives each call.
    unsafe {
        // The icon may be there already, from an alert not yet seen.
        if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        data.uFlags |= NIF_INFO;
        fill(&mut data.szInfoTitle, title);
        fill(&mut data.szInfo, text);
        data.dwInfoFlags = NIIF_USER;
        Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
    }
}

/// Takes TraceView's icon out of the notification area.
pub(crate) fn hide(hwnd: HWND) {
    let data = icon_data(hwnd);
    // SAFETY: the data is a local that outlives the call.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
}

/// Flashes the window's taskbar button until it comes to the front.
pub(crate) fn flash(hwnd: HWND) {
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: the info is a local that outlives the call.
    let _ = unsafe { FlashWindowEx(&info) };
}

/// Brings the window to the front, restoring it if it was minimized.
/// Windows allows this right after the person clicked its notification.
pub(crate) fn bring_to_front(hwnd: HWND) {
    // SAFETY: the handle is the caller's live window.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Whether a notification area message is the person choosing the
/// notification, or the icon, which both mean "show me".
pub(crate) fn chosen(lparam: LPARAM) -> bool {
    // With version 4, the low word of `lparam` says what happened.
    let event = (lparam.0 as u32) & 0xFFFF;
    matches!(event, NIN_BALLOONUSERCLICK | NIN_SELECT | NIN_KEYSELECT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_to_fit_and_ends_with_a_zero() {
        let mut buffer = [7u16; 8];
        fill(&mut buffer, "exit code 1603");
        assert_eq!(String::from_utf16_lossy(&buffer[..7]), "exit co");
        assert_eq!(buffer[7], 0);
        fill(&mut buffer, "ok");
        assert_eq!(&buffer[..3], &[u16::from(b'o'), u16::from(b'k'), 0]);
    }

    #[test]
    fn a_character_is_never_cut_in_half() {
        // Six letters, then an emoji of two UTF-16 units, with room for seven.
        let mut buffer = [7u16; 8];
        fill(&mut buffer, "abcdef\u{1F600}");
        assert_eq!(String::from_utf16(&buffer[..6]).unwrap(), "abcdef");
        assert_eq!(buffer[6], 0);
    }

    /// Shows a real notification for two seconds, so it only runs when asked:
    /// `cargo test -p tv-platform -- --ignored notification`.
    #[test]
    #[ignore = "shows a real notification on this PC"]
    fn a_notification_shows_and_goes() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
        };
        // SAFETY: creates a hidden window of a built-in class, destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("notification test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        assert!(!is_in_front(hwnd), "a hidden window is never in front");
        assert!(show(
            hwnd,
            "exit code in AppEnforce.log",
            "A test from TraceView's tests"
        ));
        flash(hwnd);
        std::thread::sleep(std::time::Duration::from_secs(2));
        hide(hwnd);
        // SAFETY: the window was created above and isn't used again.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn clicks_on_the_notification_or_icon_are_choices() {
        assert!(chosen(LPARAM(NIN_BALLOONUSERCLICK as isize | (1 << 16))));
        assert!(chosen(LPARAM(NIN_SELECT as isize)));
        assert!(chosen(LPARAM(NIN_KEYSELECT as isize)));
        assert!(!chosen(LPARAM(
            windows::Win32::UI::Shell::NIN_BALLOONTIMEOUT as isize
        )));
    }
}

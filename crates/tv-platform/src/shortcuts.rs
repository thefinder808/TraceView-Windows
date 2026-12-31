//! Start menu shortcuts, so typing "TraceView" in Start opens the copy
//! that's installed, rather than whichever `traceview.exe` search finds.

use std::io;
use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SHStrDupW, ShellLink};

/// COM on this thread while it lives, for the command line, which hasn't
/// started it. On the window's thread, it's already started.
struct Com(bool);

impl Com {
    fn start() -> Self {
        // SAFETY: no reserved argument is passed, and a successful start is
        // matched by one uninitialize when this is dropped.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful start above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Text as a shortcut's property takes it.
fn text_value(text: &str) -> windows::core::Result<PROPVARIANT> {
    let mut value = PROPVARIANT::default();
    // SAFETY: the copy is made with the allocator the value frees it with
    // when dropped, and an empty value's fields are plain data to set.
    unsafe {
        let copy = SHStrDupW(&HSTRING::from(text))?;
        let fields = &mut *value.Anonymous.Anonymous;
        fields.vt = VT_LPWSTR;
        fields.Anonymous.pwszVal = copy;
    }
    Ok(value)
}

/// Makes a shortcut at `shortcut` that opens `target`, with its icon and a
/// description, making its folder if it isn't there yet. With `app_id`, the
/// taskbar takes a window with that ID for this shortcut, as it must for a
/// shortcut to a program that only starts the one with the window. Without,
/// it goes by the target.
pub fn create_shortcut(
    shortcut: &Path,
    target: &Path,
    description: &str,
    app_id: Option<&str>,
) -> io::Result<()> {
    if let Some(folder) = shortcut.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let _com = Com::start();
    // SAFETY: COM is started on this thread, every string and value outlives
    // the call that reads it, and the interfaces are released when dropped.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        if let Some(folder) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(folder.as_os_str()))?;
        }
        link.SetDescription(&HSTRING::from(description))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        if let Some(app_id) = app_id {
            let properties = link.cast::<IPropertyStore>()?;
            properties.SetValue(&PKEY_AppUserModel_ID, &text_value(app_id)?)?;
            properties.Commit()?;
        }
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(shortcut.as_os_str()), true)?;
    }
    Ok(())
}

/// A shortcut, opened to read.
fn open(shortcut: &Path) -> Option<IShellLinkW> {
    if !shortcut.is_file() {
        return None;
    }
    // SAFETY: the caller has started COM on this thread, and the path
    // outlives the call.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>()
            .ok()?
            .Load(&HSTRING::from(shortcut.as_os_str()), STGM_READ)
            .ok()?;
        Some(link)
    }
}

/// What a shortcut opens, if there's a shortcut there.
pub fn shortcut_target(shortcut: &Path) -> Option<PathBuf> {
    let _com = Com::start();
    let link = open(shortcut)?;
    let mut buffer = [0u16; 1024];
    // SAFETY: COM is started on this thread, and the buffer is passed with
    // its length.
    unsafe { link.GetPath(&mut buffer, std::ptr::null_mut(), 0) }.ok()?;
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
}

/// The ID the taskbar knows a shortcut's program by, if it was given one.
pub fn shortcut_app_id(shortcut: &Path) -> Option<String> {
    let _com = Com::start();
    let link = open(shortcut)?;
    // SAFETY: COM is started on this thread, and the text is read, while the
    // value that owns it lives, only when the value says it holds text.
    unsafe {
        let value = link
            .cast::<IPropertyStore>()
            .ok()?
            .GetValue(&PKEY_AppUserModel_ID)
            .ok()?;
        let fields = &*value.Anonymous.Anonymous;
        (fields.vt == VT_LPWSTR && !fields.Anonymous.pwszVal.is_null())
            .then(|| fields.Anonymous.pwszVal.to_string().ok())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_opens_what_it_was_made_for() {
        let dir = tempfile::tempdir().unwrap();
        let target = std::env::current_exe().unwrap();
        let shortcut = dir.path().join("Start Menu").join("TraceView.lnk");
        assert_eq!(shortcut_target(&shortcut), None);
        assert_eq!(shortcut_app_id(&shortcut), None);
        create_shortcut(&shortcut, &target, "A log viewer", None).unwrap();
        let found = shortcut_target(&shortcut).unwrap();
        assert!(
            found
                .to_string_lossy()
                .eq_ignore_ascii_case(&target.to_string_lossy()),
            "{} is not {}",
            found.display(),
            target.display()
        );
        assert_eq!(shortcut_app_id(&shortcut), None);
    }

    #[test]
    fn a_shortcut_keeps_the_app_id_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let target = std::env::current_exe().unwrap();
        let shortcut = dir.path().join("TraceView.lnk");
        create_shortcut(&shortcut, &target, "A log viewer", Some("Someone.App")).unwrap();
        assert_eq!(shortcut_app_id(&shortcut).as_deref(), Some("Someone.App"));
        assert!(shortcut_target(&shortcut).is_some());
        // Making it again without one takes the ID away.
        create_shortcut(&shortcut, &target, "A log viewer", None).unwrap();
        assert_eq!(shortcut_app_id(&shortcut), None);
    }
}

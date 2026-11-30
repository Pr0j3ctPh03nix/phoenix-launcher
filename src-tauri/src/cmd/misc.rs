//! Small shell utilities: open external links, pick a folder.

use crate::views::CmdError;

#[tauri::command]
pub async fn open_url(url: String) -> Result<(), CmdError> {
    let parsed = url::Url::parse(&url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| CmdError::from("only http(s) links can be opened"))?;
    let normalized = parsed.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> =
            std::ffi::OsStr::new(&normalized).encode_wide().chain(std::iter::once(0)).collect();
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let r = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if r as usize <= 32 {
            return Err(CmdError::from(format!(
                "opening {normalized} failed (ShellExecute code {})",
                r as usize
            )));
        }
        Ok(())
    })
    .await
    .map_err(CmdError::task)?
}

#[tauri::command]
pub async fn browse_folder(title: Option<String>, start: Option<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut d =
            rfd::FileDialog::new().set_title(title.as_deref().unwrap_or("Select a folder"));
        if let Some(s) = start.filter(|s| !s.is_empty()) {
            let p = std::path::PathBuf::from(s);
            if p.is_dir() {
                d = d.set_directory(p);
            }
        }
        d.pick_folder().map(|p| p.display().to_string())
    })
    .await
    .unwrap_or(None)
}

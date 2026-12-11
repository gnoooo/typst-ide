// New version check (GitHub releases), without download or install

use typst_ide_core::update::{UpdateInfo, fetch_latest_release, newer_release};

/// The latest release of Typst IDE when it is newer than this one.
#[tauri::command]
pub async fn check_update() -> Result<Option<UpdateInfo>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let json = fetch_latest_release()?;
        newer_release(env!("CARGO_PKG_VERSION"), &json)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Whether the check runs by itself at startup by default: only for builds
/// that do not update through a package manager (AppImage, Windows). The
/// Flatpak, AUR, deb and rpm packages are updated by their own tools.
#[tauri::command]
pub fn update_check_default() -> bool {
    cfg!(windows) || std::env::var_os("APPIMAGE").is_some()
}

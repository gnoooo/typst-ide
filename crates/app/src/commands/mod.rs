//! Tauri commands.
//!
//! Tauri runs a synchronous `#[tauri::command]` on the main thread, i.e. the
//! UI event loop: any file, SQLite or font-scan work there freezes the window
//! while it runs. Every command that touches the disk or a database is
//! therefore declared `#[tauri::command(async)]` (the body stays synchronous
//! and testable, Tauri runs it on its async runtime's thread pool) or is an
//! `async fn` that moves its work to `spawn_blocking`. Only window management
//! and trivial getters stay on the main thread.

pub mod bibliography;
pub mod config;
pub mod db;
pub mod export;
pub mod format;
pub mod fs;
pub mod misc;
pub mod packages;
pub mod preview;
pub mod preview_window;
pub mod project_paths;
pub mod search;
pub mod spell;
pub mod templates;
pub mod themes;
pub mod update;

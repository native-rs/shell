#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod apps_folder;
#[cfg(any(windows, test))]
mod catalog;
#[cfg(windows)]
mod platform;
#[cfg(any(windows, test))]
mod prefs;
#[cfg(windows)]
mod session_control;
#[cfg(any(windows, test))]
mod start_history;
#[cfg(any(windows, test))]
mod start_model;
#[cfg(windows)]
mod supervised;
#[cfg(any(windows, test))]
mod taskbar_layout;
#[cfg(any(windows, test))]
mod taskbar_model;
#[cfg(windows)]
mod taskbar_win;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    // One manually started Shell per Windows session. This doesn't register the app,
    // start it at sign-in, or set a Windows shell role.
    use std::{
        os::windows::io::{FromRawHandle, OwnedHandle},
        ptr::null,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };
    let name: Vec<_> = "Local\\native.shell.mvp"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut args = std::env::args().skip(1);
    let arg = args.next();
    if args.next().is_some() {
        return std::process::ExitCode::FAILURE;
    }
    let mode = arg.as_deref().unwrap_or("--enable");
    let supervised = mode == "--supervised-session-preview";
    let session = supervised || matches!(mode, "--session-preview" | "--enable");
    if !session
        && !matches!(
            mode,
            "--running-windows-preview" | "--launcher-only" | "--start-v5-preview"
        )
    {
        return std::process::ExitCode::from(session_control::command(mode).unwrap_or(1));
    }
    let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if raw.is_null() {
        return std::process::ExitCode::FAILURE;
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _instance = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
    if already {
        return if session {
            std::process::ExitCode::from(2)
        } else {
            std::process::ExitCode::SUCCESS
        };
    }
    if session {
        return ui::run_session(supervised);
    }
    if mode == "--start-v5-preview" {
        return ui::run_start_preview();
    }
    if mode == "--running-windows-preview" {
        if let Err(error) = taskbar_win::show_preview() {
            eprintln!("Не удалось открыть список окон: {error}");
            return std::process::ExitCode::FAILURE;
        }
    } else {
        ui::run();
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Графическое окно Shell доступно в Windows 11.");
}

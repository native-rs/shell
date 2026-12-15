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
    let mode = std::env::args_os().nth(1);
    let supervised = mode
        .as_ref()
        .is_some_and(|arg| arg == "--supervised-session-preview");
    let session = supervised || mode.as_ref().is_some_and(|arg| arg == "--session-preview");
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
    if mode
        .as_ref()
        .is_some_and(|arg| arg == "--running-windows-preview")
    {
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

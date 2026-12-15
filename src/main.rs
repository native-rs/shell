#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod apps_folder;
#[cfg(any(windows, test))]
mod catalog;
#[cfg(windows)]
mod platform;
#[cfg(any(windows, test))]
mod prefs;
#[cfg(any(windows, test))]
mod taskbar_layout;
#[cfg(any(windows, test))]
mod taskbar_model;
#[cfg(windows)]
mod taskbar_win;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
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
    let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if raw.is_null() {
        return;
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _instance = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
    if !already {
        if std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == "--running-windows-preview")
        {
            if let Err(error) = taskbar_win::show_preview() {
                eprintln!("Не удалось открыть список окон: {error}");
            }
        } else {
            ui::run();
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Графическое окно Shell доступно в Windows 11.");
}

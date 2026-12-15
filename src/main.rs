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
        ui::run();
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Графическое окно Shell доступно в Windows 11.");
}

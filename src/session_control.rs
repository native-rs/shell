//! Manual side-by-side Shell only. No process enumeration, window messages,
//! logon hooks, polling service or access to the experimental watchdog.
use std::{
    env, fs,
    io::{self, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, WAIT_OBJECT_0},
    Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
    System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW,
        OpenProcessToken, SetEvent, WaitForSingleObject,
    },
};

// Local namespaces isolate Terminal Services sessions. An authentication LUID
// distinguishes other logons in the same session; volume and file ID isolate
// a copied Shell.exe even when its basename and contents are identical.
fn name() -> io::Result<Vec<u16>> {
    let mut raw = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut stats = TOKEN_STATISTICS::default();
    let mut len = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenStatistics,
            (&raw mut stats).cast(),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let file = fs::File::open(env::current_exe()?)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let id = stats.AuthenticationId;
    Ok(format!(
        r"Local\native.shell.stop.{}.{}.{}.{}.{}",
        id.HighPart, id.LowPart, info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    )
    .encode_utf16()
    .chain([0])
    .collect())
}

// Hold a handle until the application exits, not just until the request.
// An external controller never receives a handle to another process.
pub fn listen() -> io::Result<(OwnedHandle, async_channel::Receiver<()>)> {
    let key = name()?;
    let raw = unsafe { CreateEventW(null(), 1, 0, key.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    if exists {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let worker = event.try_clone()?;
    let (tx, rx) = async_channel::bounded(1);
    thread::Builder::new()
        .name("shell-stop".into())
        .spawn(move || {
            if unsafe { WaitForSingleObject(worker.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
                let _ = tx.try_send(());
            }
        })?;
    Ok((event, rx))
}

fn open(key: &[u16]) -> io::Result<Option<OwnedHandle>> {
    let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, key.as_ptr()) };
    if !raw.is_null() {
        return Ok(Some(unsafe { OwnedHandle::from_raw_handle(raw) }));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
        Ok(None)
    } else {
        Err(err)
    }
}

fn stop() -> io::Result<()> {
    let key = name()?;
    let Some(event) = open(&key)? else {
        return Ok(());
    };
    if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(event);
    let deadline = Instant::now() + Duration::from_secs(4);
    while open(&key)?.is_some() {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn marker(register: bool) -> io::Result<()> {
    let base = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?);
    let exe = env::current_exe()?;
    if !base.is_absolute()
        || exe
            .file_name()
            .is_none_or(|n| !n.eq_ignore_ascii_case("Shell.exe"))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let data = exe.to_str().ok_or(io::ErrorKind::InvalidData)?;
    let dir = base.join(r"native\components");
    let path = dir.join("native.shell.path");
    if register {
        fs::create_dir_all(&dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(data.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    } else {
        stop()?;
        match fs::read_to_string(&path) {
            Ok(text) if text.trim().eq_ignore_ascii_case(data) => fs::remove_file(path)?,
            Ok(_) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

pub fn command(mode: &str) -> io::Result<u8> {
    match mode {
        "--status" => return Ok(if open(&name()?)?.is_some() { 0 } else { 3 }),
        "--disable" => stop()?,
        "--native-register" => marker(true)?,
        "--native-unregister" => marker(false)?,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(0)
}

//! Read-only Windows discovery and explicit launches for the selected item.
//! No default-app registration, elevation, settings writes, or background integration.

use crate::prefs::RunChoice;
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderProvider {
    Path,
    Explorer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunProvider {
    Windows,
    Native,
}

fn run_with(
    choice: RunChoice,
    native: impl FnOnce() -> io::Result<()>,
    windows: impl FnOnce() -> io::Result<()>,
) -> io::Result<RunProvider> {
    if choice == RunChoice::Native && native().is_ok() {
        // Never attempt both after Windows has started the native process. There
        // is no acknowledgement for its UI, and duplicating it would race.
        return Ok(RunProvider::Native);
    }
    windows()?;
    Ok(RunProvider::Windows)
}

#[cfg(test)]
#[test]
fn run_choice_only_falls_back_before_acceptance() {
    assert_eq!(
        run_with(
            RunChoice::Windows,
            || panic!("default must not touch Run"),
            || Ok(())
        )
        .unwrap(),
        RunProvider::Windows
    );
    assert_eq!(
        run_with(
            RunChoice::Native,
            || Ok(()),
            || panic!("must not duplicate accepted launch")
        )
        .unwrap(),
        RunProvider::Native
    );
    for error in [
        io::ErrorKind::NotFound,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::Unsupported,
    ] {
        assert_eq!(
            run_with(RunChoice::Native, || Err(error.into()), || Ok(())).unwrap(),
            RunProvider::Windows
        );
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use native_contracts::runtime::Catalog;
    use std::{
        ffi::{OsStr, OsString},
        fs::{File, Metadata, canonicalize, symlink_metadata},
        io::Read,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::MetadataExt,
        },
        path::{Component, Prefix},
        process::Command,
        ptr::{null, null_mut},
    };
    use windows_sys::{
        Win32::{
            Storage::FileSystem::{
                GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
            },
            System::{
                Com::{
                    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
                    CoTaskMemFree, CoUninitialize,
                },
                Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW},
                SystemInformation::GetSystemWindowsDirectoryW,
            },
            UI::{
                Shell::{
                    FOLDERID_CommonPrograms, FOLDERID_Documents, FOLDERID_Programs,
                    SHGetKnownFolderPath, ShellExecuteW,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::GUID,
    };

    const REPARSE: u32 = 0x400;
    // Current full releases retain historical Preview installation names.
    const PATH_ARP: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Path.Rebuilt.Preview_is1";
    const RUN_ARP: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Run.Preview_is1";
    const MIN_RUN: [u16; 3] = [0, 2, 2];
    const PATH_MARKER: &[u8] = b"native.Path.Preview";
    const MIN_FULL_PATH: [u16; 3] = [0, 3, 71];

    fn invalid(reason: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, reason)
    }

    fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
        let mut result: Vec<u16> = value.encode_wide().collect();
        if result.contains(&0) {
            return Err(invalid("Нулевой символ в пути"));
        }
        result.push(0);
        Ok(result)
    }

    fn known_folder(id: &GUID) -> io::Result<PathBuf> {
        let mut result = null_mut();
        // Flags = 0: look up the configured folder, never create it.
        let status = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut result) };
        let path = if status < 0 || result.is_null() {
            Err(io::Error::other(format!(
                "Папка Windows недоступна (0x{:08X})",
                status as u32
            )))
        } else {
            // SHGetKnownFolderPath returns a NUL-terminated string owned by the caller.
            let mut len = 0;
            while unsafe { *result.add(len) } != 0 {
                len += 1;
            }
            let units = unsafe { std::slice::from_raw_parts(result, len) };
            Ok(PathBuf::from(OsString::from_wide(units)))
        };
        if !result.is_null() {
            unsafe { CoTaskMemFree(result.cast()) };
        }
        path
    }

    pub fn start_menu_roots() -> Vec<PathBuf> {
        let mut result = Vec::new();
        for id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
            if let Ok(path) = known_folder(id)
                && path.is_absolute()
                && path.is_dir()
                && !result.contains(&path)
            {
                result.push(path);
            }
        }
        result
    }

    fn reparse(meta: &Metadata) -> bool {
        meta.file_attributes() & REPARSE != 0
    }

    fn normal_component(name: &OsStr) -> bool {
        let units: Vec<u16> = name.encode_wide().collect();
        !units.is_empty()
            && !units
                .last()
                .is_some_and(|&c| c == b'.' as u16 || c == b' ' as u16)
            && !units.iter().any(|&c| c < 32 || c == b':' as u16)
    }

    fn checked_shortcut(path: &Path) -> io::Result<Metadata> {
        if !path.is_absolute()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            return Err(invalid("Можно открыть только выбранный ярлык меню «Пуск»"));
        }
        for root in start_menu_roots() {
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            let mut current = root.clone();
            let root_meta = symlink_metadata(&root)?;
            if !root_meta.is_dir() || reparse(&root_meta) {
                continue;
            }
            // Validate every hop; junctions between the trusted root and the link are
            // rejected even when they happen to point back into the same root.
            let mut parts = relative.components().peekable();
            while let Some(part) = parts.next() {
                let Component::Normal(name) = part else {
                    return Err(invalid("Недопустимый путь ярлыка"));
                };
                if !normal_component(name) {
                    return Err(invalid("Недопустимое имя в пути ярлыка"));
                }
                current.push(name);
                let meta = symlink_metadata(&current)?;
                if reparse(&meta) || (parts.peek().is_some() && !meta.is_dir()) {
                    return Err(invalid("Ярлык проходит через перенаправление"));
                }
                if parts.peek().is_none() {
                    if !meta.is_file() || !canonicalize(&current)?.starts_with(canonicalize(&root)?)
                    {
                        return Err(invalid("Ярлык находится вне меню «Пуск»"));
                    }
                    return Ok(meta);
                }
            }
        }
        Err(invalid("Ярлык находится вне меню «Пуск»"))
    }

    pub fn launch_shortcut(
        path: &Path,
        expected: &crate::catalog::ShortcutStamp,
    ) -> io::Result<()> {
        let meta = checked_shortcut(path)?;
        if crate::catalog::ShortcutStamp::from(&meta) != *expected {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Ярлык изменился. Выберите приложение ещё раз.",
            ));
        }
        let file = wide(path.as_os_str())?;
        // A Shell handler can require COM on the initiating worker. Pair every
        // successful initialization (including S_FALSE) on this same thread.
        let com = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        if com < 0 {
            return Err(io::Error::other(format!(
                "Не удалось открыть обработчик ярлыка (0x{:08X})",
                com as u32
            )));
        }
        // Execute the selected link through the OS. Never inspect, reconstruct, or
        // execute its raw target/arguments ourselves.
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        unsafe { CoUninitialize() };
        match result {
            33.. => Ok(()),
            2 | 3 => Err(io::ErrorKind::NotFound.into()),
            5 => Err(io::ErrorKind::PermissionDenied.into()),
            code => Err(io::Error::other(format!(
                "Windows не открыл ярлык (код {code})"
            ))),
        }
    }

    fn executable(path: &Path, name: &str) -> io::Result<()> {
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || path.components().any(|part| {
                matches!(part, Component::ParentDir)
                    || matches!(part, Component::Normal(c) if !normal_component(c))
            })
            || !path
                .file_name()
                .is_some_and(|part| part.eq_ignore_ascii_case(name))
        {
            return Err(invalid("Неверный путь программы"));
        }
        let meta = symlink_metadata(path)?;
        if !meta.is_file() || reparse(&meta) {
            return Err(invalid("Программа не является обычным файлом"));
        }
        Ok(())
    }

    fn arp_string(arp: &str, name: &str) -> io::Result<OsString> {
        let key = wide(OsStr::new(arp))?;
        let name = wide(OsStr::new(name))?;
        let mut buffer = vec![0u16; 32_768];
        let mut size = (buffer.len() * size_of::<u16>()) as u32;
        // Read only the exact registered per-user identity of the current native Setup.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let len = size as usize / size_of::<u16>();
        let text = buffer
            .get(..len)
            .and_then(|v| v.strip_suffix(&[0]))
            .ok_or_else(|| invalid("Неверная запись установки native."))?;
        if text.is_empty() || text.contains(&0) {
            return Err(invalid("Неверная запись установки native."));
        }
        Ok(OsString::from_wide(text))
    }

    fn path_file_version(exe: &Path) -> io::Result<[u16; 3]> {
        let path = wide(exe.as_os_str())?;
        let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
        if !(1..=1_048_576).contains(&size) {
            return Err(invalid("Не удалось проверить версию Path"));
        }
        let mut bytes = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
        let base = bytes.as_mut_ptr().cast();
        if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, base) } == 0 {
            return Err(invalid("Не удалось прочитать версию Path"));
        }
        let mut value = null_mut();
        let mut len = 0;
        if unsafe { VerQueryValueW(base, windows_sys::w!("\\"), &mut value, &mut len) } == 0
            || value.is_null()
            || len < size_of::<VS_FIXEDFILEINFO>() as u32
            || (value as usize)
                .checked_sub(base as usize)
                .is_none_or(|offset| {
                    offset > size as usize || size as usize - offset < size_of::<VS_FIXEDFILEINFO>()
                })
        {
            return Err(invalid("Не удалось подтвердить версию Path"));
        }
        let v = unsafe { value.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
        if v.dwSignature != 0xfeef04bd {
            return Err(invalid("Запись версии Path повреждена"));
        }
        if v.dwFileVersionMS != v.dwProductVersionMS
            || v.dwFileVersionLS != v.dwProductVersionLS
            || v.dwFileVersionLS & 0xffff != 0
        {
            return Err(invalid("Версии программы и продукта Path не совпадают"));
        }
        Ok([
            (v.dwFileVersionMS >> 16) as u16,
            v.dwFileVersionMS as u16,
            (v.dwFileVersionLS >> 16) as u16,
        ])
    }

    fn plain_install_dir(dir: &Path) -> io::Result<()> {
        if !dir.is_absolute()
            || !matches!(dir.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || dir.components().any(|part| {
                matches!(part, Component::ParentDir)
                    || matches!(part, Component::Normal(c) if !normal_component(c))
            })
        {
            return Err(invalid("Неверная папка установки"));
        }
        let ancestors: Vec<_> = dir.ancestors().collect();
        for ancestor in ancestors.into_iter().rev() {
            let meta = symlink_metadata(ancestor)?;
            if !meta.is_dir() || reparse(&meta) {
                return Err(invalid("Папка установки проходит через перенаправление"));
            }
        }
        Ok(())
    }

    fn resolve_path() -> io::Result<PathBuf> {
        // Only the active, enabled SDK provider is eligible. Do not silently
        // switch a different provider registered by the user or Hub.
        let exe = Catalog::current()?.resolve("native.path", Some("path.folder.open"))?;
        let root = PathBuf::from(arp_string(PATH_ARP, "InstallLocation")?);
        plain_install_dir(&root)?;
        let current = root.join("current");
        let installed_exe = current.join("Path.exe");
        plain_install_dir(&current)?;
        executable(&installed_exe, "Path.exe")?;
        executable(&exe, "Path.exe")?;
        plain_install_dir(
            exe.parent()
                .ok_or_else(|| invalid("У Path нет папки установки"))?,
        )?;
        executable(&root.join("Uninstall.exe"), "Uninstall.exe")?;
        let canonical_exe = canonicalize(&exe)?;
        let icon = PathBuf::from(arp_string(PATH_ARP, "DisplayIcon")?);
        executable(&icon, "Path.exe")?;
        if canonicalize(installed_exe)? != canonical_exe
            || canonicalize(icon)? != canonical_exe
            || arp_string(PATH_ARP, "Publisher")? != "native."
            || arp_string(PATH_ARP, "DisplayName")? != "Path"
        {
            return Err(invalid("Путь Path не совпадает с записью установки"));
        }
        let [major, minor, patch] = path_file_version(&exe)?;
        if [major, minor, patch] < MIN_FULL_PATH
            || arp_string(PATH_ARP, "DisplayVersion")?
                != OsStr::new(&format!("{major}.{minor}.{patch}"))
        {
            return Err(invalid("Не подтверждена версия полной установки Path"));
        }
        let marker = current.join("installed.path");
        let meta = symlink_metadata(&marker)?;
        if !meta.is_file() || reparse(&meta) || meta.len() != PATH_MARKER.len() as u64 {
            return Err(invalid("Не подтверждена полная установка Path"));
        }
        let mut bytes = Vec::new();
        File::open(marker)?.take(65).read_to_end(&mut bytes)?;
        if bytes != PATH_MARKER {
            return Err(invalid("Не подтверждена полная установка Path"));
        }
        Ok(exe)
    }

    #[cfg(test)]
    #[test]
    #[ignore = "Run only on an isolated Windows runner with the verified Path 0.3.72 setup"]
    fn published_path_fixture() {
        let expected = std::env::var_os("NATIVE_SHELL_PATH_FIXTURE").expect("fixture scenario");
        if expected == "absent" {
            assert!(
                resolve_path().is_err(),
                "unexpected Path provider before/after install"
            );
        } else {
            let path = resolve_path().expect("verified full Path should become available");
            assert_eq!(
                canonicalize(&path).unwrap(),
                canonicalize(expected).unwrap()
            );
            assert_eq!(path_file_version(&path).unwrap(), [0, 3, 72]);
        }
    }

    pub fn path_available() -> bool {
        resolve_path().is_ok()
    }

    fn explorer() -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 32_768];
        let len = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) }
            as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let dir = buffer
            .get(..len)
            .filter(|_| len < buffer.len())
            .ok_or_else(|| invalid("Не удалось определить каталог Windows"))?;
        let exe = PathBuf::from(OsString::from_wide(dir)).join("explorer.exe");
        executable(&exe, "explorer.exe")?;
        Ok(exe)
    }

    pub fn open_home(prefer_path: bool) -> io::Result<FolderProvider> {
        let folder = known_folder(&FOLDERID_Documents)?;
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Папка «Документы» недоступна",
            ));
        }
        if prefer_path
            && let Ok(exe) = resolve_path()
            && Command::new(exe).arg(&folder).spawn().is_ok()
        {
            return Ok(FolderProvider::Path);
        }
        Command::new(explorer()?).arg(&folder).spawn()?;
        Ok(FolderProvider::Explorer)
    }

    fn resolve_run() -> io::Result<PathBuf> {
        let catalog = Catalog::current()?;
        let registered = catalog.resolve("native.run", Some("run.open"))?;
        let root = PathBuf::from(arp_string(RUN_ARP, "InstallLocation")?);
        let expected =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?)
                .join("Programs")
                .join("native")
                .join("Run Preview");
        plain_install_dir(&root)?;
        plain_install_dir(&expected)?;
        if canonicalize(&root)? != canonicalize(expected)? {
            return Err(invalid("Папка Run не совпадает с текущей установкой"));
        }
        let exe = root.join("Run.exe");
        let uninstaller = root.join("Uninstall.exe");
        let icon = PathBuf::from(arp_string(RUN_ARP, "DisplayIcon")?);
        executable(&exe, "Run.exe")?;
        executable(&registered, "Run.exe")?;
        executable(&icon, "Run.exe")?;
        executable(&uninstaller, "Uninstall.exe")?;
        plain_install_dir(
            registered
                .parent()
                .ok_or_else(|| invalid("У Run нет папки установки"))?,
        )?;
        let canonical_exe = canonicalize(&exe)?;
        let raw_version = arp_string(RUN_ARP, "DisplayVersion")?;
        let version = raw_version
            .to_str()
            .and_then(|v| {
                let mut parts = v.split('.');
                let a = parts.next()?.parse().ok()?;
                let b = parts.next()?.parse().ok()?;
                let c = parts.next()?.parse().ok()?;
                (parts.next().is_none() && v == format!("{a}.{b}.{c}")).then_some([a, b, c])
            })
            .ok_or_else(|| invalid("Не удалось подтвердить версию Run"))?;
        if canonicalize(registered)? != canonical_exe
            || canonicalize(icon)? != canonical_exe
            || arp_string(RUN_ARP, "Publisher")? != "native."
            || arp_string(RUN_ARP, "DisplayName")? != "Run Preview"
            || version < MIN_RUN
        {
            return Err(invalid("Не подтверждена установленная версия Run"));
        }
        Ok(exe)
    }

    pub fn run_available() -> bool {
        resolve_run().is_ok()
    }

    fn windows_run() -> io::Result<()> {
        use ::windows::Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance},
            UI::Shell::{IShellDispatch, Shell},
        };
        let com = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        if com < 0 {
            return Err(io::Error::other(format!(
                "Не удалось открыть «Выполнить» (0x{:08X})",
                com as u32
            )));
        }
        // Official unmanaged Win32 Shell.FileRun; no simulated Win+R, undocumented
        // ordinal, command interpreter, change of default handlers, or elevation.
        let result = (|| {
            let shell: IShellDispatch = unsafe {
                CoCreateInstance(&Shell, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)?
            };
            unsafe { shell.FileRun() }
        })();
        unsafe { CoUninitialize() };
        result.map_err(io::Error::other)
    }

    pub fn open_run(choice: RunChoice) -> io::Result<RunProvider> {
        run_with(
            choice,
            || Command::new(resolve_run()?).spawn().map(|_| ()),
            windows_run,
        )
    }

    fn resolve_hub() -> io::Result<PathBuf> {
        let exe = Catalog::current()?.resolve("native.hub", Some("hub.open"))?;
        executable(&exe, "Hub.exe")?;
        Ok(exe)
    }

    pub fn hub_available() -> bool {
        resolve_hub().is_ok()
    }

    pub fn launch_hub() -> io::Result<()> {
        Command::new(resolve_hub()?).spawn()?;
        Ok(())
    }
}

#[cfg(windows)]
pub use windows::{
    hub_available, launch_hub, launch_shortcut, open_home, open_run, path_available, run_available,
    start_menu_roots,
};

#[cfg(not(windows))]
pub fn start_menu_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn launch_shortcut(_path: &Path, _expected: &crate::catalog::ShortcutStamp) -> io::Result<()> {
    Err(windows_only())
}

#[cfg(not(windows))]
pub fn open_home(_prefer_path: bool) -> io::Result<FolderProvider> {
    Err(windows_only())
}

#[cfg(not(windows))]
pub fn path_available() -> bool {
    false
}

#[cfg(not(windows))]
pub fn hub_available() -> bool {
    false
}

#[cfg(not(windows))]
pub fn launch_hub() -> io::Result<()> {
    Err(windows_only())
}

#[cfg(not(windows))]
fn windows_only() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Функция доступна только в Windows",
    )
}

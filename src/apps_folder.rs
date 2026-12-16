//! On-demand Windows shell objects. COM objects and GDI handles never leave
//! their worker batch, only explicitly typed application identities and colors.
use crate::catalog::{self, Entry, Target};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::{
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
};
use windows::{
    Win32::{
        Foundation::{PROPERTYKEY, SIZE},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
            COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            AO_NONE, ApplicationActivationManager, BHID_EnumItems, FOLDERID_AppsFolder,
            IApplicationActivationManager, IEnumShellItems, IShellItem, IShellItem2,
            IShellItemImageFactory, IShellLinkW, KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName,
            SHGetKnownFolderItem, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
            SIIGBF_ICONONLY, SIIGBF_SCALEUP, ShellLink,
        },
    },
    core::{GUID, Interface, PCWSTR, PWSTR},
};

// System.AppUserModel.ID, declared in propkey.h.
const APP_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};
const MAX_APPS: usize = 4096;
const MAX_ICON: i32 = 96;

struct Apartment;
impl Apartment {
    fn new() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok()?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn shell_string(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let text = unsafe { value.to_string().ok() };
    unsafe { CoTaskMemFree(Some(value.0.cast())) };
    text.filter(|s| !s.trim().is_empty() && s.len() <= 1024)
}

fn app_id(shell_item: &IShellItem) -> Option<String> {
    let properties = shell_item.cast::<IShellItem2>().ok()?;
    shell_string(unsafe { properties.GetString(&APP_ID) }.ok()?)
}

/// Only for items from the AppsFolder namespace. Some shell variants expose
/// the AUMID as the child parsing name, without a property handler.
fn package_identity(item: &IShellItem) -> Option<String> {
    let packaged = |value: &str| catalog::package_key(value).is_some();
    app_id(item).filter(|id| packaged(id)).or_else(|| {
        shell_string(unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) }.ok()?)
            .filter(|id| packaged(id))
    })
}

fn parsing_item(name: &[u16]) -> windows::core::Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None) }
}

fn shortcut_item(path: &Path) -> Option<IShellItem> {
    let text: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    parsing_item(&text).ok()
}

fn package_item(aumid: &str) -> Option<IShellItem> {
    let expected = catalog::package_key(aumid)?;
    let path: Vec<_> = format!(r"shell:AppsFolder\{aumid}")
        .encode_utf16()
        .chain([0])
        .collect();
    let item = parsing_item(&path).ok()?;
    (package_identity(&item).and_then(|id| catalog::package_key(&id)) == Some(expected))
        .then_some(item)
}

fn packages() -> windows::core::Result<Vec<(String, String)>> {
    let root: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KNOWN_FOLDER_FLAG(0), None)? };
    let entries: IEnumShellItems = unsafe { root.BindToHandler(None, &BHID_EnumItems)? };
    let mut apps = Vec::new();
    for _ in 0..MAX_APPS.div_ceil(16) {
        let mut batch = std::array::from_fn::<_, 16, _>(|_| None);
        let mut fetched = 0;
        unsafe { entries.Next(&mut batch, Some(&mut fetched))? };
        for item in batch.into_iter().flatten() {
            if let Some(id) = package_identity(&item)
                && let Ok(raw) = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }
                && let Some(title) = shell_string(raw)
            {
                apps.push((id, title));
            }
        }
        if fetched < 16 {
            break;
        }
    }
    Ok(apps)
}

pub fn discover() -> Vec<Entry> {
    let links = catalog::discover(&crate::platform::start_menu_roots());
    let Ok(_apartment) = Apartment::new() else {
        return links;
    };
    catalog::reconcile(links, packages().unwrap_or_default(), |p| {
        app_id(&shortcut_item(p)?)
    })
}

// First-run suggestions are a subset, never a fallback for stale user pins.
// Read the local shell link's recorded target, without resolving, following a
// network path, reading arguments, or executing anything during discovery.
fn local_link_has_program(path: &Path) -> bool {
    if crate::platform::checked_shortcut(path).is_err() {
        return false;
    }
    let result = (|| -> Option<PathBuf> {
        let link: IShellLinkW =
            unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let source: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            link.cast::<IPersistFile>()
                .ok()?
                .Load(PCWSTR(source.as_ptr()), STGM_READ)
        }
        .ok()?;
        let mut target = vec![0u16; 32768];
        unsafe { link.GetPath(&mut target, std::ptr::null_mut(), 0) }.ok()?;
        let end = target.iter().position(|&n| n == 0)?;
        Some(std::ffi::OsString::from_wide(&target[..end]).into())
    })();
    result.is_some_and(|p| {
        p.is_absolute()
            && matches!(p.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            && !p.components().any(|c| matches!(c, Component::ParentDir))
            && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0)
    })
}

pub fn suggested_pins(apps: &[Entry]) -> Vec<String> {
    let Ok(_apartment) = Apartment::new() else {
        return Vec::new();
    };
    crate::start_model::suggestions(apps, |target| match target {
        Target::Packaged(id) => package_item(id).is_some(),
        Target::Shortcut(path) => local_link_has_program(path),
    })
}

pub fn launch(target: &Target) -> io::Result<()> {
    match target {
        Target::Shortcut(path) => crate::platform::launch_shortcut(path),
        Target::Packaged(id) => {
            let _apartment = Apartment::new().map_err(io::Error::other)?;
            // This requests ordinary user activation of a current AppsFolder
            // app. It is not a command line or an arbitrary path/protocol.
            let _item = package_item(id).ok_or(io::ErrorKind::NotFound)?;
            let aumid: Vec<_> = id.encode_utf16().chain([0]).collect();
            let launcher: IApplicationActivationManager = unsafe {
                CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
            }
            .map_err(io::Error::other)?;
            unsafe { launcher.ActivateApplication(PCWSTR(aumid.as_ptr()), PCWSTR::null(), AO_NONE) }
                .map(|_| ())
                .map_err(io::Error::other)
        }
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}
struct Dc(HDC);
impl Drop for Dc {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.0) };
    }
}

fn icon_apartment(target: &Target, pixels: i32, dc: &Dc) -> Option<Arc<RenderImage>> {
    let item = match target {
        Target::Shortcut(path) => shortcut_item(path),
        Target::Packaged(id) => package_item(id),
    }?;
    let factory = item.cast::<IShellItemImageFactory>().ok()?;
    let bitmap = Bitmap(
        unsafe {
            factory.GetImage(
                SIZE {
                    cx: pixels,
                    cy: pixels,
                },
                SIIGBF_ICONONLY | SIIGBF_SCALEUP,
            )
        }
        .ok()?,
    );
    let mut object = BITMAP::default();
    let size = std::mem::size_of::<BITMAP>() as i32;
    if unsafe {
        GetObjectW(
            bitmap.0.into(),
            size,
            Some((&mut object as *mut BITMAP).cast()),
        )
    } != size
    {
        return None;
    }
    let (width, height) = (object.bmWidth, object.bmHeight);
    if !(1..=MAX_ICON).contains(&width) || !(1..=MAX_ICON).contains(&height) {
        return None;
    }
    let mut bytes = vec![0u8; width as usize * height as usize * 4];
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let lines = unsafe {
        GetDIBits(
            dc.0,
            bitmap.0,
            0,
            height as u32,
            Some(bytes.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines != height || !bytes.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
        return None;
    }
    // GPUI RenderImage expects BGRA internally (already the DIB byte order).
    let frame = Frame::new(RgbaImage::from_raw(width as u32, height as u32, bytes)?);
    let frames: smallvec::SmallVec<[Frame; 1]> = smallvec![frame];
    Some(Arc::new(RenderImage::new(frames)))
}

pub fn icons<K>(requests: Vec<(K, Target)>, pixels: i32) -> Vec<(K, Option<Arc<RenderImage>>)> {
    let mut available = None;
    if let Ok(apartment) = Apartment::new() {
        let dc = unsafe { CreateCompatibleDC(None) };
        if !dc.is_invalid() {
            available = Some((Dc(dc), apartment));
        }
    }
    let pixels = pixels.clamp(16, MAX_ICON);
    requests
        .into_iter()
        .map(|(key, target)| {
            let image = available
                .as_ref()
                .and_then(|(dc, _)| icon_apartment(&target, pixels, dc));
            (key, image)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    #[ignore = "Reads the installed app catalog and real icons in an interactive Windows session"]
    fn installed_apps_fixture() {
        let catalog = discover();
        let unique: HashSet<_> = catalog.iter().map(|app| &app.id).collect();
        assert_eq!(
            unique.len(),
            catalog.len(),
            "catalog identities must be unique"
        );

        let links: Vec<_> = catalog
            .iter()
            .filter(|app| matches!(app.target, Target::Shortcut(_)))
            .take(48)
            .map(|app| (app.id.clone(), app.target.clone()))
            .collect();
        assert!(!links.is_empty(), "expected actual Start Menu shortcuts");
        let desktop = icons(links, 32);
        assert!(
            desktop.iter().any(|(_, image)| image.is_some()),
            "Windows produced no desktop shortcut icon"
        );
        println!(
            "Actual Windows desktop icons: {}/{} sampled",
            desktop.iter().filter(|(_, im)| im.is_some()).count(),
            desktop.len()
        );

        let _apartment = Apartment::new().expect("initialize the shell STA");
        let packages: Vec<_> = catalog
            .iter()
            .filter_map(|app| match &app.target {
                Target::Packaged(id) => Some((id.clone(), app.target.clone())),
                Target::Shortcut(_) => None,
            })
            .collect();
        if packages.is_empty() {
            assert_ne!(
                std::env::var("NATIVE_SHELL_REQUIRE_PACKAGED").as_deref(),
                Ok("1"),
                "this Windows 11 acceptance host requires at least one packaged app"
            );
            match super::packages() {
                Ok(found) => {
                    assert!(
                        found.is_empty(),
                        "AppsFolder returned packages but reconciliation dropped all of them"
                    );
                    println!(
                        "Packaged coverage not exercised: AppsFolder reports no packaged applications on this host."
                    );
                }
                Err(error) => println!(
                    "Packaged coverage not exercised: AppsFolder enumeration returned {error}."
                ),
            }
        } else {
            assert!(
                packages.iter().any(|(id, _)| package_item(id).is_some()),
                "none of the discovered packaged identities can be resolved through AppsFolder"
            );
            let count = packages.len();
            let sample = icons(packages.into_iter().take(24).collect(), 48);
            assert!(
                sample.iter().any(|(_, image)| image.is_some()),
                "Windows produced no packaged app icon"
            );
            println!(
                "AppsFolder packaged entries: {count}; real package icons: {}/{} sampled.",
                sample.iter().filter(|(_, im)| im.is_some()).count(),
                sample.len()
            );
        }
    }
}

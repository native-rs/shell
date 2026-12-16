//! Add the existing Fluent Desktop component glyph to the Windows executable's
//! icon resource (file, Start shortcut, ARP). Nothing executes at sign-in.
use std::{env, fs, path::PathBuf};

fn resource(output: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    output.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
    output.extend(32_u32.to_le_bytes());
    for part in [u16::MAX, kind, u16::MAX, id] {
        output.extend(part.to_le_bytes());
    }
    output.extend([0; 4]);
    output.extend(0x1030_u16.to_le_bytes());
    output.extend(0x0409_u16.to_le_bytes());
    output.extend([0; 8]);
    output.extend(data);
    output.resize(output.len().next_multiple_of(4), 0);
}

fn main() {
    println!("cargo:rerun-if-changed=installer/shell-identity/shell-component.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let source = include_bytes!("installer/shell-identity/shell-component.ico");
    assert_eq!(&source[..4], &[0, 0, 1, 0], "ICO type");
    let count = u16::from_le_bytes(source[4..6].try_into().unwrap());
    assert!((1..=16).contains(&count), "ICO image count");
    let mut res = Vec::new();
    resource(&mut res, 0, 0, &[]);
    let mut group = source[..6].to_vec();
    for index in 0..count {
        let start = 6 + usize::from(index) * 16;
        let item = &source[start..start + 16];
        let size = u32::from_le_bytes(item[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(item[12..16].try_into().unwrap()) as usize;
        let id = index + 1;
        resource(&mut res, 3, id, &source[offset..offset + size]);
        group.extend(&item[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut res, 14, 1, &group);
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("shell-icon.res");
    fs::write(&output, res).expect("write Shell icon");
    println!("cargo:rustc-link-arg-bins={}", output.display());
}

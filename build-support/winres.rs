//! Writes a Windows resource file (`.res`) with the program icon and version information, for
//! `build.rs` scripts. The linker takes the `.res` as it is. This replaces a resource compiler,
//! so building needs no extra tools. Included with `#[path]` by each crate that wants it.

use std::path::Path;

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|c| c.to_le_bytes())
        .collect()
}

fn pad4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

/// One entry of a version resource (`VS_VERSIONINFO` and its children).
fn block(key: &str, wtype: u16, value: &[u8], value_len: u16, children: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    b.extend(utf16z(key));
    pad4(&mut b);
    b.extend_from_slice(value);
    pad4(&mut b);
    b.extend_from_slice(children);
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b[2..4].copy_from_slice(&value_len.to_le_bytes());
    b[4..6].copy_from_slice(&wtype.to_le_bytes());
    b
}

fn string_entry(key: &str, value: &str) -> Vec<u8> {
    let v = utf16z(value);
    let chars = (v.len() / 2) as u16;
    let mut b = block(key, 1, &v, chars, &[]);
    pad4(&mut b);
    b
}

fn numbers(version: &str) -> [u16; 4] {
    let mut n = [0u16; 4];
    for (i, part) in version.split('.').take(4).enumerate() {
        n[i] = part.parse().unwrap_or(0);
    }
    n
}

/// The text fields shown on the Details tab of the file's properties.
pub struct Info<'a> {
    pub version: &'a str,
    pub file_name: &'a str,
    pub description: &'a str,
    pub product: &'a str,
    pub company: &'a str,
    pub copyright: &'a str,
}

fn version_resource(info: &Info) -> Vec<u8> {
    let [a, b, c, d] = numbers(info.version);
    let mut fixed = Vec::new();
    for v in [
        0xFEEF04BDu32,
        0x0001_0000,
        (a as u32) << 16 | b as u32,
        (c as u32) << 16 | d as u32,
        (a as u32) << 16 | b as u32,
        (c as u32) << 16 | d as u32,
        0x3F,        // file flags mask
        0,           // flags
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,           // subtype
        0,
        0,
    ] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }
    let full = format!("{}.0", info.version);
    let mut strings = Vec::new();
    for (k, v) in [
        ("CompanyName", info.company),
        ("FileDescription", info.description),
        ("FileVersion", full.as_str()),
        ("InternalName", info.file_name),
        ("LegalCopyright", info.copyright),
        ("OriginalFilename", info.file_name),
        ("ProductName", info.product),
        ("ProductVersion", info.version),
    ] {
        strings.extend(string_entry(k, v));
    }
    let table = {
        let mut t = block("040904B0", 1, &[], 0, &strings);
        pad4(&mut t);
        t
    };
    let string_info = {
        let mut t = block("StringFileInfo", 1, &[], 0, &table);
        pad4(&mut t);
        t
    };
    let var = {
        let value = [0x09u8, 0x04, 0xB0, 0x04];
        let mut t = block("Translation", 0, &value, 4, &[]);
        pad4(&mut t);
        t
    };
    let var_info = {
        let mut t = block("VarFileInfo", 1, &[], 0, &var);
        pad4(&mut t);
        t
    };
    let mut children = string_info;
    children.extend(var_info);
    block("VS_VERSION_INFO", 0, &fixed, 52, &children)
}

fn entry(out: &mut Vec<u8>, rtype: u16, name: u16, data: &[u8]) {
    let header_size = 32u32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&rtype.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&0x0030u16.to_le_bytes()); // memory flags: moveable, pure
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // language: English (US)
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    pad4(out);
}

/// Builds the `.res` bytes from an `.ico` file (frames may be PNG or bitmap) and the version text.
pub fn build(ico: &[u8], info: &Info) -> Vec<u8> {
    let mut res = Vec::new();
    // Empty first entry, as every .res file starts.
    res.extend_from_slice(&[
        0, 0, 0, 0, 0x20, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0,
    ]);
    res.extend_from_slice(&[0u8; 16]);

    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = vec![0, 0, 1, 0];
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for i in 0..count {
        let e = &ico[6 + i * 16..6 + (i + 1) * 16];
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let id = (i + 1) as u16;
        entry(&mut res, 3, id, &ico[off..off + size]);
        group.extend_from_slice(&e[0..8]); // width, height, colours, reserved, planes, bits
        group.extend_from_slice(&(size as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, 14, 1, &group);
    entry(&mut res, 16, 1, &version_resource(info));
    res
}

/// Writes the resource file into `OUT_DIR` and tells cargo to link it into the program.
pub fn link(ico_path: &Path, info: &Info) {
    let target_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    if !target_msvc {
        return;
    }
    let ico = std::fs::read(ico_path).expect("cannot read the icon file");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("vicetunes.res");
    std::fs::write(&out, build(&ico, info)).expect("cannot write the resource file");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

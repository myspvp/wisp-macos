//! Puts src/wisp.ico and the version details into the program file. The .res format is written by hand to avoid a build dependency.
use std::{env, fs, path::Path};

const ICON: u16 = 3;
const ICON_GROUP: u16 = 14;
const VERSION: u16 = 16;

fn entry(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    for n in [data.len() as u32, 32] {
        out.extend(n.to_le_bytes());
    }
    for n in [0xFFFF, kind, 0xFFFF, name, 0, 0, 0x1030, 0x0409, 0, 0, 0, 0] {
        out.extend(u16::to_le_bytes(n));
    }
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// One block of the version resource: lengths, name, value, then the blocks inside it, each on a 4-byte edge.
fn block(key: &str, text: bool, value: &[u8], inner: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 6];
    out.extend(wide(key));
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(value);
    for b in inner {
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend(b);
    }
    // A text value is counted in characters, any other in bytes.
    let head = [out.len(), if text { value.len() / 2 } else { value.len() }, text as usize];
    for (i, n) in head.into_iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&(n as u16).to_le_bytes());
    }
    out
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// What Windows shows under the file's properties: who made it, what it is, which version.
fn version_info(version: &str) -> Vec<u8> {
    let mut n = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let mut next = || n.next().unwrap_or(0);
    let (high, low) = ((next() << 16) | next(), next() << 16);
    // signature, format, file version, product version, flag mask, flags, system (Windows), kind (program), ...
    let fixed: Vec<u8> = [0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 1, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "myspvp"),
        ("FileDescription", "Wisp"),
        ("FileVersion", version),
        ("InternalName", "wisp"),
        ("OriginalFilename", "wisp.exe"),
        ("ProductName", "Wisp"),
        ("ProductVersion", version),
    ]
    .iter()
    .map(|(key, value)| block(key, true, &wide(value), &[]))
    .collect();
    let english = [0x09, 0x04, 0xB0, 0x04]; // US English, Unicode: the same as "040904B0"
    block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            block("StringFileInfo", true, &[], &[block("040904B0", true, &[], &strings)]),
            block("VarFileInfo", true, &[], &[block("Translation", false, &english, &[])]),
        ],
    )
}

fn main() {
    println!("cargo:rerun-if-changed=src/wisp.ico");
    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return; // the icon resource is a Windows thing; mac/kur.command makes the Mac one
    }
    let ico = fs::read("src/wisp.ico").expect("src/wisp.ico");
    let word = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
    let long = |i: usize| word(i) as usize | (word(i + 2) as usize) << 16;
    // A .res file starts with an empty entry.
    let mut res = vec![0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0];
    res.resize(32, 0);
    let mut group = ico[..6].to_vec();
    for i in 0..word(4) {
        let at = 6 + 16 * i as usize;
        let (len, start) = (long(at + 8), long(at + 12));
        entry(&mut res, ICON, i + 1, &ico[start..start + len]);
        group.extend(&ico[at..at + 12]);
        group.extend((i + 1).to_le_bytes());
    }
    entry(&mut res, ICON_GROUP, 1, &group);
    entry(&mut res, VERSION, 1, &version_info(&env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION")));
    let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    fs::write(&out, res).expect("icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
    // Libraries the program needs are taken from Windows only, never from a file lying next to it (often Downloads).
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}

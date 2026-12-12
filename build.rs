//! Puts src/wisp.ico into the program file. The .res format is written by hand to avoid a build dependency.
use std::{env, fs, path::Path};

const ICON: u16 = 3;
const ICON_GROUP: u16 = 14;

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
    let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    fs::write(&out, res).expect("icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

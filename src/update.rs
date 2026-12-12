//! Updates: at start, asks the release page for a newer version, checks its signature and swaps the program file.
//! The new one runs from the next start. tools/release.ps1 makes what is published.

use std::fs;
use std::path::Path;

use serde_json::Value;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptDestroyKey,
    BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
};

// "https://github.com/OWNER/REPOSITORY/releases/latest/download"; empty = no updates.
const RELEASES: &str = "https://github.com/myspvp/wisp-windows/releases/latest/download";
const KEY: &[u8] = include_bytes!("update.pub"); // the public half; the signing half never leaves the author's computer

pub fn start() {
    let Ok(exe) = std::env::current_exe() else { return };
    std::thread::spawn(move || {
        let (old, new) = (exe.with_extension("exe.old"), exe.with_extension("exe.new"));
        let _ = fs::remove_file(&old); // left by the last update
        let _ = fs::remove_file(&new); // left by one that was cut off
        if !RELEASES.is_empty() {
            update(&exe, &old, &new);
        }
    });
}

fn update(exe: &Path, old: &Path, new: &Path) -> Option<()> {
    let info: Value = serde_json::from_slice(&crate::ext::fetch(None, &format!("{RELEASES}/update.json"), &[]).ok()?).ok()?;
    let version = info["version"].as_str()?;
    if !newer(version, env!("CARGO_PKG_VERSION")) {
        return None;
    }
    // Downloaded by name from inside the folder, so letters outside ASCII in its path do not matter.
    crate::ext::fetch(exe.parent(), &format!("{RELEASES}/wisp.exe"), &["-o", new.file_name()?.to_str()?]).ok()?;
    let program = fs::read(new).ok()?;
    if !signed(KEY, version, &program, &from_hex(info["sig"].as_str()?)?) {
        let _ = fs::remove_file(new);
        return None;
    }
    // A running program can be renamed, not overwritten.
    fs::rename(exe, old).ok()?;
    if fs::rename(new, exe).is_err() {
        let _ = fs::rename(old, exe);
    }
    Some(())
}

fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.parse().unwrap_or(0)).collect::<Vec<u32>>();
    parts(a) > parts(b)
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

/// The signature covers the version too, so an old signed program cannot be passed off as a new one.
fn signed(key: &[u8], version: &str, program: &[u8], signature: &[u8]) -> bool {
    let message = [version.as_bytes(), b"\n", program].concat();
    let mut hash = [0u8; 32];
    let mut handle = BCRYPT_KEY_HANDLE::default();
    // SAFETY: every buffer is passed with its own length; the key is destroyed once.
    unsafe {
        if BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &message, &mut hash).is_err()
            || BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut handle, key, 0).is_err()
        {
            return false;
        }
        let good = BCryptVerifySignature(handle, None, &hash, signature, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(handle);
        good
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_signatures() {
        assert!(newer("0.2.0", "0.1.0") && newer("0.10.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("0.0.9", "0.1.0") && !newer("x", "0.1.0"));
        // Made once with a throwaway key: version "1.2.3", program "hello".
        let key = from_hex("454353312000000094de52567142d52b35badf0c0316917c5bdcbd270f7164c93b984ed7324b1f717c6bc2eecae73cbbba7513fc5bdf1f9fac100c89da42a62e6e856e6853333908").unwrap();
        let signature = from_hex("c2d6cec2e327c362280a633985c2f9b9bf0a52a0d7be7ce259ff444f7cc6f8c90efb2b7f9e0528a68d91f6ff15b91aefdce6426903c015064a287f0ef6c7532b").unwrap();
        assert!(signed(&key, "1.2.3", b"hello", &signature));
        assert!(!signed(&key, "1.2.4", b"hello", &signature));
        assert!(!signed(&key, "1.2.3", b"hellp", &signature));
        assert!(!signed(KEY, "1.2.3", b"hello", &signature));
        assert!(!signed(&key, "1.2.3", b"hello", &[]));
    }
}

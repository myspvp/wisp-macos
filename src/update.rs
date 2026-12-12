//! Updates: at start, asks the release page for a newer version, checks its signature and puts it in place.
//! Windows swaps the program file. There is no ready program for the Mac, so it gets the source and builds it.
//! The new one runs from the next start. tools/release.ps1 makes what is published.

use std::fs;
#[cfg(windows)]
use std::path::Path;

use serde_json::Value;
#[cfg(windows)]
use windows::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptDestroyKey,
    BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
};

// "https://github.com/OWNER/REPOSITORY/releases/latest/download"; empty = no updates.
#[cfg(windows)]
const RELEASES: &str = "https://github.com/myspvp/wisp-windows/releases/latest/download";
#[cfg(target_os = "macos")]
const RELEASES: &str = "https://github.com/myspvp/wisp-macos/releases/latest/download"; // one repository per system
const KEY: &[u8] = include_bytes!("update.pub"); // the public half; the signing half never leaves the author's computer

pub fn start() {
    std::thread::spawn(|| {
        let Ok(exe) = std::env::current_exe() else { return };
        #[cfg(windows)]
        {
            let (old, new) = (exe.with_extension("exe.old"), exe.with_extension("exe.new"));
            let _ = fs::remove_file(&old); // left by the last update
            let _ = fs::remove_file(&new); // left by one that was cut off
            update(&exe, &old, &new);
        }
        #[cfg(target_os = "macos")]
        update(&exe);
    });
}

/// The newer version the release page describes in `file`, and the signature of what goes with it.
fn offered(file: &str) -> Option<(String, Vec<u8>)> {
    if RELEASES.is_empty() {
        return None;
    }
    let info: Value = serde_json::from_slice(&crate::ext::fetch(None, &format!("{RELEASES}/{file}"), &[]).ok()?).ok()?;
    let version = info["version"].as_str()?;
    newer(version, env!("CARGO_PKG_VERSION")).then_some(())?;
    Some((version.to_string(), from_hex(info["sig"].as_str()?)?))
}

/// Builds the new version from its signed source and puts the program into this Wisp.app.
/// shortcut: a build that fails is tried again at every start; remember the version if that ever happens.
#[cfg(target_os = "macos")]
fn update(exe: &std::path::Path) -> Option<()> {
    use std::process::Command;

    // Only a program inside an app bundle is replaced: Wisp.app/Contents/MacOS/wisp.
    let app = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app"))?;
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    let (version, signature) = offered("update-mac.json")?;
    let dir = home.join("Library/Caches/Wisp/update");
    let source = dir.join("wisp-mac");
    let _ = fs::remove_dir_all(&source);
    fs::create_dir_all(&dir).ok()?;
    crate::ext::fetch(Some(&dir), &format!("{RELEASES}/wisp-mac.zip"), &["-o", "wisp-mac.zip"]).ok()?;
    if !signed(KEY, &version, &fs::read(dir.join("wisp-mac.zip")).ok()?, &signature) {
        return None;
    }
    let run = |command: &mut Command| command.status().ok().filter(|s| s.success()).map(drop);
    run(Command::new("/usr/bin/unzip").args(["-q", "wisp-mac.zip"]).current_dir(&dir))?;
    // Source of another version would be built again at every start.
    fs::read_to_string(source.join("Cargo.toml")).ok()?.contains(&format!("version = \"{version}\"")).then_some(())?;
    // At low priority: a build takes every core for a while. The build folder is kept, so the next one is quick.
    // An app opened from the Finder is given a bare PATH: look where rustup or Homebrew put cargo.
    let path = format!("{}/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", home.display());
    run(Command::new("/usr/bin/nice")
        .args(["-n", "15", "cargo", "build", "--release", "--locked"])
        .env("PATH", path)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .current_dir(&source))?;
    // Copied beside the running program, then renamed over it: a running program may be replaced that way.
    let next = exe.with_extension("new");
    fs::copy(dir.join("target/release/wisp"), &next).ok()?;
    fs::rename(&next, exe).ok()?;
    for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
        let _ = run(Command::new("/usr/bin/plutil").args(["-replace", key, "-string", &version]).arg(app.join("Contents/Info.plist")));
    }
    run(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(app))
}

#[cfg(windows)]
fn update(exe: &Path, old: &Path, new: &Path) -> Option<()> {
    let (version, signature) = offered("update.json")?;
    // Downloaded by name from inside the folder, so letters outside ASCII in its path do not matter.
    crate::ext::fetch(exe.parent(), &format!("{RELEASES}/wisp.exe"), &["-o", new.file_name()?.to_str()?]).ok()?;
    let program = fs::read(new).ok()?;
    if !signed(KEY, &version, &program, &signature) {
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

/// Apple wants the two numbers of a signature wrapped as DER; Windows signs them bare, side by side.
#[cfg(any(target_os = "macos", test))]
fn der(signature: &[u8]) -> Option<Vec<u8>> {
    if signature.len() != 64 {
        return None;
    }
    let mut body = Vec::new();
    for number in signature.chunks(32) {
        let digits = &number[number.iter().position(|&b| b != 0).unwrap_or(31)..];
        let sign = digits[0] >= 0x80; // a leading zero keeps the number positive
        body.extend([2, digits.len() as u8 + sign as u8]);
        if sign {
            body.push(0);
        }
        body.extend_from_slice(digits);
    }
    Some([&[0x30, body.len() as u8][..], &body].concat())
}

/// The signature covers the version too, so an old signed program cannot be passed off as a new one.
/// Anything that goes wrong counts as a bad signature.
#[cfg(target_os = "macos")]
fn signed(key: &[u8], version: &str, file: &[u8], signature: &[u8]) -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSData, NSDictionary, NSNumber, NSString};

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecAttrKeyType: &'static NSString;
        static kSecAttrKeyTypeECSECPrimeRandom: &'static NSString;
        static kSecAttrKeyClass: &'static NSString;
        static kSecAttrKeyClassPublic: &'static NSString;
        static kSecAttrKeySizeInBits: &'static NSString;
        static kSecKeyAlgorithmECDSASignatureMessageX962SHA256: &'static NSString;
        fn SecKeyCreateWithData(data: *const NSData, attributes: *const AnyObject, error: *mut *mut AnyObject) -> *mut AnyObject;
        fn SecKeyVerifySignature(key: *const AnyObject, algorithm: &NSString, message: *const NSData, signature: *const NSData, error: *mut *mut AnyObject) -> u8;
    }
    // update.pub is Windows' form of the key, "ECS1", a length, then X and Y; Apple wants 4, X, Y.
    let Some(xy) = key.strip_prefix(b"ECS1\x20\0\0\0").filter(|xy| xy.len() == 64) else { return false };
    let Some(signature) = der(signature) else { return false };
    let point = NSData::with_bytes(&[&[4][..], xy].concat());
    let message = NSData::with_bytes(&[version.as_bytes(), b"\n", file].concat());
    let signature = NSData::with_bytes(&signature);
    let bits = NSNumber::new_isize(256);
    // SAFETY: the constants are the system's own strings; a made key is handed over to us (Retained releases it).
    unsafe {
        let attributes: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[kSecAttrKeyType, kSecAttrKeyClass, kSecAttrKeySizeInBits],
            &[kSecAttrKeyTypeECSECPrimeRandom.as_ref(), kSecAttrKeyClassPublic.as_ref(), bits.as_ref()],
        );
        let made = SecKeyCreateWithData(Retained::as_ptr(&point), Retained::as_ptr(&attributes).cast(), std::ptr::null_mut());
        let Some(public) = Retained::from_raw(made) else { return false };
        SecKeyVerifySignature(Retained::as_ptr(&public), kSecKeyAlgorithmECDSASignatureMessageX962SHA256, Retained::as_ptr(&message), Retained::as_ptr(&signature), std::ptr::null_mut()) != 0
    }
}

#[cfg(windows)]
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
    fn signature_as_der() {
        let mut bare = [0u8; 64];
        bare[0] = 0x80; // the first number has its high bit set
        bare[63] = 5; // the second is nearly all leading zeros
        let out = der(&bare).unwrap();
        assert_eq!(out[..5], [0x30, 38, 2, 33, 0]);
        assert_eq!((out[5], &out[out.len() - 3..]), (0x80, &[2, 1, 5][..]));
        assert_eq!(out.len(), out[1] as usize + 2);
        assert!(der(&bare[..63]).is_none());
    }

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

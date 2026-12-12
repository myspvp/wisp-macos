//! Looking a downloaded file up on virus scanning sites by its fingerprint (SHA-256). The file itself is never sent.

use std::fs::File;
use std::io::Read;
use std::path::Path;

#[cfg(windows)]
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
};

/// The site's page for a fingerprint; None for a site that is not in the list.
pub fn page(site: &str, sha256: &str) -> Option<String> {
    Some(match site {
        "VirusTotal" => format!("https://www.virustotal.com/gui/file/{sha256}"),
        "Hybrid Analysis" => format!("https://hybrid-analysis.com/sample/{sha256}"),
        "MetaDefender" => format!("https://metadefender.com/results/hash/{sha256}"),
        "Kaspersky" => format!("https://opentip.kaspersky.com/{sha256}/"),
        _ => return None,
    })
}

/// Read piece by piece, so a large download does not have to fit in memory.
#[cfg(target_os = "macos")]
pub fn sha256(path: &Path) -> Option<String> {
    // CommonCrypto, part of the system library.
    #[repr(C)]
    struct Context {
        count: [u32; 2],
        hash: [u32; 8],
        buffer: [u32; 16],
    }
    unsafe extern "C" {
        fn CC_SHA256_Init(context: *mut Context) -> i32;
        fn CC_SHA256_Update(context: *mut Context, data: *const u8, len: u32) -> i32;
        fn CC_SHA256_Final(out: *mut u8, context: *mut Context) -> i32;
    }
    let mut file = File::open(path).ok()?;
    let mut piece = vec![0u8; 1 << 20];
    let mut context = Context { count: [0; 2], hash: [0; 8], buffer: [0; 16] };
    let mut out = [0u8; 32];
    // SAFETY: buffers are passed with their lengths; the context has the size CommonCrypto declares.
    unsafe {
        CC_SHA256_Init(&mut context);
        loop {
            match file.read(&mut piece) {
                Ok(0) => break,
                Ok(n) => CC_SHA256_Update(&mut context, piece.as_ptr(), n as u32),
                Err(_) => return None,
            };
        }
        CC_SHA256_Final(out.as_mut_ptr(), &mut context);
    }
    Some(out.iter().map(|b| format!("{b:02x}")).collect())
}

/// Read piece by piece, so a large download does not have to fit in memory.
#[cfg(windows)]
pub fn sha256(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut piece = vec![0u8; 1 << 20];
    let mut hash = BCRYPT_HASH_HANDLE::default();
    let mut out = [0u8; 32];
    // SAFETY: buffers are passed with their lengths; the hash is destroyed once.
    unsafe {
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut hash, None, None, 0).ok().ok()?;
        let done = loop {
            match file.read(&mut piece) {
                Ok(0) => break BCryptFinishHash(hash, &mut out, 0).is_ok(),
                Ok(n) if BCryptHashData(hash, &piece[..n], 0).is_ok() => {}
                _ => break false,
            }
        };
        let _ = BCryptDestroyHash(hash);
        done.then(|| out.iter().map(|b| format!("{b:02x}")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_and_pages() {
        let path = std::env::temp_dir().join(format!("wisp-scan-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        // The published SHA-256 of "abc".
        assert_eq!(sha256(&path).as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let _ = std::fs::remove_file(&path);
        assert!(sha256(&path).is_none());
        assert!(page("VirusTotal", "ab").is_some_and(|u| u.ends_with("/file/ab")));
        assert!(page("other", "ab").is_none());
    }
}

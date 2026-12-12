//! Extensions: searching the Chrome Web Store, getting a package, remembering what was added.
//! The engine only loads unpacked folders, so the package is fetched and unpacked here with Windows' own curl and tar.

use std::fs;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
#[cfg(windows)]
use std::process::Command;

use serde_json::{Value, json};

/// Extensions are Chrome's; WebKit cannot load them.
#[cfg(target_os = "macos")]
fn tool(_name: &str, _dir: Option<&Path>, _args: &[&str]) -> Result<Vec<u8>, String> {
    Err("Mac'te eklenti yok".into())
}

/// Runs a tool that ships with Windows, without a console window; gives what it printed.
#[cfg(windows)]
fn tool(name: &str, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut command = Command::new(Path::new(&root).join("System32").join(name));
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let out = command.args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

pub fn fetch(dir: Option<&Path>, url: &str, to: &[&str]) -> Result<Vec<u8>, String> {
    let agent = format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36", version());
    let mut args = vec!["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--max-time", "90", "--max-filesize", "200000000", "-A", &agent];
    args.extend(to);
    args.push(url);
    tool("curl.exe", dir, &args)
}

fn version() -> String {
    wry::webview_version().unwrap_or_else(|_| "150.0.0.0".into())
}

/// A store id: 32 letters from a to p. Nothing else may become part of an address or a folder name.
pub fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// `query` must already be encoded for an address.
pub fn search(query: &str) -> Option<Vec<Value>> {
    let page = fetch(None, &format!("https://chromewebstore.google.com/search/{query}?hl=tr"), &[]).ok()?;
    results(&String::from_utf8_lossy(&page))
}

// shortcut: reads the data block inside the store's own page (Google has no search API); a redesign breaks search.
fn results(page: &str) -> Option<Vec<Value>> {
    let block = &page[page.find("AF_initDataCallback({key: 'ds:1'")?..];
    let block = &block[block.find("data:")? + 5..];
    let data: Value = serde_json::from_str(&block[..block.find(", sideChannel:")?]).ok()?;
    let mut found = Vec::new();
    walk(&data, &mut found);
    Some(found)
}

// An entry is a list: [id, icon, name, rating, ratings, banner, description, ...].
fn walk(v: &Value, found: &mut Vec<Value>) {
    let Some(list) = v.as_array() else { return };
    if let [id, icon, name, rating, votes, _, about, ..] = list.as_slice()
        && let (Some(id), Some(name), Some(about)) = (id.as_str().filter(|id| is_id(id)), name.as_str(), about.as_str())
    {
        if !found.iter().any(|f| f["id"] == id) {
            found.push(json!({ "id": id, "icon": icon, "name": name, "about": about, "rating": rating, "votes": votes }));
        }
        return;
    }
    for x in list {
        walk(x, found);
    }
}

/// The zip inside a CRX3 package: "Cr24", version, header length, header, zip.
fn zip_part(crx: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| Some(u32::from_le_bytes(crx.get(at..at + 4)?.try_into().ok()?));
    if crx.get(..4)? != b"Cr24" || word(4)? != 3 {
        return None;
    }
    crx.get(12 + word(8)? as usize..)
}

/// Fetches and unpacks one extension into `dir`/`id`; gives its settings page ("" if it has none).
pub fn install(dir: &Path, id: &str) -> Result<String, String> {
    let text = |e: std::io::Error| e.to_string();
    let target = dir.join(id);
    let _ = fs::remove_dir_all(&target); // left from an attempt that failed
    fs::create_dir_all(&target).map_err(text)?;
    let url = format!("https://clients2.google.com/service/update2/crx?response=redirect&prodversion={}&acceptformat=crx3&x=id%3D{id}%26uc", version());
    let pack = format!("{id}.zip");
    fetch(Some(dir), &url, &["-o", &pack])?;
    let data = fs::read(dir.join(&pack)).map_err(text)?;
    fs::write(dir.join(&pack), zip_part(&data).ok_or("Paket okunamadı")?).map_err(text)?;
    // tar refuses entries that would leave the folder.
    let unpacked = tool("tar.exe", Some(&target), &["-xf", &format!("..\\{pack}")]);
    let _ = fs::remove_file(dir.join(&pack));
    unpacked?;
    // The store adds "_metadata", and the engine refuses to load a folder that has it.
    let _ = fs::remove_dir_all(target.join("_metadata"));
    let manifest: Value = fs::read(target.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    quit_with_the_window(dir);
    Ok(settings_page(&manifest))
}

/// An extension with the "background" permission keeps the engine running after the window is closed, holding its
/// memory and refusing a newer version. The extension works the same without it, so it is taken out.
pub fn quit_with_the_window(dir: &Path) {
    for folder in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = folder.path().join("manifest.json");
        if let Some(text) = fs::read(&file).ok().and_then(|b| without_background(&b)) {
            let _ = fs::write(file, text);
        }
    }
}

/// The manifest rewritten without that permission; None if there is nothing to take out.
fn without_background(manifest: &[u8]) -> Option<String> {
    let mut m: Value = serde_json::from_slice(manifest.strip_prefix(b"\xef\xbb\xbf").unwrap_or(manifest)).ok()?;
    let mut changed = false;
    for key in ["permissions", "optional_permissions"] {
        if let Some(list) = m.get_mut(key).and_then(Value::as_array_mut) {
            let before = list.len();
            list.retain(|p| p != "background");
            changed |= list.len() != before;
        }
    }
    changed.then(|| m.to_string())
}

fn settings_page(manifest: &Value) -> String {
    ["/options_ui/page", "/options_page", "/action/default_popup", "/browser_action/default_popup"]
        .iter()
        .find_map(|key| manifest.pointer(key)?.as_str())
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_string()
}

/// What was added: {ext: the engine's id, store, name, icon, page}.
pub fn load(dir: &Path) -> Vec<Value> {
    fs::read(dir.join("list.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(dir: &Path, list: &[Value]) {
    let _ = fs::write(dir.join("list.json"), json!(list).to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_packages_and_results() {
        let id = "ddkjiahejlhfcafbddmgiahcphecmpfh";
        assert!(is_id(id));
        assert!(!is_id("..\\..\\windows") && !is_id(&id.replace('d', "z")));

        let mut crx = b"Cr24\x03\0\0\0\x02\0\0\0hdPK".to_vec();
        assert_eq!(zip_part(&crx), Some(&b"PK"[..]));
        crx[8] = 200; // a header longer than the file
        assert_eq!(zip_part(&crx), None);
        assert_eq!(zip_part(b"PK\x03\x04"), None);

        let page = format!(r#"x AF_initDataCallback({{key: 'ds:1', hash: '2', data:[[["{id}","i","Ad",4.5,9,"b","Açıklama"]]], sideChannel: {{}}}});"#);
        let found = results(&page).unwrap();
        assert_eq!((found.len(), found[0]["name"].as_str()), (1, Some("Ad")));
        assert!(results("<html>").is_none());

        assert_eq!(settings_page(&json!({ "action": { "default_popup": "/p.html" } })), "p.html");
        assert_eq!(settings_page(&json!({})), "");

        let out = without_background(b"\xef\xbb\xbf{\"name\":\"a\",\"permissions\":[\"background\",\"tabs\"]}").unwrap();
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!({ "name": "a", "permissions": ["tabs"] }));
        assert!(without_background(out.as_bytes()).is_none() && without_background(b"{}").is_none());
    }
}

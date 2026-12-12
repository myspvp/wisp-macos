# Wisp for macOS

A small web browser written in Rust that tries to stay light on memory. Tabs and the address bar sit at the bottom. The interface is in Turkish.

**This version has not been run on a real Mac yet.** It passes a compile check made on Windows, so expect problems, and please report them.

The Windows version is at [wisp-windows](https://github.com/myspvp/wisp-windows).

## Install

[**Download `wisp-mac.zip`**](https://github.com/myspvp/wisp-macos/releases/latest/download/wisp-mac.zip). It holds the source code and a script that builds the app on your Mac. You need an internet connection and a few GB of free space.

1. Open the zip.
2. Double-click `Wisp Kur.command`. It installs Apple's command line tools and Rust if they are missing, then builds `Wisp.app` next to itself.
3. If macOS says it cannot be opened, go to **System Settings > Privacy & Security** and choose **Open Anyway** at the bottom. If that does not work, open Terminal, type `bash`, add a space, drag the file into the window and press Enter.
4. If it had to install the command line tools, run the script again when they are ready.
5. Open `Wisp.app`.

A new version is downloaded and built in the background when Wisp starts, checked against the author's signature, and used from the next start.

## Features

- Tabs: drag to reorder, groups with a name and a colour, a private mode, sleeping idle tabs, a volume level for each tab.
- Bookmarks with folders, history, a new tab page with your own site shortcuts, import from other browsers.
- DuckDuckGo by default; Google and Bing are options.
- Ad and tracker blocker (about 87,000 domains from [StevenBlack/hosts](https://github.com/StevenBlack/hosts)), pop-up blocking, and WebKit's warning for fraudulent sites.
- Passwords are kept in the macOS Keychain. They are offered and filled only on https sites, never in private tabs.
- Look up a downloaded file on virus-checking sites. Only its SHA-256 fingerprint is used; the file is never uploaded.
- No telemetry of its own.

## Differences from the Windows version

- No Chrome extensions.
- No list of per-site permissions.
- Memory per tab relies on a part of WebKit that Apple does not document, so it may show nothing. The total leaves out WebKit's shared processes, so it reads lower than the real use.

## How it works

Pages are drawn by WebKit, the engine that comes with macOS (the one Safari uses). Wisp is a small Rust program around it ([tao](https://github.com/tauri-apps/tao) and [wry](https://github.com/tauri-apps/wry)) with one plain HTML page for the interface. Ads that are never loaded take no memory.

## Memory

Not measured on a Mac. The comparison with Brave in the [Windows README](https://github.com/myspvp/wisp-windows#memory-compared-with-brave) was made on Windows with a different engine and says nothing about macOS.

## Third-party material

See [THIRD-PARTY.md](THIRD-PARTY.md).

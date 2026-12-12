#![windows_subsystem = "windows"]

mod adblock;
mod ext;
mod import;
#[cfg_attr(target_os = "macos", path = "mac.rs")]
mod platform;
#[cfg(target_os = "macos")]
mod passwords;
mod scan;
mod sound;
mod store;
mod update;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::fmt::Write;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{ResizeDirection, Window, WindowBuilder};
#[cfg(windows)]
use tao::window::Fullscreen;
use wry::{Rect, WebContext, WebView, WebViewBuilder};

use platform::Guard;
use store::{Bookmark, SavedGroup, Settings, Store, host};

const BAR_H: f64 = 100.0; // the bottom bar with its margin, same as BAR in ui.html
const TOP_H: f64 = 36.0; // our title strip, same as TOP in ui.html
const WEIGH_EVERY: Duration = Duration::from_secs(3);

enum Msg {
    Ui(String),
    Url(u32, String),
    Title(u32, String),
    Popup(u32, String, platform::Popup),
    Closed(u32), // the page closed its own window
    Loaded(u32),
    Icon(u32, String),
    PageFocused,
    #[cfg(windows)]
    Fullscreen(u32, bool), // a video asked for the whole screen, or left it
    Weights(Vec<platform::Renderer>, u64),
    Downloaded(String, String),
    Script(String), // for the toolbar page, from a callback that cannot reach it
    Page(String),   // posted by a web page; acted on only with the new tab page's key
    Unpacked { id: String, name: String, icon: String, page: Result<String, String> },
    Scanned { sha256: Option<String>, sites: Vec<String> },
}

struct Tab {
    id: u32,
    url: String,
    title: String,
    icon: String,
    volume: u8, // 0..=100, not saved
    recorded: String, // last address written to history
    private: bool,
    opener: Option<u32>, // the tab whose page opened this one
    group: Option<u32>,
    view: Option<WebView>,
    // A new view draws outside the window first and moves in once painted; until then the old page stays.
    loaded: bool,
    ready_at: Option<Instant>,
    last_active: Instant,
}

impl Tab {
    fn new(id: u32, url: String, private: bool) -> Tab {
        Tab { id, url, title: String::new(), icon: String::new(), volume: 100, recorded: String::new(), private, opener: None, group: None, view: None, loaded: false, ready_at: None, last_active: Instant::now() }
    }
}

struct Group {
    id: u32,
    name: String,
    color: String,
    private: bool, // made in private mode: shown only there, never written down
}

/// What every content webview needs. A copy is handed to whatever has to make views later.
#[derive(Clone)]
struct Engine {
    window: Rc<Window>,
    proxy: EventLoopProxy<Msg>,
    ctx: Rc<RefCell<WebContext>>,
    guard: Guard,
    ask_download: Rc<Cell<bool>>,
    safe_browsing: Rc<Cell<bool>>,
}

/// Tabs and groups are numbered from one row.
fn new_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// True for the addresses a page may open a window at.
fn may_open(url: &str) -> bool {
    url.is_empty() || ["http", "chrome-extension://", "about:", "blob:"].iter().any(|p| url.starts_with(p))
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn search_prefix(engine: &str) -> &'static str {
    match engine {
        "google" => "https://www.google.com/search?q=",
        "bing" => "https://www.bing.com/search?q=",
        _ => "https://duckduckgo.com/?q=",
    }
}

fn normalize(text: &str, engine: &str) -> String {
    let t = text.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else if t.contains('.') && !t.contains(' ') {
        format!("https://{t}")
    } else {
        format!("{}{}", search_prefix(engine), encode(t))
    }
}

// The address bar shows the searched words instead of the results URL.
fn search_query(url: &str) -> Option<String> {
    // Results pages may put other parameters before q=.
    let params = ["duckduckgo", "google", "bing"].iter().find_map(|e| url.strip_prefix(search_prefix(e).strip_suffix("q=")?))?;
    decode(params.split('&').find_map(|p| p.strip_prefix("q="))?)
}

/// The text of an address part: %XX and + taken back.
fn decode(part: &str) -> Option<String> {
    let b = part.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// The engine reports the new tab page's address as empty once it has loaded.
fn is_new_tab(url: &str) -> bool {
    url.is_empty() || url.starts_with("data:")
}

/// Secret of this run, written into the new tab page: a web page cannot read it, so cannot change the boxes.
fn page_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| (0..2).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect())
}

// New tab page: clock, date and the first bookmarks. The address bar shows nothing for it.
fn new_tab_url(store: &Store, private: bool) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let tiles: String = store
        .tiles()
        .iter()
        .map(|b| {
            let icon = if b.icon.is_empty() { String::new() } else { format!("<img src=\"{}\" alt=\"\" onerror=\"this.remove()\">", esc(&b.icon)) };
            format!("<a href=\"{0}\" data-url=\"{0}\">{icon}<span>{1}</span><b class=x title=Kaldır>×</b></a>", esc(&b.url), esc(&b.name))
        })
        .collect();
    let label = if private { concat!("<div class=p>", include_str!("incognito.svg"), "Gizli Mod</div>") } else { "" };
    let mut extra = format!("<style>html,body{{background:{}}}", store.settings.bg_color);
    if !store.background.is_empty() {
        // Shadow keeps the date readable on a bright picture.
        let _ = write!(extra, "html{{background:url({}) center/cover no-repeat}}body{{background:transparent;text-shadow:0 1px 8px #000}}#date{{color:#e2e2ec}}", store.background);
    }
    if !store.settings.animations {
        extra.push_str("*{transition:none!important}");
    }
    extra.push_str("</style>");
    let html = include_str!("newtab.html").replace("{{KEY}}", page_key()).replace("{{LABEL}}", label).replace("{{TILES}}", &tiles) + &extra;
    format!("data:text/html;charset=utf-8,{}", encode(&html))
}

/// What the title strip and the bottom bar take from the window: nothing while a video fills the screen.
fn edges(window: &Window) -> (f64, f64) {
    // Windows only: the Mac window can be full screen with its bars on.
    if cfg!(windows) && window.fullscreen().is_some() { (0.0, 0.0) } else { (TOP_H, BAR_H) }
}

fn content_bounds(window: &Window) -> Rect {
    let s = window.inner_size().to_logical::<f64>(window.scale_factor());
    let (top, bar) = edges(window);
    Rect {
        position: LogicalPosition::new(0.0, top).into(),
        size: LogicalSize::new(s.width, (s.height - top - bar).max(1.0)).into(),
    }
}

/// Same size as the page area but outside the window, so it can paint unseen.
fn parked_bounds(window: &Window) -> Rect {
    let s = window.inner_size().to_logical::<f64>(window.scale_factor());
    let (top, bar) = edges(window);
    Rect {
        position: LogicalPosition::new(s.width + 100.0, top).into(),
        size: LogicalSize::new(s.width, (s.height - top - bar).max(1.0)).into(),
    }
}

/// `url` is loaded, unless the view is for a window `opener` asked for: the engine loads that one itself.
fn make_view(e: &Engine, id: u32, url: &str, private: bool, zoom: u64, opener: Option<&platform::Opener>) -> WebView {
    let (title, done) = (e.proxy.clone(), e.proxy.clone());
    let (ask, hwnd) = (e.ask_download.clone(), platform::handle(&e.window));
    let (message, load) = (e.proxy.clone(), e.proxy.clone());
    let bounds = content_bounds(&e.window);
    let mut ctx = e.ctx.borrow_mut();
    let builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_initialization_script(include_str!("ddg.js"))
        .with_initialization_script_for_main_only(include_str!("volume.js"), false)
        .with_incognito(private)
        .with_visible(false)
        .with_bounds(bounds)
        .with_document_title_changed_handler(move |t| {
            let _ = title.send_event(Msg::Title(id, t));
        })
        // Recorded here, not on completion: a small file can finish while the question is still open.
        .with_download_started_handler(move |url, path| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let short: String = url.chars().take(200).collect();
            let allow = !ask.get() || platform::confirm(hwnd, &format!("\"{name}\" indirilsin mi?\n\n{short}"));
            if allow && !private {
                let _ = done.send_event(Msg::Downloaded(path.to_string_lossy().into_owned(), url));
            }
            allow
        });
    let mut builder = platform::prepare(
        builder,
        private,
        opener,
        move |body| {
            let _ = message.send_event(Msg::Page(body));
        },
        move |u| {
            let _ = load.send_event(Msg::Url(id, u));
            let _ = load.send_event(Msg::Loaded(id));
        },
    );
    if opener.is_none() {
        builder = builder.with_url(url);
    }
    #[cfg(target_os = "macos")]
    {
        builder = popups(builder, e, id, private);
    }
    let view = builder.build_as_child(&e.window).expect("webview");
    let (pu, pp, pl) = (e.proxy.clone(), e.proxy.clone(), e.proxy.clone());
    let (pi, pf, pm, pc) = (e.proxy.clone(), e.proxy.clone(), e.proxy.clone(), e.proxy.clone());
    platform::hook(
        &view,
        &e.guard,
        private,
        move |u| {
            let _ = pu.send_event(Msg::Url(id, u));
        },
        move |u, popup| {
            let _ = pp.send_event(Msg::Popup(id, u, popup));
        },
        move || {
            let _ = pl.send_event(Msg::Loaded(id));
        },
        move |icon| {
            let _ = pi.send_event(Msg::Icon(id, icon));
        },
        move || {
            let _ = pf.send_event(Msg::PageFocused);
        },
        move |body| {
            let _ = pm.send_event(Msg::Page(body));
        },
        move || {
            let _ = pc.send_event(Msg::Closed(id));
        },
    );
    #[cfg(windows)]
    {
        let full = e.proxy.clone();
        platform::on_fullscreen(&view, move |on| {
            let _ = full.send_event(Msg::Fullscreen(id, on));
        });
    }
    platform::safe_browsing(&view, e.safe_browsing.get());
    let _ = view.zoom(zoom as f64 / 100.0);
    // Created hidden (it would flash at a default position), then shown outside the window.
    let _ = view.set_bounds(parked_bounds(&e.window));
    let _ = view.set_visible(true);
    view
}

/// WebKit wants the view of a new window at once, so it is made here and handed to the tabs afterwards.
#[cfg(target_os = "macos")]
fn popups<'a>(builder: WebViewBuilder<'a>, e: &Engine, from: u32, private: bool) -> WebViewBuilder<'a> {
    let e = e.clone();
    builder.with_new_window_req_handler(move |url, features| {
        if !may_open(&url) {
            return wry::NewWindowResponse::Deny;
        }
        let id = new_id();
        let view = make_view(&e, id, "", private, 100, Some(&features.opener.target_configuration));
        let popup = platform::Popup::new(id, view);
        let page = popup.page();
        let _ = e.proxy.send_event(Msg::Popup(from, url, popup));
        wry::NewWindowResponse::Create { webview: page }
    })
}

/// Cuts the toolbar page down to the title strip, the bottom bar and `drop`, the [x, y, width, height] of the open box.
fn shape(window: &Window, ui: &WebView, drop: Option<[f64; 4]>) {
    let scale = window.scale_factor();
    let size = window.inner_size();
    let px = |v: f64| (v * scale).round() as i32;
    let (top, bar) = edges(window);
    let drop = drop.filter(|_| top > 0.0); // a video over the whole screen hides an open box too
    platform::cut(ui, size.width as i32, size.height as i32, px(top), px(bar), drop.map(|r| r.map(px)));
}

/// The toolbar page covers the whole window and is cut to what it shows; pages sit between strip and bar.
fn layout(window: &Window, ui: &WebView, tabs: &[Tab], drop: Option<[f64; 4]>) {
    let s = window.inner_size().to_logical::<f64>(window.scale_factor());
    let _ = ui.set_bounds(Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(s.width, s.height).into() });
    for t in tabs {
        if let Some(v) = &t.view {
            let _ = v.set_bounds(if t.loaded { content_bounds(window) } else { parked_bounds(window) });
        }
    }
    shape(window, ui, drop);
}

/// The page scales its own sound (volume.js); zero also mutes the engine, which nothing can get past.
fn apply_volume(t: &Tab) {
    if let Some(v) = &t.view {
        platform::mute(v, t.volume == 0);
        let _ = v.evaluate_script(&format!("window.__weakVolume && __weakVolume({})", t.volume));
    }
}

struct App {
    engine: Engine,
    store: Store,
    tabs: Vec<Tab>,
    groups: Vec<Group>,
    active: u32,
    private: bool, // private mode: only private tabs and groups are shown
    other: u32,    // the tab shown when the mode was last left
    drop: Option<[f64; 4]>, // the open box next to a bar
    // When to give the shown page its white default back (it is dark while the page redraws).
    whiten_at: Option<Instant>,
    opening: bool,
    // Until then a page taking the focus is our own reload, not a click that should close the open panel.
    own_focus: Instant,
    ext_dir: PathBuf,
}

impl App {
    fn switch(&mut self, id: u32) {
        #[cfg(windows)]
        if id != self.active && self.engine.window.fullscreen().is_some() {
            if let Some(v) = self.current().and_then(|t| t.view.as_ref()) {
                let _ = v.evaluate_script("document.exitFullscreen()");
            }
            self.engine.window.set_fullscreen(None);
        }
        let zoom = self.store.settings.zoom;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) {
            t.last_active = Instant::now();
        }
        self.active = id;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            if t.view.is_none() {
                if is_new_tab(&t.url) {
                    t.url = new_tab_url(&self.store, t.private);
                }
                t.loaded = false;
                t.ready_at = None;
                t.view = Some(make_view(&self.engine, t.id, &t.url, t.private, zoom, None));
            }
        }
        self.show_active();
    }

    /// Shows the active tab's page and hides the rest. While it is still loading the old page stays.
    fn show_active(&mut self) {
        let Some(t) = self.tabs.iter().find(|t| t.id == self.active && t.loaded) else { return };
        if let Some(v) = &t.view {
            let _ = v.set_bounds(content_bounds(&self.engine.window));
            // A background page may have dropped its picture: redraw on dark, not white.
            platform::background(v, true);
            self.whiten_at = Some(Instant::now() + Duration::from_millis(400));
            let _ = v.set_visible(true);
            platform::memory_low(v, false);
        }
        for v in self.tabs.iter().filter(|t| t.id != self.active).filter_map(|t| t.view.as_ref()) {
            let _ = v.set_visible(false);
            platform::memory_low(v, true);
        }
    }


    fn open_tab(&mut self, url: Option<String>) {
        let url = url.unwrap_or_else(|| new_tab_url(&self.store, self.private));
        let id = new_id();
        self.tabs.push(Tab::new(id, url, self.private));
        self.switch(id);
    }

    /// The groups of last time, with their tabs asleep until clicked.
    fn restore_groups(&mut self) {
        for saved in self.store.groups() {
            let group = new_id();
            for t in saved.tabs {
                let id = new_id();
                let url = if t.url.is_empty() { new_tab_url(&self.store, false) } else { t.url.clone() };
                self.tabs.push(Tab { title: t.name, icon: t.icon, recorded: t.url, group: Some(group), ..Tab::new(id, url, false) });
            }
            self.groups.push(Group { id: group, name: saved.name, color: saved.color, private: false });
        }
    }

    /// Writes the groups and their tabs down, private ones left out.
    fn keep_groups(&mut self) {
        let saved: Vec<_> = self
            .groups
            .iter()
            .filter(|g| !g.private)
            .map(|g| {
                let tabs = self.tabs.iter().filter(|t| t.group == Some(g.id)).map(|t| {
                    let url = if is_new_tab(&t.url) { String::new() } else { t.url.clone() };
                    Bookmark { name: t.title.clone(), url, folder: String::new(), icon: t.icon.clone() }
                });
                SavedGroup { name: g.name.clone(), color: g.color.clone(), tabs: tabs.collect() }
            })
            .collect();
        self.store.save_groups(&saved);
    }

    /// Puts a tab before the tab `before` (0: at the end), in the group `group` (0: in none).
    fn move_tab(&mut self, id: u32, before: u32, group: u32) {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else { return };
        if before == id {
            return;
        }
        let mut tab = self.tabs.remove(from);
        tab.group = self.groups.iter().find(|g| g.id == group && g.private == tab.private).map(|g| g.id);
        let to = self.tabs.iter().position(|t| t.id == before).unwrap_or(self.tabs.len());
        self.tabs.insert(to, tab);
    }

    /// Private mode opens like a fresh browser; leaving it goes back to where the ordinary tabs were.
    /// The private tabs stay until the program is closed.
    fn set_private(&mut self, on: bool) {
        if on == self.private {
            return;
        }
        self.private = on;
        let back = std::mem::replace(&mut self.other, self.active);
        let mine = |t: &&Tab| t.private == on;
        let target = self.tabs.iter().find(|t| t.id == back && mine(t)).or_else(|| self.tabs.iter().rfind(|t| mine(t) && t.group.is_none()));
        match target.map(|t| t.id) {
            Some(id) => self.switch(id),
            None => self.open_tab(None),
        }
    }

    /// A tab for a window the page in tab `from` asked for.
    fn open_popup(&mut self, from: u32, url: String, popup: platform::Popup) {
        let Some(opener) = self.tabs.iter().find(|t| t.id == from) else { return };
        let Some(page) = &opener.view else { return };
        if opener.private != self.private {
            return; // a page of the mode that is not on screen
        }
        let (private, zoom) = (opener.private, self.store.settings.zoom);
        let engine = &self.engine;
        let (id, view) = popup.finish(page, &url, |with| {
            let id = new_id();
            (id, make_view(engine, id, "", private, zoom, Some(with)))
        });
        let _ = view.zoom(zoom as f64 / 100.0);
        let url = if url.is_empty() { "about:blank".into() } else { url };
        self.tabs.push(Tab { opener: Some(from), view: Some(view), loaded: true, ..Tab::new(id, url, private) });
        self.switch(id);
    }

    /// Closes a tab and, if it was the shown one, shows `then`, or a neighbour of its group, or the last loose tab.
    /// There is always a tab: closing the only one leaves an empty one.
    fn close(&mut self, id: u32, then: Option<u32>) {
        // The closed page stays on screen until the next one is shown, so there is no gap.
        let closed = self.tabs.iter().position(|t| t.id == id).map(|i| self.tabs.remove(i));
        if id == self.active {
            let private = self.private;
            let shown = || self.tabs.iter().filter(move |t| t.private == private);
            let group = closed.as_ref().and_then(|c| c.group);
            let next = then
                .and_then(|w| shown().find(|t| t.id == w))
                .or_else(|| group.and_then(|g| shown().rfind(|t| t.group == Some(g))))
                .or_else(|| shown().rfind(|t| t.group.is_none()));
            match next.map(|t| t.id) {
                Some(next) => self.switch(next),
                None => self.open_tab(None),
            }
        }
        drop(closed);
    }

    /// Redraws the open new tab pages, so a new background or box shows at once.
    fn refresh_new_tab(&mut self) {
        for t in self.tabs.iter_mut().filter(|t| is_new_tab(&t.url)) {
            t.url = new_tab_url(&self.store, t.private);
            if let Some(v) = &t.view {
                self.own_focus = Instant::now() + Duration::from_millis(800);
                let _ = v.load_url(&t.url);
            }
        }
    }

    fn apply_settings(&mut self) {
        let s: &Settings = &self.store.settings;
        self.engine.guard.block_popups.set(s.block_popups);
        self.engine.guard.block_permissions.set(s.block_permissions);
        self.engine.ask_download.set(s.ask_download);
        self.engine.guard.block_ads.set(s.block_ads);
        self.engine.safe_browsing.set(s.safe_browsing);
        for v in self.tabs.iter().filter_map(|t| t.view.as_ref()) {
            platform::safe_browsing(v, s.safe_browsing);
            #[cfg(target_os = "macos")]
            platform::refresh(v, &self.engine.guard);
            let _ = v.zoom(s.zoom as f64 / 100.0);
        }
    }

    fn current(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == self.active)
    }

    fn record(&mut self, id: u32) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id)
            && !t.private
            && t.url.starts_with("http")
            && t.recorded != t.url
            && !t.title.is_empty()
        {
            t.recorded = t.url.clone();
            self.store.add_visit(&t.url, &t.title);
        }
    }

    fn state(&self) -> serde_json::Value {
        let list: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.private == self.private)
            .map(|t| json!({ "id": t.id, "title": t.title, "icon": t.icon, "sleeping": t.view.is_none(), "private": t.private, "group": t.group.unwrap_or(0) }))
            .collect();
        let groups: Vec<_> = self.groups.iter().filter(|g| g.private == self.private).map(|g| json!({ "id": g.id, "name": g.name, "color": g.color })).collect();
        let real = self.current().map(|t| t.url.clone()).unwrap_or_default();
        let blank = is_new_tab(&real);
        let shown = if blank { String::new() } else { search_query(&real).unwrap_or_else(|| real.clone()) };
        json!({
            "tabs": list, "groups": groups, "active": self.active, "url": shown, "private": self.private,
            "volume": self.current().map_or(100, |t| t.volume),
            "saveable": !self.private && !blank,
            "bm": self.store.bookmarks.iter().find(|b| b.url == real).map(|b| json!({ "name": b.name, "folder": b.folder })),
            "bookmarks": self.store.bookmarks_json(),
            "settings": self.store.settings.to_json(),
        })
    }

    /// Megabytes per awake tab. A process drawing several tabs is split between them.
    fn weights(&self, renderers: &[platform::Renderer], total: u64) -> serde_json::Value {
        let tabs: serde_json::Map<String, serde_json::Value> = self
            .tabs
            .iter()
            .filter_map(|t| {
                let frame = platform::frame_id(t.view.as_ref()?);
                let bytes: u64 = renderers.iter().filter(|r| r.frames.contains(&frame)).map(|r| r.bytes / r.frames.len() as u64).sum();
                (bytes > 0).then(|| (t.id.to_string(), json!(bytes >> 20)))
            })
            .collect();
        json!({ "tabs": tabs, "total": total >> 20 })
    }

    /// The downloads list drawn by the toolbar webview, newest first.
    fn downloads(&self) -> serde_json::Value {
        let items: Vec<serde_json::Value> = self
            .store
            .downloads()
            .iter()
            .rev()
            .filter(|d| std::path::Path::new(&d.path).exists()) // unfinished or deleted files are not listed
            .map(|d| json!({ "title": PathBuf::from(&d.path).file_name().map(|n| n.to_string_lossy().into_owned()), "path": d.path, "url": d.url }))
            .collect();
        json!(items)
    }

    /// What İzler shows. Cookies and permissions come back later, each on its own.
    fn send_traces(&mut self, ui: &WebView) {
        let visits: Vec<_> = self.store.history().iter().rev().map(|v| json!([v.time, v.url, v.title])).collect();
        let _ = ui.evaluate_script(&format!("traces('visits', {})", json!(visits)));
        let proxy = self.engine.proxy.clone();
        platform::devtools(ui, "Network.getAllCookies", &json!({}), move |answer| {
            let all: serde_json::Value = serde_json::from_str(&answer).unwrap_or_default();
            let _ = proxy.send_event(Msg::Script(format!("traces('cookies', {})", all["cookies"])));
        });
        let proxy = self.engine.proxy.clone();
        platform::permissions(ui, move |list| {
            let _ = proxy.send_event(Msg::Script(format!("traces('perms', {})", json!(list))));
        });
    }

    /// WebKit does not report address changes inside a page, nor a load that failed: both are looked up.
    #[cfg(target_os = "macos")]
    fn sync_pages(&mut self) {
        for t in &mut self.tabs {
            let Some(v) = &t.view else { continue };
            if let Ok(u) = v.url()
                && u.starts_with("http")
                && u != t.url
            {
                let _ = self.engine.proxy.send_event(Msg::Url(t.id, u));
            }
            if !t.loaded && t.ready_at.is_none() && platform::stalled(v) {
                t.ready_at = Some(Instant::now());
            }
        }
    }

    fn imported(&mut self, marks: Vec<Bookmark>, visits: Vec<store::Visit>) -> String {
        let (marks, pages) = self.store.import(marks, visits);
        if marks > 0 {
            self.refresh_new_tab();
        }
        match (marks, pages) {
            (0, 0) => "Yeni bir şey bulunamadı".into(),
            _ => format!("Aktarıldı: {marks} yer imi, {pages} sayfa"),
        }
    }

    /// Returns true when the browser should close.
    fn ui_message(&mut self, ui: &WebView, v: &serde_json::Value) -> bool {
        let id = v["id"].as_u64().unwrap_or(0) as u32;
        let text = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let number = |k: &str| v[k].as_u64().unwrap_or(0) as u32;
        match v["cmd"].as_str().unwrap_or("") {
            "ad_ready" => self.apply_settings(),
            "ready" if !self.tabs.iter().any(|t| t.group.is_none()) => {
                if self.store.settings.startup_sound {
                    sound::play();
                }
                self.open_tab(None);
            }
            "new" => self.open_tab(None),
            "switch" if self.tabs.iter().any(|t| t.id == id && t.private == self.private) => self.switch(id),
            "private" => self.set_private(!self.private),
            "move" => self.move_tab(id, number("before"), number("group")),
            "group_new" => {
                let (id, private) = (new_id(), self.private);
                self.groups.push(Group { id, name: group_name(&text("name")), color: text("color"), private });
            }
            "group_edit" => {
                if let Some(g) = self.groups.iter_mut().find(|g| g.id == number("group")) {
                    (g.name, g.color) = (group_name(&text("name")), text("color"));
                }
            }
            // The tabs are not closed, only taken out.
            "group_del" => {
                let group = number("group");
                self.tabs.iter_mut().filter(|t| t.group == Some(group)).for_each(|t| t.group = None);
                self.groups.retain(|g| g.id != group);
            }
            "close" if self.tabs.iter().any(|t| t.id == id) => self.close(id, None),
            "go" => {
                let url = normalize(&text("text"), &self.store.settings.engine);
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) {
                    t.url = url.clone();
                    if let Some(w) = &t.view {
                        let _ = w.load_url(&url);
                    }
                }
            }
            "drop" => {
                let n = |k: &str| v[k].as_f64().unwrap_or(0.0);
                self.drop = v["open"].as_bool().unwrap_or(false).then(|| [n("x"), n("y"), n("w"), n("h")]);
                shape(&self.engine.window, ui, self.drop);
            }
            "bm_save" => {
                if let Some(t) = self.current().filter(|t| !t.private && !is_new_tab(&t.url)) {
                    let (url, name) = (t.url.clone(), text("name"));
                    let mut b = Bookmark { name: if name.is_empty() { url.clone() } else { name }, url, folder: text("folder"), icon: t.icon.clone() };
                    match self.store.bookmarks.iter_mut().find(|x| x.url == b.url) {
                        Some(x) => {
                            if b.icon.is_empty() {
                                b.icon = std::mem::take(&mut x.icon);
                            }
                            *x = b;
                        }
                        None => self.store.bookmarks.push(b),
                    }
                    self.store.save_bookmarks();
                }
            }
            "bm_del" => {
                let url = match v["url"].as_str() {
                    Some(u) => u.to_string(),
                    None => self.current().map(|t| t.url.clone()).unwrap_or_default(),
                };
                self.store.bookmarks.retain(|x| x.url != url);
                self.store.save_bookmarks();
            }
            "bm_edit" => self.store.edit_bookmark(&text("url"), &text("name"), &text("folder")),
            "bm_folder" => self.store.rename_folder(&text("from"), &text("to")),
            "suggest" => {
                let q = text("q");
                // [searched words or null, address]; a few extra because repeats of one search collapse.
                let found: Vec<_> = self.store.matches(&q, 20).into_iter().map(|u| json!([search_query(&u), u])).collect();
                let _ = ui.evaluate_script(&format!("showSuggest({})", json!({ "q": q, "urls": found })));
            }
            "downloads" => {
                let _ = ui.evaluate_script(&format!("showDownloads({})", self.downloads()));
            }
            "win_close" => return true,
            "win_min" => self.engine.window.set_minimized(true),
            "win_max" => self.engine.window.set_maximized(!self.engine.window.is_maximized()),
            "win_drag" => {
                let _ = self.engine.window.drag_window();
            }
            "win_top" => {
                if !self.engine.window.is_maximized() {
                    let _ = self.engine.window.drag_resize_window(ResizeDirection::North);
                }
            }
            "volume" => {
                let value = v["value"].as_u64().unwrap_or(100).min(100) as u8;
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) {
                    t.volume = value;
                    apply_volume(t);
                }
            }
            "settings" => {
                self.store.settings.apply(&v["values"]);
                self.store.save_settings();
                self.apply_settings();
                if !v["values"]["bg_color"].is_null() {
                    self.refresh_new_tab();
                }
            }
            "background" => {
                self.store.set_background(&text("data"));
                self.refresh_new_tab();
            }
            "zoom" => {
                let step = v["step"].as_i64().unwrap_or(0);
                let zoom = if step == 0 { 100 } else { self.store.settings.zoom as i64 + step };
                self.store.settings.apply(&json!({ "zoom": zoom.max(30) }));
                self.store.save_settings();
                self.apply_settings();
            }
            "show_file" => {
                // Only shows the file in its folder; downloaded files are never run from here.
                let path = text("path");
                if self.store.downloads().iter().any(|d| d.path == path) {
                    // By full path: a bare name would be looked for next to the program first.
                    #[cfg(windows)]
                    {
                        let explorer = Path::new(&std::env::var_os("SystemRoot").unwrap_or_default()).join("explorer.exe");
                        let _ = std::process::Command::new(explorer).arg(format!("/select,{path}")).spawn();
                    }
                    #[cfg(target_os = "macos")]
                    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
                }
            }
            "traces" => self.send_traces(ui),
            // One thing a site left, or all of them: the toolbar page names what goes.
            "forget" => {
                let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
                let visits: HashSet<_> = list("visits").iter().filter_map(|p| Some((p[0].as_u64()?, p[1].as_str()?.to_string()))).collect();
                if !visits.is_empty() {
                    self.store.remove_visits(&visits);
                }
                for c in list("cookies") {
                    let mut params = json!({ "name": c["name"], "domain": c["domain"], "path": c["path"] });
                    if !c["partitionKey"].is_null() {
                        params["partitionKey"] = c["partitionKey"].clone();
                    }
                    platform::devtools(ui, "Network.deleteCookies", &params, |_| {});
                }
                for origin in list("origins") {
                    // Not "all": that would take the cookies with it.
                    let kinds = "local_storage,indexeddb,cache_storage,service_workers,file_systems,shared_storage,storage_buckets";
                    platform::devtools(ui, "Storage.clearDataForOrigin", &json!({ "origin": origin, "storageTypes": kinds }), |_| {});
                }
                for p in list("perms") {
                    platform::reset_permission(ui, p[0].as_i64().unwrap_or(0) as i32, p[1].as_str().unwrap_or(""));
                }
                self.send_traces(ui);
                // The engine resets permissions on its own time: read the list once more when it is done.
                let proxy = self.engine.proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(500));
                    let _ = proxy.send_event(Msg::Ui(r#"{"cmd":"traces"}"#.into()));
                });
            }
            "ext_search" => {
                let (asked, query, proxy) = (text("q"), encode(&text("q")), self.engine.proxy.clone());
                std::thread::spawn(move || {
                    let found = ext::search(&query);
                    let _ = proxy.send_event(Msg::Script(format!("showStore({})", json!({ "q": asked, "items": found }))));
                });
            }
            "ext_add" => {
                let (id, name, icon) = (text("id"), text("name"), text("icon"));
                let question = format!("\"{name}\" eklensin mi?\n\nEklentiler gezdiğin sayfaları okuyup değiştirebilir.");
                if ext::is_id(&id) && platform::confirm(platform::handle(&self.engine.window), &question) {
                    let (dir, proxy) = (self.ext_dir.clone(), self.engine.proxy.clone());
                    std::thread::spawn(move || {
                        let page = ext::install(&dir, &id);
                        let _ = proxy.send_event(Msg::Unpacked { id, name, icon, page });
                    });
                } else {
                    let _ = ui.evaluate_script(&format!("extDone({})", json!(id)));
                }
            }
            "ext_list" => {
                let (dir, proxy) = (self.ext_dir.clone(), self.engine.proxy.clone());
                platform::extensions(ui, move |loaded| {
                    let shown: Vec<_> = ext::load(&dir)
                        .into_iter()
                        .filter_map(|mut x| {
                            x["on"] = json!(loaded.iter().find(|e| x["ext"] == e.id.as_str())?.on);
                            Some(x)
                        })
                        .collect();
                    let _ = proxy.send_event(Msg::Script(format!("showInstalled({})", json!(shown))));
                });
            }
            cmd @ ("ext_toggle" | "ext_remove") => {
                let (which, on, remove) = (text("ext"), v["on"].as_bool().unwrap_or(false), cmd == "ext_remove");
                let (dir, proxy) = (self.ext_dir.clone(), self.engine.proxy.clone());
                platform::extensions(ui, move |loaded| {
                    let mut list = ext::load(&dir);
                    // Only what was added here: the engine's built-in extensions are left alone.
                    let Some(at) = list.iter().position(|x| x["ext"] == which.as_str()) else { return };
                    let Some(e) = loaded.iter().find(|e| e.id == which) else { return };
                    let changed = move || {
                        let _ = proxy.send_event(Msg::Script("extChanged()".into()));
                    };
                    if remove {
                        if let Some(id) = list.remove(at)["store"].as_str().filter(|id| ext::is_id(id)) {
                            let folder = dir.join(id);
                            e.remove(move || {
                                let _ = std::fs::remove_dir_all(folder);
                                changed();
                            });
                            ext::save(&dir, &list);
                        }
                    } else {
                        e.enable(on, changed);
                    }
                });
            }
            "ext_open" => {
                let which = text("ext");
                if let Some(x) = ext::load(&self.ext_dir).iter().find(|x| x["ext"] == which.as_str()) {
                    let page = x["page"].as_str().unwrap_or_default();
                    if !page.is_empty() {
                        // Extensions do not run on private pages, so their settings open outside private mode.
                        self.set_private(false);
                        self.open_tab(Some(format!("chrome-extension://{which}/{page}")));
                    }
                }
            }
            "import_list" => {
                let found = import::installed(&local_data());
                let _ = ui.evaluate_script(&format!("showImporters({})", json!(found)));
            }
            "import" => {
                let from = text("from");
                let said = match import::read(&local_data(), &from, &self.ext_dir.with_file_name("")) {
                    Ok((marks, visits)) => self.imported(marks, visits),
                    Err(why) => why,
                };
                let _ = ui.evaluate_script(&format!("importDone({})", json!(said)));
            }
            "import_file" => {
                let s = |e: &serde_json::Value, k: &str| e[k].as_str().unwrap_or("").to_string();
                let marks = v["items"].as_array().into_iter().flatten().map(|e| Bookmark { name: s(e, "name"), url: s(e, "url"), folder: s(e, "folder"), icon: String::new() }).collect();
                let said = self.imported(marks, Vec::new());
                let _ = ui.evaluate_script(&format!("importDone({})", json!(said)));
            }
            // Both only take files that are on the download list.
            "open_file" => {
                let path = text("path");
                if self.store.downloads().iter().any(|d| d.path == path) && viewable(&path) {
                    #[cfg(windows)]
                    self.open_tab(Some(file_address(&path)));
                    // shortcut: WebKit will not load a file address into a tab, so the Mac's own viewer opens it.
                    #[cfg(target_os = "macos")]
                    let _ = std::process::Command::new("open").arg(&path).spawn();
                }
            }
            "scan" => {
                let path = text("path");
                let sites: Vec<String> = v["sites"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
                if self.store.downloads().iter().any(|d| d.path == path) {
                    let proxy = self.engine.proxy.clone();
                    std::thread::spawn(move || {
                        let sha256 = scan::sha256(Path::new(&path));
                        let _ = proxy.send_event(Msg::Scanned { sha256, sites });
                    });
                }
            }
            "clear_data" => {
                let what: Vec<&str> = v["what"].as_array().into_iter().flatten().filter_map(|w| w.as_str()).collect();
                if what.contains(&"history") {
                    self.store.clear_history();
                }
                if what.contains(&"downloads") {
                    self.store.clear_downloads();
                }
                platform::clear_browsing_data(ui, &what);
                self.send_traces(ui);
            }
            cmd @ ("back" | "fwd" | "reload") => {
                let js = match cmd {
                    "back" => "history.back()",
                    "fwd" => "history.forward()",
                    _ => "location.reload()",
                };
                if let Some(w) = self.current().and_then(|t| t.view.as_ref()) {
                    let _ = w.evaluate_script(js);
                }
            }
            _ => {}
        }
        false
    }
}

// Kinds the engine shows by itself and that run no script of their own.
fn viewable(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    ["pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "txt", "mp4", "webm", "mp3", "ogg", "wav"].contains(&ext.as_str())
}

#[cfg(windows)]
fn file_address(path: &str) -> String {
    let parts: Vec<_> = path.split(['\\', '/']).map(encode).collect();
    format!("file:///{}", parts.join("/").replacen("%3A", ":", 1))
}

fn group_name(name: &str) -> String {
    if name.is_empty() { "Grup".into() } else { name.into() }
}

fn remember(dir: &Path, added: serde_json::Value) {
    let mut list = ext::load(dir);
    list.retain(|x| x["store"] != added["store"]);
    list.push(added);
    ext::save(dir, &list);
}

/// The user's local application data folder.
fn local_data() -> PathBuf {
    let found = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    };
    found.unwrap_or_else(|| PathBuf::from("."))
}

fn main() {
    // The same for the libraries loaded while running (build.rs covers those loaded at start).
    #[cfg(windows)]
    {
        use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
        let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
    // On Windows still the old name, so saved records stay.
    let dir = local_data().join(if cfg!(windows) { "WeakBrowser" } else { "Wisp" });
    let store = Store::open(dir.clone());
    let mut ctx = WebContext::new(Some(dir.join("webview")));

    let event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = platform::window(WindowBuilder::new())
        .with_title("Wisp")
        .with_background_color(platform::DARK) // seen for a moment whenever no page covers the window
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .build(&event_loop)
        .expect("window");

    ext::quit_with_the_window(&dir.join("extensions")); // before the engine reads them

    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    // Reopened right after closing, the old WebView2 processes can still be shutting down: wait for them.
    let mut tries = 0;
    let ui = loop {
        let ui_proxy = proxy.clone();
        let loaded = Cell::new(false);
        let built = platform::prepare_ui(WebViewBuilder::new_with_web_context(&mut ctx))
            // The toolbar may command the program, so it shows its own page only: a link or a file dropped on it,
            // or anything else, must not take its place.
            .with_navigation_handler(move |url| url == "about:blank" || !loaded.replace(true))
            .with_html(platform::ui_html(include_str!("ui.html").replace("{{INCOGNITO}}", include_str!("incognito.svg"))))
            .with_bounds(Rect {
                position: LogicalPosition::new(0.0, 0.0).into(),
                size: LogicalSize::new(size.width, size.height).into(),
            })
            .with_ipc_handler(move |req| {
                let _ = ui_proxy.send_event(Msg::Ui(req.into_body()));
            })
            .build_as_child(&window);
        match built {
            Ok(ui) => break ui,
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => {
                platform::alert(platform::handle(&window), &format!("Tarayıcı açılamadı:\n{e}"));
                return;
            }
        }
    };

    // One view with the check on keeps it on for the whole profile: the toolbar page, which is our own, never asks.
    platform::safe_browsing(&ui, false);
    let (click, ready) = (proxy.clone(), proxy.clone());
    platform::setup(
        move || {
            let _ = click.send_event(Msg::PageFocused);
        },
        move || {
            let _ = ready.send_event(Msg::Ui(r#"{"cmd":"ad_ready"}"#.into()));
        },
    );
    update::start();
    // Done at start, not at exit, so it cannot be cut off by the process closing.
    if store.settings.clear_cookies {
        platform::clear_browsing_data(&ui, &["cookies"]);
    }

    let engine = Engine { window: Rc::new(window), proxy, ctx: Rc::new(RefCell::new(ctx)), guard: Guard::default(), ask_download: Default::default(), safe_browsing: Default::default() };
    // The opening screen is the toolbar page shown over the whole window until the first page is there.
    let mut app = App { engine, store, tabs: Vec::new(), groups: Vec::new(), active: 0, private: false, other: 0, drop: Some([0.0, 0.0, size.width, size.height]), whiten_at: None, opening: true, own_focus: Instant::now(), ext_dir: dir.join("extensions") };
    app.apply_settings();
    app.restore_groups();
    let mut weigh_at = Instant::now() + WEIGH_EVERY;
    layout(&app.engine.window, &ui, &app.tabs, app.drop);

    event_loop.run(move |event, _, flow| {
        let now = Instant::now();
        let mut arrived = false;
        for t in app.tabs.iter_mut().filter(|t| t.ready_at.is_some_and(|at| now >= at)) {
            t.ready_at = None;
            t.loaded = true;
            arrived = true;
        }
        if arrived {
            app.show_active();
        }
        if app.whiten_at.is_some_and(|at| Instant::now() >= at) {
            app.whiten_at = None;
            if let Some(v) = app.current().filter(|t| t.url.starts_with("http")).and_then(|t| t.view.as_ref()) {
                platform::background(v, false);
            }
        }

        if Instant::now() >= weigh_at {
            weigh_at = Instant::now() + WEIGH_EVERY;
            #[cfg(target_os = "macos")]
            app.sync_pages();
            if !app.engine.window.is_minimized() {
                let proxy = app.engine.proxy.clone();
                platform::weigh(&ui, move |renderers, total| {
                    let _ = proxy.send_event(Msg::Weights(renderers, total));
                });
            }
        }

        // Sleeping tabs: drop the webview of tabs idle too long, keep url and title.
        let limit = app.store.settings.sleep_minutes * 60;
        let mut changed = false;
        // The page that opened the window on screen stays awake: that window may still answer it.
        let waiting = app.current().and_then(|t| t.opener);
        for t in app.tabs.iter_mut().filter(|t| t.id != app.active && !t.private && Some(t.id) != waiting) {
            if limit > 0 && t.view.is_some() && t.last_active.elapsed() > Duration::from_secs(limit) {
                t.view = None;
                changed = true;
            }
        }

        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                layout(&app.engine.window, &ui, &app.tabs, app.drop);
            }
            Event::UserEvent(Msg::Url(id, u)) => {
                if let Some(t) = app.tabs.iter_mut().find(|t| t.id == id) {
                    // In-page moves keep the icon; another site gets its own.
                    if host(&u) != host(&t.url) {
                        t.icon.clear();
                    }
                    t.url = u;
                    changed = true;
                }
            }
            Event::UserEvent(Msg::Title(id, title)) => {
                if let Some(t) = app.tabs.iter_mut().find(|t| t.id == id) {
                    t.title = if title.starts_with("data:") { String::new() } else { title };
                    changed = true;
                }
                app.record(id);
                #[cfg(target_os = "macos")]
                app.sync_pages();
            }
            Event::UserEvent(Msg::Popup(from, url, popup)) => {
                if may_open(&url) {
                    app.open_popup(from, url, popup);
                    changed = true;
                }
            }
            Event::UserEvent(Msg::Closed(id)) => {
                // Back to the page that opened it.
                let opener = app.tabs.iter().find(|t| t.id == id).and_then(|t| t.opener);
                app.close(id, opener);
                changed = true;
            }
            Event::UserEvent(Msg::Loaded(id)) => {
                if std::mem::take(&mut app.opening) {
                    let _ = ui.evaluate_script("openingDone()");
                }
                #[cfg(target_os = "macos")]
                if let Some(v) = app.tabs.iter().find(|t| t.id == id).and_then(|t| t.view.as_ref()) {
                    let proxy = app.engine.proxy.clone();
                    platform::icon(v, move |icon| {
                        let _ = proxy.send_event(Msg::Icon(id, icon));
                    });
                }
                // Every new document starts at full volume.
                if let Some(t) = app.tabs.iter().find(|t| t.id == id && t.volume != 100) {
                    apply_volume(t);
                }
                if let Some(t) = app.tabs.iter_mut().find(|t| t.id == id && !t.loaded && t.ready_at.is_none()) {
                    // Content has arrived; give it a few frames to be painted.
                    t.ready_at = Some(Instant::now() + Duration::from_millis(120));
                }
            }
            Event::UserEvent(Msg::Icon(id, icon)) => {
                if let Some(t) = app.tabs.iter_mut().find(|t| t.id == id) {
                    t.icon = icon;
                    if !t.private && app.store.note_icon(&t.url, &t.icon) {
                        changed = true;
                    }
                }
            }
            Event::UserEvent(Msg::Weights(renderers, total)) => {
                let _ = ui.evaluate_script(&format!("setWeights({})", app.weights(&renderers, total)));
            }
            #[cfg(windows)]
            Event::UserEvent(Msg::Fullscreen(id, on)) => {
                if id == app.active {
                    app.engine.window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                    layout(&app.engine.window, &ui, &app.tabs, app.drop);
                }
            }
            Event::UserEvent(Msg::PageFocused) => {
                if app.drop.is_some() && Instant::now() >= app.own_focus {
                    let _ = ui.evaluate_script("closeDrop()");
                }
            }
            Event::UserEvent(Msg::Downloaded(path, url)) => app.store.add_download(&path, &url),
            Event::UserEvent(Msg::Script(js)) => {
                let _ = ui.evaluate_script(&js);
            }
            Event::UserEvent(Msg::Unpacked { id, name, icon, page }) => match page {
                Ok(page) => {
                    let (dir, proxy) = (app.ext_dir.clone(), app.engine.proxy.clone());
                    let folder = dir.join(&id);
                    platform::add_extension(&ui, &folder, move |added| {
                        let script = match added {
                            Ok(engine) => {
                                remember(&dir, json!({ "ext": engine, "store": id, "name": name, "icon": icon, "page": page }));
                                "extChanged()".to_string()
                            }
                            Err(e) => {
                                let _ = std::fs::remove_dir_all(dir.join(&id));
                                format!("extFailed({}, {})", json!(id), json!(e))
                            }
                        };
                        let _ = proxy.send_event(Msg::Script(script));
                    });
                }
                Err(e) => {
                    let _ = ui.evaluate_script(&format!("extFailed({}, {})", json!(id), json!(e)));
                }
            },
            Event::UserEvent(Msg::Page(body)) => {
                let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let text = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
                if v["key"] == page_key() {
                    match v["cmd"].as_str().unwrap_or("") {
                        "tile_add" if !text("url").is_empty() => app.store.add_tile(&text("name"), &normalize(&text("url"), &app.store.settings.engine)),
                        "tile_del" => app.store.remove_tile(&text("url")),
                        _ => {}
                    }
                    app.refresh_new_tab();
                }
            }
            Event::UserEvent(Msg::Scanned { sha256, sites }) => match sha256 {
                // Opened last to first, so the first site is the one in front.
                Some(sha256) => {
                    for url in sites.iter().rev().filter_map(|s| scan::page(s, &sha256)) {
                        app.open_tab(Some(url));
                        changed = true;
                    }
                }
                None => platform::alert(platform::handle(&app.engine.window), "Dosya okunamadı."),
            },
            Event::UserEvent(Msg::Ui(body)) => {
                let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                if app.ui_message(&ui, &v) {
                    *flow = ControlFlow::Exit;
                }
                // A new page view lands on top; keep the opening screen above the first one.
                if app.opening {
                    shape(&app.engine.window, &ui, app.drop);
                }
                // Suggestions and panels answer on their own; redrawing on every keystroke is wasted work.
                changed = !matches!(v["cmd"].as_str(), Some("suggest" | "downloads" | "drop" | "traces" | "import_list" | "ext_search" | "ext_add" | "ext_list" | "ext_toggle" | "ext_remove"));
            }
            _ => {}
        }

        if *flow != ControlFlow::Exit {
            let next = app.tabs.iter().filter_map(|t| t.ready_at).chain(app.whiten_at).chain([weigh_at]).min();
            *flow = ControlFlow::WaitUntil(next.unwrap_or(weigh_at));
        }

        if changed {
            app.keep_groups();
            let _ = ui.evaluate_script(&format!("setState({})", app.state()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{normalize, search_query};

    #[test]
    fn shows_query_not_url() {
        assert_eq!(search_query("https://www.google.com/search?q=rust%20%26+kod&sei=x").as_deref(), Some("rust & kod"));
        assert_eq!(search_query("https://www.bing.com/search?q=a").as_deref(), Some("a"));
        assert_eq!(search_query("https://www.google.com/search?sca_esv=1&q=yotube").as_deref(), Some("yotube"));
        assert_eq!(search_query("https://duckduckgo.com/?t=h_&q=rust+kod&ia=web").as_deref(), Some("rust kod"));
        assert_eq!(search_query("https://example.com/"), None);
    }

    #[test]
    fn normalizes_input() {
        assert_eq!(normalize("example.com", "google"), "https://example.com");
        assert_eq!(normalize("https://a.b/x", "google"), "https://a.b/x");
        assert_eq!(normalize("rust & kod", "google"), "https://www.google.com/search?q=rust%20%26%20kod");
        assert_eq!(normalize("x", "duckduckgo"), "https://duckduckgo.com/?q=x");
        assert_eq!(normalize("x", "bing"), "https://www.bing.com/search?q=x");
    }
}

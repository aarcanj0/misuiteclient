// Mi Suite — lightweight desktop client for https://us.i.mi.com/
//
// Architecture:
// - Single frameless Tauri window ("main") hosting child WebView2 webviews,
//   one per visited page (a lightweight "tab" stack). The current page is
//   visible; previous pages stay alive but hidden, so Back switches webviews
//   instantly without reloading. Home lives in the first webview and is
//   never evicted.
// - A JS overlay (overlay.js) is injected into every page at document
//   creation: back/home on the left, settings/minimize/close on the right,
//   visually blended into the page header, plus an elastic orange loading
//   bar along the top edge while pages load. Link clicks are intercepted so
//   each navigated page opens in a new webview.
// - To keep memory bounded, idle/unviewed pages are evicted after 5 min
//   (including non-home active pages when the window stays hidden/minimized)
//   and at most 5 redirected pages are kept alive besides Home.
//   Home (us.i.mi.com) stays active constantly and is never evicted.
//   When navigating to a new page (or reloading an evicted page), the target
//   loads offscreen while the current page stays visible with the elastic
//   orange loading bar, swapping smoothly only once loading finishes.
// - Closing the main window hides it to the tray (pages stay loaded, no
//   reload) unless that behaviour is disabled in settings or the user chose
//   "Sair".
// - A separate local window hosts the settings page (ui/settings.html).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, PermissionResponse},
    AppHandle, LogicalPosition, Manager, PhysicalPosition, RunEvent, Url, Webview, WebviewBuilder,
    WebviewUrl, WebviewWindowBuilder, Window, WindowBuilder, WindowEvent,
};
use winreg::{enums::*, RegKey};

mod updater;

const HOME_URL: &str = "https://us.i.mi.com/";
/// Browser args shared by every webview. Webviews with different browser
/// arguments must use different data directories, and mixing the explicit
/// value on the page webviews with the implicit default on the settings
/// window made WebView2 reject the second window (ERROR_INVALID_STATE).
const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
const MAIN_LABEL: &str = "main";
const SETTINGS_LABEL: &str = "settings";

/// Maximum number of active redirected (non-home) pages kept alive.
/// Home (`entries[0]`) stays active permanently and is not counted.
const MAX_ACTIVE_PAGES: usize = 5;
/// Unviewed / idle pages are closed after this long to reclaim memory.
const PAGE_TTL: Duration = Duration::from_secs(5 * 60);
/// How often the eviction sweep runs.
const NAV_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Grace period after `PageLoadEvent::Finished` for `overlay.js` to confirm
/// first paint (`pageReady`) before swapping in a preloaded page anyway.
const PAGE_READY_GRACE: Duration = Duration::from_millis(650);
/// Hard safety timeout so a stalled subresource never blocks a tab swap.
const PENDING_LOAD_TIMEOUT: Duration = Duration::from_secs(12);

/// Tray menu "Sair" sets this so close requests really exit the process.
pub(crate) static FORCE_EXIT: AtomicBool = AtomicBool::new(false);
/// Set while we intentionally destroy/rebuild windows (clear app data).
pub(crate) static REBUILDING: AtomicBool = AtomicBool::new(false);
/// Monotonic id for child webview labels (never reused).
static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);
/// Tray menu item whose label reflects update availability.
static UPDATE_MENU_ITEM: std::sync::OnceLock<tauri::menu::MenuItem<tauri::Wry>> =
    std::sync::OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub autostart: bool,
    pub close_to_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autostart: false,
            close_to_tray: true,
        }
    }
}

struct NavEntry {
    label: String,
    /// Last known URL; used to recreate the webview if it was evicted.
    url: String,
    /// Whether the child webview currently exists.
    alive: bool,
    /// When the page was last active (used for TTL/limit eviction).
    last_used: Instant,
}

enum PendingKind {
    NewPage,
    ReloadAt(usize),
}

struct PendingLoad {
    label: String,
    url: String,
    from_label: String,
    kind: PendingKind,
}

struct NavState {
    entries: Vec<NavEntry>,
    current: usize,
    pending: Option<PendingLoad>,
    /// Set while the main window is hidden (tray) or minimized so an idle
    /// non-home current page can also be purged after PAGE_TTL.
    hidden_since: Option<Instant>,
}

pub struct AppState {
    settings: Mutex<Settings>,
    nav: Mutex<NavState>,
}

/* ------------------------------------------------------------------ */
/* Settings persistence (JSON in the app config dir)                   */
/* ------------------------------------------------------------------ */

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> Settings {
    let Some(path) = settings_path(app) else {
        return Settings::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Settings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn persist_settings(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let Some(path) = settings_path(app) else {
        return Err("app config dir unavailable".into());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())
}

fn current_settings(app: &AppHandle) -> Settings {
    app.try_state::<AppState>()
        .map(|s| s.settings.lock().unwrap().clone())
        .unwrap_or_default()
}

/* ------------------------------------------------------------------ */
/* Windows autostart (HKCU\...\Run)                                    */
/* ------------------------------------------------------------------ */

fn apply_autostart(enabled: bool) -> Result<(), String> {
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "MiSuiteClient";
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let value = format!("\"{}\" --hidden", exe.display());
        let key = hkcu
            .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .map_err(|e| e.to_string())?;
        key.set_value(VALUE_NAME, &value).map_err(|e| e.to_string())?;
    } else if let Ok(key) = hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
        let _ = key.delete_value(VALUE_NAME);
    }
    Ok(())
}

/* ------------------------------------------------------------------ */
/* Windows and page webviews                                           */
/* ------------------------------------------------------------------ */

/// Dark background used by the client so windows never flash white while
/// the page is being created or navigated (no theme switching in-app).
const DARK_BG: (u8, u8, u8) = (24, 24, 26);

fn is_xiaomi_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "mi.com"
        || host.ends_with(".mi.com")
        || host == "xiaomi.com"
        || host.ends_with(".xiaomi.com")
        || host == "miui.com"
        || host.ends_with(".miui.com")
}

fn open_external(url: &Url) {
    // ShellExecute via the classic rundll32 handler; avoids extra crates.
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url.as_str()])
        .spawn();
}

fn next_view_label() -> String {
    format!("view-{}", NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed))
}

fn main_window(app: &AppHandle) -> Result<Window, String> {
    app.get_window(MAIN_LABEL)
        .ok_or_else(|| "janela principal não encontrada".to_string())
}

/// Show or hide the elastic orange loading bar inside a specific webview.
fn set_webview_progress(app: &AppHandle, label: &str, active: bool, immediate: bool) {
    if let Some(webview) = app.get_webview(label) {
        let js = format!(
            "window.__MISUITE_PROGRESS__ && window.__MISUITE_PROGRESS__({active}, {immediate})"
        );
        let _ = webview.eval(&js);
    }
}

/// Trigger the subtle reveal transition inside a preloaded webview as it swaps in.
fn trigger_webview_reveal(app: &AppHandle, label: &str) {
    if let Some(webview) = app.get_webview(label) {
        let _ = webview.eval("window.__MISUITE_REVEAL__ && window.__MISUITE_REVEAL__()");
    }
}

fn close_labels(app: &AppHandle, labels: Vec<String>) {
    for label in labels {
        if let Some(webview) = app.get_webview(&label) {
            let _ = webview.close();
        }
    }
}

/// Creates a child webview inside the main window.
/// When `start_hidden` is true, the webview is positioned offscreen at full
/// window dimensions without auto-resize so Chromium still lays out and paints
/// the page (no dark/blank flash on top of the current page) until swapped in.
fn create_page_webview(
    app: &AppHandle,
    window: &Window,
    url: Url,
    start_hidden: bool,
) -> Result<(String, Webview), String> {
    let label = next_view_label();
    let size = window.inner_size().map_err(|e| e.to_string())?;
    // Runs before any page script on every navigation.
    let init_script = include_str!("overlay.js");

    let app_for_new_window = app.clone();
    let app_for_download = app.clone();
    let app_for_load = app.clone();
    let mut builder = WebviewBuilder::new(label.clone(), WebviewUrl::External(url))
        .background_color(tauri::window::Color(DARK_BG.0, DARK_BG.1, DARK_BG.2, 255))
        .initialization_script(init_script)
        .additional_browser_args(BROWSER_ARGS)
        .devtools(cfg!(debug_assertions))
        .focused(!start_hidden)
        .on_navigation(|url| match url.scheme() {
            // Top-level navigation: allow the web to work (logins, OAuth
            // redirects, form posts). New-window/pop-up requests are handled
            // below.
            "http" | "https" | "about" | "data" | "blob" => true,
            _ => {
                open_external(url);
                false
            }
        })
        .on_page_load(move |webview, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let scheme = payload.url().scheme();
            if scheme != "http" && scheme != "https" {
                return;
            }
            let wv_label = webview.label().to_string();
            let loaded_url = payload.url().to_string();
            let mut matched = false;
            if let Some(state) = app_for_load.try_state::<AppState>() {
                if let Ok(mut nav) = state.nav.lock() {
                    if let Some(pending) = nav.pending.as_mut() {
                        if pending.label == wv_label {
                            pending.url = loaded_url;
                            matched = true;
                        }
                    }
                }
            }
            if matched {
                // Give overlay.js a short window to confirm first paint via
                // `pageReady` (instant swap on Mi Cloud), otherwise swap in
                // after PAGE_READY_GRACE (handles external sites without IPC).
                let app_grace = app_for_load.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(PAGE_READY_GRACE);
                    commit_pending(&app_grace, &wv_label);
                });
            }
        })
        .on_new_window(move |url, _features| {
            if is_xiaomi_url(&url) {
                // window.open / target=_blank on Xiaomi flows: open in a new
                // stack page (from a worker thread; creating webviews on the
                // main thread can deadlock).
                let app = app_for_new_window.clone();
                std::thread::spawn(move || {
                    if let Err(e) = open_new_page(&app, url) {
                        eprintln!("[MiSuiteClient] open new page failed: {e}");
                    }
                });
            } else {
                open_external(&url);
            }
            NewWindowResponse::Deny
        })
        .on_download(move |webview, event| {
            match event {
                DownloadEvent::Requested { url, destination } => {
                    // If a pending offscreen tab resolved straight into a file
                    // download, cancel it so the loading bar stops cleanly.
                    let dl_label = webview.label().to_string();
                    let app_cancel = app_for_download.clone();
                    std::thread::spawn(move || {
                        cancel_pending_if_matches(&app_cancel, &dl_label);
                    });

                    // Always land downloads in the user's Downloads folder,
                    // keeping the filename suggested by the site.
                    let fallback_name = url
                        .path_segments()
                        .and_then(|s| s.last())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("download")
                        .to_string();
                    let file_name = destination
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or(fallback_name);
                    if let Ok(dir) = app_for_download.path().download_dir() {
                        *destination = dir.join(file_name);
                    }
                    true
                }
                DownloadEvent::Finished { url, path, success } => {
                    eprintln!("[MiSuiteClient] download {url} -> {path:?} success={success}");
                    true
                }
                _ => true,
            }
        })
        .on_permission_request(|_webview, _kind| PermissionResponse::Deny);

    let webview = if start_hidden {
        let offscreen_x = size.width.saturating_add(200) as i32;
        window
            .add_child(builder, PhysicalPosition::new(offscreen_x, 0), size)
            .map_err(|e| e.to_string())?
    } else {
        builder = builder.auto_resize();
        window
            .add_child(builder, LogicalPosition::new(0.0, 0.0), size)
            .map_err(|e| e.to_string())?
    };
    Ok((label, webview))
}

fn build_main_window(app: &AppHandle, hidden: bool) -> Result<Window, String> {
    let window = WindowBuilder::new(app, MAIN_LABEL)
        .title("Mi Cloud — Mi Suite")
        .inner_size(1280.0, 800.0)
        .min_inner_size(760.0, 520.0)
        .decorations(false)
        .resizable(true)
        .center()
        .visible(!hidden)
        .background_color(tauri::window::Color(DARK_BG.0, DARK_BG.1, DARK_BG.2, 255))
        .build()
        .map_err(|e| e.to_string())?;

    let url = Url::parse(HOME_URL).map_err(|e| e.to_string())?;
    let (label, webview) = create_page_webview(app, &window, url, false)?;

    if let Some(state) = app.try_state::<AppState>() {
        let mut nav = state.nav.lock().unwrap();
        *nav = NavState {
            entries: vec![NavEntry {
                label,
                url: HOME_URL.to_string(),
                alive: true,
                last_used: Instant::now(),
            }],
            current: 0,
            pending: None,
            hidden_since: if hidden { Some(Instant::now()) } else { None },
        };
    }
    let _ = webview.set_focus();
    Ok(window)
}

fn show_main(app: &AppHandle) {
    if let Ok(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut nav) = state.nav.lock() {
            nav.hidden_since = None;
            let cur = nav.current;
            if let Some(entry) = nav.entries.get_mut(cur) {
                entry.last_used = Instant::now();
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod win_foreground {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        pub fn IsIconic(hwnd: *mut c_void) -> i32;
        pub fn SetWindowPos(
            hwnd: *mut c_void,
            insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        pub fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    }

    pub const SW_RESTORE: i32 = 9;
    pub const SWP_NOSIZE: u32 = 0x0001;
    pub const SWP_NOMOVE: u32 = 0x0002;
    pub const SWP_SHOWWINDOW: u32 = 0x0040;
    pub const TOPMOST: *mut c_void = (-1isize) as *mut c_void;
    pub const NOTTOPMOST: *mut c_void = (-2isize) as *mut c_void;
}

/// Brings the main window to the foreground even when Windows Foreground Lock
/// blocks ordinary `set_focus()` (e.g. after UAC / background helper relaunch).
/// Uses the brief HWND_TOPMOST -> HWND_NOTOPMOST toggle so the window does NOT
/// stay permanently topmost.
pub(crate) fn force_foreground_main(app: &AppHandle) {
    show_main(app);
    #[cfg(target_os = "windows")]
    if let Ok(window) = main_window(app) {
        if let Ok(hwnd) = window.hwnd() {
            let h = hwnd.0;
            unsafe {
                if win_foreground::IsIconic(h) != 0 {
                    win_foreground::ShowWindow(h, win_foreground::SW_RESTORE);
                }
                let flags = win_foreground::SWP_NOMOVE
                    | win_foreground::SWP_NOSIZE
                    | win_foreground::SWP_SHOWWINDOW;
                win_foreground::SetWindowPos(h, win_foreground::TOPMOST, 0, 0, 0, 0, flags);
                win_foreground::SetWindowPos(h, win_foreground::NOTTOPMOST, 0, 0, 0, 0, flags);
                win_foreground::SetForegroundWindow(h);
            }
            let _ = window.set_focus();
            // Also focus the active page webview so keyboard input lands in Mi Cloud.
            if let Some(state) = app.try_state::<AppState>() {
                let label = state
                    .nav
                    .lock()
                    .ok()
                    .and_then(|n| n.entries.get(n.current).map(|e| e.label.clone()));
                if let Some(lbl) = label {
                    if let Some(wv) = app.get_webview(&lbl) {
                        let _ = wv.set_focus();
                    }
                }
            }
        }
    }
}

fn show_window(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn build_settings_window(app: &AppHandle, visible: bool) -> Result<(), String> {
    WebviewWindowBuilder::new(
        app,
        SETTINGS_LABEL,
        WebviewUrl::App("settings.html".into()),
    )
    .title("Configurações — Mi Suite")
    .inner_size(600.0, 780.0)
    .min_inner_size(480.0, 600.0)
    .resizable(true)
    .decorations(false)
    .center()
    .visible(visible)
    .background_color(tauri::window::Color(DARK_BG.0, DARK_BG.1, DARK_BG.2, 255))
    .additional_browser_args(BROWSER_ARGS)
    .devtools(cfg!(debug_assertions))
    .build()
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn show_settings(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(SETTINGS_LABEL).is_some() {
        show_window(app, SETTINGS_LABEL);
        refresh_settings(app);
        return Ok(());
    }
    build_settings_window(app, true)
}

/// Reload the (possibly long-hidden) settings page so toggles reflect the
/// persisted settings instead of stale in-memory state.
fn refresh_settings(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(SETTINGS_LABEL) {
        let _ = window.eval("window.location.reload()");
    }
}

/* ------------------------------------------------------------------ */
/* Page stack management (offscreen preload + 5-tab limit + 5m TTL)    */
/* ------------------------------------------------------------------ */

fn current_webview_url(app: &AppHandle, label: &str) -> Option<String> {
    app.get_webview(label)
        .and_then(|wv| wv.url().ok())
        .map(|u| u.to_string())
}

/// Evicts unviewed pages by TTL (5 min) and enforces at most MAX_ACTIVE_PAGES
/// (5) alive redirected (non-home) pages. `extra_pending` accounts for a
/// pending load about to be spawned (or already in `nav.pending`).
/// Home (index 0) is never evicted. Returns labels to close outside the lock
/// and an optional Home label to show if the window stayed hidden past TTL.
fn enforce_limits_locked(
    nav: &mut NavState,
    extra_pending: usize,
) -> (Vec<String>, Option<String>) {
    let mut to_close = Vec::new();
    let mut show_home_label = None;
    if nav.entries.is_empty() {
        return (to_close, show_home_label);
    }
    let now = Instant::now();

    // If the main window has been hidden/minimized for >= PAGE_TTL, purge
    // every non-home tab (including the current one) so only Home stays alive.
    if let Some(hidden_since) = nav.hidden_since {
        if now.duration_since(hidden_since) >= PAGE_TTL {
            if let Some(pending) = nav.pending.take() {
                to_close.push(pending.label);
            }
            for (i, entry) in nav.entries.iter_mut().enumerate() {
                if i == 0 || !entry.alive {
                    continue;
                }
                entry.alive = false;
                to_close.push(entry.label.clone());
            }
            if nav.current != 0 {
                nav.current = 0;
                if nav.entries[0].alive {
                    show_home_label = Some(nav.entries[0].label.clone());
                }
            }
            return (to_close, show_home_label);
        }
    }

    let current = nav.current;
    for (i, entry) in nav.entries.iter_mut().enumerate() {
        if i == 0 || i == current || !entry.alive {
            continue;
        }
        if now.duration_since(entry.last_used) >= PAGE_TTL {
            entry.alive = false;
            to_close.push(entry.label.clone());
        }
    }

    // Pending loads count against the 5-redirect limit unless reloading an
    // entry that is already dead (not yet counted).
    let existing_pending_count = match nav.pending.as_ref() {
        Some(p) => match p.kind {
            PendingKind::NewPage => 1,
            PendingKind::ReloadAt(idx) => {
                if nav.entries.get(idx).map(|e| e.alive).unwrap_or(false) {
                    0
                } else {
                    1
                }
            }
        },
        None => 0,
    };

    loop {
        let alive_non_home = nav
            .entries
            .iter()
            .enumerate()
            .filter(|(i, e)| *i != 0 && e.alive)
            .count();
        if alive_non_home + existing_pending_count + extra_pending <= MAX_ACTIVE_PAGES {
            break;
        }
        let mut candidates: Vec<(usize, Instant)> = nav
            .entries
            .iter()
            .enumerate()
            .filter(|(i, e)| *i != 0 && *i != current && e.alive)
            .map(|(i, e)| (i, e.last_used))
            .collect();
        if candidates.is_empty() {
            break;
        }
        candidates.sort_by_key(|(_, instant)| *instant);
        let idx = candidates[0].0;
        nav.entries[idx].alive = false;
        to_close.push(nav.entries[idx].label.clone());
    }

    (to_close, show_home_label)
}

fn run_eviction_sweep(app: &AppHandle) {
    let window_visible = main_window(app)
        .ok()
        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false);

    let (to_close, show_home_label) = {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let Ok(mut nav) = state.nav.lock() else {
            return;
        };
        if nav.entries.is_empty() {
            return;
        }
        if window_visible {
            nav.hidden_since = None;
        } else if nav.hidden_since.is_none() {
            nav.hidden_since = Some(Instant::now());
        }
        enforce_limits_locked(&mut nav, 0)
    };

    close_labels(app, to_close);
    if let Some(home_label) = show_home_label {
        if let Some(wv) = app.get_webview(&home_label) {
            let _ = wv.show();
        }
        set_webview_progress(app, &home_label, false, true);
    }
}

fn cancel_pending_if_matches(app: &AppHandle, label: &str) {
    let cancelled = {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let Ok(mut nav) = state.nav.lock() else {
            return;
        };
        if nav.pending.as_ref().map(|p| p.label.as_str()) == Some(label) {
            nav.pending.take()
        } else {
            None
        }
    };
    if let Some(pending) = cancelled {
        set_webview_progress(app, &pending.from_label, false, true);
        if let Some(wv) = app.get_webview(&pending.label) {
            let _ = wv.close();
        }
    }
}

/// Atomically swap the preloaded offscreen webview into view once loaded.
/// Safe to invoke multiple times for the same label (runs at most once).
fn commit_pending(app: &AppHandle, expected_label: &str) {
    let (pending, to_close) = {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let Ok(mut nav) = state.nav.lock() else {
            return;
        };
        if nav.pending.as_ref().map(|p| p.label.as_str()) != Some(expected_label) {
            return;
        }
        let pending = nav.pending.take().unwrap();
        let mut to_close = Vec::new();
        let now = Instant::now();

        let cur = nav.current;
        if let Some(old_entry) = nav.entries.get_mut(cur) {
            old_entry.last_used = now;
        }

        match pending.kind {
            PendingKind::NewPage => {
                let forward_start = nav.current + 1;
                if forward_start < nav.entries.len() {
                    let dropped: Vec<NavEntry> = nav.entries.drain(forward_start..).collect();
                    for entry in dropped {
                        if entry.alive {
                            to_close.push(entry.label);
                        }
                    }
                }
                nav.entries.push(NavEntry {
                    label: pending.label.clone(),
                    url: pending.url.clone(),
                    alive: true,
                    last_used: now,
                });
                nav.current = nav.entries.len() - 1;
            }
            PendingKind::ReloadAt(idx) => {
                if let Some(entry) = nav.entries.get_mut(idx) {
                    if entry.alive && entry.label != pending.label {
                        to_close.push(entry.label.clone());
                    }
                    entry.label = pending.label.clone();
                    entry.url = pending.url.clone();
                    entry.alive = true;
                    entry.last_used = now;
                    nav.current = idx;
                } else {
                    to_close.push(pending.label.clone());
                }
            }
        }

        let (evicted, _) = enforce_limits_locked(&mut nav, 0);
        to_close.extend(evicted);
        (pending, to_close)
    };

    let new_label = pending.label.clone();
    let old_label = pending.from_label.clone();
    let new_wv_opt = app.get_webview(&new_label);
    let old_wv_opt = app.get_webview(&old_label);

    if let (Ok(window), Some(new_wv)) = (main_window(app), new_wv_opt) {
        if let Ok(size) = window.inner_size() {
            trigger_webview_reveal(app, &new_label);
            set_webview_progress(app, &old_label, false, true);
            let _ = window.run_on_main_thread(move || {
                let _ = new_wv.set_position(PhysicalPosition::new(0, 0));
                if size.width > 0 && size.height > 0 {
                    let _ = new_wv.set_size(size);
                    let _ = new_wv.set_auto_resize(true);
                }
                let _ = new_wv.show();
                let _ = new_wv.set_focus();
                if let Some(old_wv) = old_wv_opt {
                    if old_wv.label() != new_wv.label() {
                        let _ = old_wv.hide();
                    }
                }
            });
        }
    } else {
        set_webview_progress(app, &old_label, false, true);
    }

    if !to_close.is_empty() {
        let app_close = app.clone();
        std::thread::spawn(move || {
            // Let the swap finish painting before tearing down discarded views.
            std::thread::sleep(Duration::from_millis(80));
            close_labels(&app_close, to_close);
        });
    }
}

/// Start loading `url` inside an invisible offscreen child webview while
/// keeping the current page visible with the elastic orange loading bar.
fn start_pending_load(
    app: &AppHandle,
    url: Url,
    kind: PendingKind,
    current_url_sync: Option<(usize, String)>,
) -> Result<(), String> {
    let window = main_window(app)?;
    let (from_label, to_close) = {
        let state = app.state::<AppState>();
        let mut nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        if nav.entries.is_empty() {
            return Err("histórico vazio".into());
        }
        let mut to_close = Vec::new();
        if let Some(prev) = nav.pending.take() {
            to_close.push(prev.label);
        }
        if let Some((idx, updated_url)) = current_url_sync {
            if let Some(entry) = nav.entries.get_mut(idx) {
                entry.url = updated_url;
                entry.last_used = Instant::now();
            }
        } else {
            let cur = nav.current;
            if let Some(entry) = nav.entries.get_mut(cur) {
                entry.last_used = Instant::now();
            }
        }
        let from_label = nav.entries[nav.current].label.clone();
        let (evicted, _) = enforce_limits_locked(&mut nav, 1);
        to_close.extend(evicted);
        (from_label, to_close)
    };

    close_labels(app, to_close);
    set_webview_progress(app, &from_label, true, false);

    let (label, _webview) = match create_page_webview(app, &window, url.clone(), true) {
        Ok(created) => created,
        Err(err) => {
            set_webview_progress(app, &from_label, false, true);
            return Err(err);
        }
    };

    let replaced_pending = {
        let state = app.state::<AppState>();
        let mut nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        nav.pending.replace(PendingLoad {
            label: label.clone(),
            url: url.to_string(),
            from_label,
            kind,
        })
    };
    if let Some(old_pending) = replaced_pending {
        if let Some(wv) = app.get_webview(&old_pending.label) {
            let _ = wv.close();
        }
    }

    // Hard safety timeout so a hanging resource never blocks swapping in.
    let app_timeout = app.clone();
    let label_timeout = label;
    std::thread::spawn(move || {
        std::thread::sleep(PENDING_LOAD_TIMEOUT);
        commit_pending(&app_timeout, &label_timeout);
    });
    Ok(())
}

/// Opens `url` in an invisible offscreen webview and swaps it in smoothly once
/// loading finishes.
fn open_new_page(app: &AppHandle, url: Url) -> Result<(), String> {
    let url_sync = {
        let state = app.state::<AppState>();
        let nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        nav.entries
            .get(nav.current)
            .filter(|e| e.alive)
            .map(|e| (nav.current, e.label.clone()))
    }
    .and_then(|(idx, label)| current_webview_url(app, &label).map(|u| (idx, u)));

    start_pending_load(app, url, PendingKind::NewPage, url_sync)
}

/// Back: switch to the previous stack page instantly when still alive, or
/// preload it offscreen with the loading bar if it was evicted.
fn go_back(app: &AppHandle, caller: &Webview) -> Result<(), String> {
    let cur_info = {
        let state = app.state::<AppState>();
        let nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        if nav.entries.is_empty() {
            return Ok(());
        }
        let from = nav.current;
        (from, nav.entries[from].label.clone(), nav.entries[from].alive)
    };
    let (from, from_label, from_alive) = cur_info;
    let synced_from_url = if from_alive {
        current_webview_url(app, &from_label)
    } else {
        None
    };

    if from == 0 {
        cancel_pending_if_active(app);
        let _ = caller.eval("history.back()");
        return Ok(());
    }

    let to = from - 1;
    let (target_label, target_url, target_alive) = {
        let state = app.state::<AppState>();
        let nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        let Some(target) = nav.entries.get(to) else {
            return Ok(());
        };
        (target.label.clone(), target.url.clone(), target.alive)
    };

    let target_exists = target_alive && app.get_webview(&target_label).is_some();
    if !target_exists {
        let parsed = Url::parse(&target_url).map_err(|e| e.to_string())?;
        return start_pending_load(
            app,
            parsed,
            PendingKind::ReloadAt(to),
            synced_from_url.map(|u| (from, u)),
        );
    }

    // Target is still alive: swap immediately with zero reload.
    let (cancelled_pending, to_close) = {
        let state = app.state::<AppState>();
        let mut nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        let cancelled = nav.pending.take().map(|p| p.label);
        if let Some(url) = synced_from_url {
            if let Some(entry) = nav.entries.get_mut(from) {
                entry.url = url;
                entry.last_used = Instant::now();
            }
        }
        if let Some(entry) = nav.entries.get_mut(to) {
            entry.last_used = Instant::now();
        }
        nav.current = to;
        let (evicted, _) = enforce_limits_locked(&mut nav, 0);
        (cancelled, evicted)
    };

    if let Ok(window) = main_window(app) {
        let show_wv = app.get_webview(&target_label);
        let hide_wv = app.get_webview(&from_label);
        set_webview_progress(app, &from_label, false, true);
        let _ = window.run_on_main_thread(move || {
            if let Some(wv) = show_wv {
                let _ = wv.show();
                let _ = wv.set_focus();
            }
            if let Some(old) = hide_wv {
                let _ = old.hide();
            }
        });
    }
    if let Some(pending_label) = cancelled_pending {
        if let Some(wv) = app.get_webview(&pending_label) {
            let _ = wv.close();
        }
    }
    close_labels(app, to_close);
    Ok(())
}

fn cancel_pending_if_active(app: &AppHandle) {
    let cancelled = {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let Ok(mut nav) = state.nav.lock() else {
            return;
        };
        nav.pending.take()
    };
    if let Some(pending) = cancelled {
        set_webview_progress(app, &pending.from_label, false, true);
        if let Some(wv) = app.get_webview(&pending.label) {
            let _ = wv.close();
        }
    }
}

/// Home: show the pinned home page and discard all other pages.
fn go_home(app: &AppHandle, caller: &Webview) -> Result<(), String> {
    let window = main_window(app)?;
    let caller_label = caller.label().to_string();
    let home_url = Url::parse(HOME_URL).map_err(|e| e.to_string())?;

    let (home_label, home_alive) = {
        let state = app.state::<AppState>();
        let nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        if nav.entries.is_empty() {
            return Ok(());
        }
        (nav.entries[0].label.clone(), nav.entries[0].alive)
    };
    let recreated = if home_alive && app.get_webview(&home_label).is_some() {
        None
    } else {
        Some(create_page_webview(app, &window, home_url.clone(), false)?)
    };

    let (old_cur_label, to_close, deferred_close, active_home_label) = {
        let state = app.state::<AppState>();
        let mut nav = state
            .nav
            .lock()
            .map_err(|_| "navegação indisponível".to_string())?;
        if nav.entries.is_empty() {
            return Ok(());
        }
        let cur = nav.current;
        let old_cur_label = (cur != 0)
            .then(|| nav.entries.get(cur).map(|e| e.label.clone()))
            .flatten();
        let mut to_close = Vec::new();
        let mut deferred_close = None;

        if let Some(pending) = nav.pending.take() {
            to_close.push(pending.label);
        }
        if nav.entries.len() > 1 {
            let dropped: Vec<NavEntry> = nav.entries.drain(1..).collect();
            for entry in dropped {
                if !entry.alive {
                    continue;
                }
                if cur != 0 && entry.label == caller_label {
                    deferred_close = Some(entry.label);
                } else {
                    to_close.push(entry.label);
                }
            }
        }
        nav.current = 0;

        let active_home_label = if let Some((new_label, _)) = &recreated {
            nav.entries[0] = NavEntry {
                label: new_label.clone(),
                url: HOME_URL.to_string(),
                alive: true,
                last_used: Instant::now(),
            };
            new_label.clone()
        } else {
            nav.entries[0].url = HOME_URL.to_string();
            nav.entries[0].last_used = Instant::now();
            nav.entries[0].label.clone()
        };
        (old_cur_label, to_close, deferred_close, active_home_label)
    };

    if let Some((_, webview)) = recreated {
        let _ = webview.set_focus();
    } else if let Some(webview) = app.get_webview(&active_home_label) {
        let need_nav = webview
            .url()
            .map(|u| u.as_str() != HOME_URL)
            .unwrap_or(false);
        if need_nav {
            let _ = webview.navigate(home_url);
        }
        set_webview_progress(app, &active_home_label, false, true);
        let _ = webview.show();
        let _ = webview.set_focus();
    }
    if let Some(old_label) = old_cur_label {
        set_webview_progress(app, &old_label, false, true);
        if let Some(old) = app.get_webview(&old_label) {
            let _ = old.hide();
        }
    }
    close_labels(app, to_close);
    if let Some(label) = deferred_close {
        let app_for_close = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            if let Some(webview) = app_for_close.get_webview(&label) {
                let _ = webview.close();
            }
        });
    }
    Ok(())
}

/* ------------------------------------------------------------------ */
/* Commands                                                            */
/* ------------------------------------------------------------------ */

#[tauri::command]
fn get_settings(state: tauri::State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

/* ------------------------------------------------------------------ */
/* Updater commands & UI sync                                          */
/* ------------------------------------------------------------------ */

#[tauri::command]
fn get_update_status(app: AppHandle, state: tauri::State<updater::UpdaterState>) -> updater::UpdateStatus {
    state.status(&app)
}

#[tauri::command]
fn check_updates_now(app: AppHandle) -> bool {
    updater::trigger_manual_check(&app)
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    updater::start_confirmed_install(&app)
}

/// Push ready-update state into a single overlay webview via its JS hook.
fn push_update_badge_to_webview(app: &AppHandle, wv: &Webview) {
    if let Some(state) = app.try_state::<updater::UpdaterState>() {
        let st = state.status(app);
        let ready = st.ready_version.is_some();
        let ver = st.ready_version.unwrap_or_default();
        let ver_js = serde_json::to_string(&ver).unwrap_or_else(|_| "\"\"".into());
        let _ = wv.eval(&format!(
            "window.__MISUITE_UPDATE_STATE__ && window.__MISUITE_UPDATE_STATE__({ready}, {ver_js});"
        ));
    }
}

/// Called by the updater whenever status changes: updates tray label and every
/// overlay's settings-gear badge / banner (settings window polls via IPC).
pub(crate) fn sync_update_ui(app: &AppHandle) {
    let Some(state) = app.try_state::<updater::UpdaterState>() else {
        return;
    };
    let st = state.status(app);
    if let Some(item) = UPDATE_MENU_ITEM.get() {
        let text = match &st.ready_version {
            Some(v) => format!("Atualizar para v{v}…"),
            None => "Verificar atualizações".to_string(),
        };
        let _ = item.set_text(&text);
    }
    let ready = st.ready_version.is_some();
    let ver = st.ready_version.unwrap_or_default();
    let ver_js = serde_json::to_string(&ver).unwrap_or_else(|_| "\"\"".into());
    let js = format!(
        "window.__MISUITE_UPDATE_STATE__ && window.__MISUITE_UPDATE_STATE__({ready}, {ver_js});"
    );
    for wv in app.webviews().into_values() {
        let _ = wv.eval(&js);
    }
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: tauri::State<AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let normalized = Settings {
        autostart: settings.autostart,
        close_to_tray: settings.close_to_tray,
    };
    persist_settings(&app, &normalized)?;
    apply_autostart(normalized.autostart)?;
    *state.settings.lock().unwrap() = normalized.clone();
    Ok(normalized)
}

/// Actions coming from the overlay injected into us.i.mi.com pages.
#[tauri::command]
async fn overlay_action(
    app: AppHandle,
    webview: Webview,
    action: String,
    url: Option<String>,
) -> Result<bool, String> {
    match action.as_str() {
        "minimize" => main_window(&app)?.minimize().map_err(|e| e.to_string())?,
        "toggleMaximize" => {
            let window = main_window(&app)?;
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize().map_err(|e| e.to_string())?;
            } else {
                window.maximize().map_err(|e| e.to_string())?;
            }
            return Ok(window.is_maximized().unwrap_or(false));
        }
        "close" => main_window(&app)?.close().map_err(|e| e.to_string())?,
        "drag" => main_window(&app)?.start_dragging().map_err(|e| e.to_string())?,
        "openSettings" => {
            // Show/build the settings window from a worker thread, like the
            // tray menu does, instead of blocking the IPC handler on window
            // creation. (The window is normally pre-created hidden in
            // setup, so this just unhides and reloads it.)
            let app2 = app.clone();
            std::thread::spawn(move || {
                if let Err(e) = show_settings(&app2) {
                    eprintln!("[MiSuiteClient] open settings failed: {e}");
                }
            });
        }
        "back" => go_back(&app, &webview)?,
        "home" => go_home(&app, &webview)?,
        "navigate" => {
            let raw = url.ok_or_else(|| "URL ausente".to_string())?;
            let parsed = Url::parse(&raw).map_err(|e| e.to_string())?;
            match parsed.scheme() {
                "http" | "https" => open_new_page(&app, parsed)?,
                _ => open_external(&parsed),
            }
        }
        "pageReady" => {
            let label = webview.label().to_string();
            commit_pending(&app, &label);
        }
        "syncUpdateBadge" => {
            push_update_badge_to_webview(&app, &webview);
        }
        _ => {}
    }
    Ok(false)
}

/// Generic window controls used by the local settings page.
#[tauri::command]
async fn window_action(app: AppHandle, label: String, action: String) -> Result<bool, String> {
    let Some(window) = app.get_webview_window(&label) else {
        return Ok(false);
    };
    match action.as_str() {
        "minimize" => window.minimize().map_err(|e| e.to_string())?,
        "toggleMaximize" => {
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize().map_err(|e| e.to_string())?;
            } else {
                window.maximize().map_err(|e| e.to_string())?;
            }
            return Ok(window.is_maximized().unwrap_or(false));
        }
        "close" => window.close().map_err(|e| e.to_string())?,
        "drag" => window.start_dragging().map_err(|e| e.to_string())?,
        "show" => {
            let _ = window.show();
            let _ = window.set_focus();
        }
        _ => {}
    }
    Ok(false)
}

#[tauri::command]
async fn clear_browsing_data(app: AppHandle) -> Result<(), String> {
    let window = main_window(&app)?;
    let state = app.state::<AppState>();
    let mut nav = state
        .nav
        .lock()
        .map_err(|_| "navegação indisponível".to_string())?;

    // WebView2's clear deletes cookies, storage, IndexedDB, cache and
    // service workers (i.e. it also ends the Mi Cloud session). All child
    // webviews share the same profile, so clearing from any of them is
    // enough. Settings in app config are untouched — use "Limpar dados do
    // app" for a full reset.
    if let Some(entry) = nav.entries.get(nav.current) {
        if entry.alive {
            if let Some(webview) = app.get_webview(&entry.label) {
                webview
                    .clear_all_browsing_data()
                    .map_err(|e| e.to_string())?;
            }
        }
    }

    // Drop every page (including any pending offscreen load) and start clean from Home.
    if let Some(pending) = nav.pending.take() {
        if let Some(webview) = app.get_webview(&pending.label) {
            let _ = webview.close();
        }
    }
    let old: Vec<NavEntry> = nav.entries.drain(..).collect();
    for entry in old {
        if entry.alive {
            if let Some(webview) = app.get_webview(&entry.label) {
                let _ = webview.close();
            }
        }
    }
    // Give Chromium a moment to finish clearing the profile before the
    // fresh Home page starts requesting cookies.
    std::thread::sleep(Duration::from_millis(500));

    let home_url = Url::parse(HOME_URL).map_err(|e| e.to_string())?;
    let (label, webview) = create_page_webview(&app, &window, home_url, false)?;
    nav.entries.push(NavEntry {
        label,
        url: HOME_URL.to_string(),
        alive: true,
        last_used: Instant::now(),
    });
    nav.current = 0;
    nav.hidden_since = None;
    let _ = webview.set_focus();
    Ok(())
}

#[tauri::command]
fn clear_app_data(app: AppHandle) -> Result<(), String> {
    // Destroy both windows, wipe the WebView2 profile + settings on a worker
    // thread (files are locked while WebView2 lives), then rebuild fresh.
    REBUILDING.store(true, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
        let _ = w.close();
    }
    if let Ok(w) = main_window(&app) {
        let _ = w.close();
    }

    let local_dir = app.path().app_local_data_dir().ok();
    let data_dir = app.path().app_data_dir().ok();
    let config_dir = app.path().app_config_dir().ok();
    let handle = app.clone();

    std::thread::spawn(move || {
        // Wait for the WebView2 browser process to release the profile
        // files (the window is gone, but teardown is asynchronous). Retry
        // until the folders are gone or we give up after a few seconds.
        let dirs: Vec<PathBuf> = [local_dir, data_dir, config_dir]
            .into_iter()
            .flatten()
            .collect();
        let mut pending = dirs.clone();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(500));
            if dirs.is_empty() {
                break;
            }
            pending.retain(|dir| {
                if !dir.exists() {
                    return false;
                }
                match std::fs::remove_dir_all(dir) {
                    Ok(()) => false,
                    Err(_) => true,
                }
            });
            if pending.is_empty() {
                break;
            }
        }
        if !pending.is_empty() {
            eprintln!("[MiSuiteClient] reset: could not fully remove {pending:?}");
        }
        static DEFAULT: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
        let defaults = DEFAULT.get_or_init(Settings::default).clone();
        if let Some(state) = handle.try_state::<AppState>() {
            *state.settings.lock().unwrap() = defaults;
        }
        let handle2 = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            let _ = apply_autostart(false);
            match build_main_window(&handle2, false) {
                Ok(window) => {
                    let _ = window.set_focus();
                    if let Err(e) = build_settings_window(&handle2, false) {
                        eprintln!("[MiSuiteClient] settings window pre-create failed: {e}");
                    }
                }
                Err(e) => {
                    eprintln!("[MiSuiteClient] rebuild after clear failed: {e}");
                    REBUILDING.store(false, Ordering::SeqCst);
                    handle2.exit(1);
                    return;
                }
            }
            REBUILDING.store(false, Ordering::SeqCst);
        });
    });
    Ok(())
}

/* ------------------------------------------------------------------ */
/* Tray                                                                */
/* ------------------------------------------------------------------ */

fn setup_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let open_item = MenuItemBuilder::with_id("open", "Abrir Mi Cloud").build(app)?;
    let settings_item = MenuItemBuilder::with_id("settings", "Configurações…").build(app)?;
    let updates_item = MenuItemBuilder::with_id("updates", "Verificar atualizações").build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", "Sair").build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&open_item)
        .item(&settings_item)
        .separator()
        .item(&updates_item)
        .separator()
        .item(&quit_item)
        .build()?;
    let _ = UPDATE_MENU_ITEM.set(updates_item);

    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("Mi Suite — us.i.mi.com")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "settings" => {
                show_main(app);
                // Creating a WebView2 window synchronously on the main thread
                // can deadlock; build it from a worker thread like the overlay
                // command does.
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = show_settings(&app) {
                        eprintln!("[MiSuiteClient] open settings failed: {e}");
                    }
                });
            }
            "updates" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = show_settings(&app) {
                        eprintln!("[MiSuiteClient] open settings from updates menu failed: {e}");
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
                        let _ = w.eval(
                            "window.__MISUITE_OPEN_UPDATES__ && window.__MISUITE_OPEN_UPDATES__()",
                        );
                    }
                    let ready = app
                        .try_state::<updater::UpdaterState>()
                        .map(|s| s.status(&app).ready_version.is_some())
                        .unwrap_or(false);
                    if !ready {
                        updater::trigger_manual_check(&app);
                    }
                });
            }
            "quit" => {
                FORCE_EXIT.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Ok(window) = main_window(app) {
                    if window.is_visible().unwrap_or(false)
                        && !window.is_minimized().unwrap_or(false)
                    {
                        let _ = window.hide();
                        if let Some(state) = app.try_state::<AppState>() {
                            if let Ok(mut nav) = state.nav.lock() {
                                nav.hidden_since = Some(Instant::now());
                            }
                        }
                    } else {
                        show_main(app);
                    }
                }
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        tray = tray.icon(icon);
    }
    tray.build(app)?;
    Ok(())
}

/* ------------------------------------------------------------------ */
/* Entry point                                                         */
/* ------------------------------------------------------------------ */

pub fn run() {
    let start_hidden = std::env::args().any(|a| a == "--hidden");
    let after_update = std::env::args().any(|a| a == "--after-update");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            force_foreground_main(app);
            let _ = args;
        }))
        .setup(move |app| {
            updater::clear_stale_flag(app.handle());
            app.manage(updater::UpdaterState::new());
            let settings = load_settings(app.handle());
            // Self-heal the autostart entry (exe path changes between builds).
            if settings.autostart {
                if let Err(e) = apply_autostart(true) {
                    eprintln!("[MiSuiteClient] autostart self-heal failed: {e}");
                }
            }
            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
                nav: Mutex::new(NavState {
                    entries: Vec::new(),
                    current: 0,
                    pending: None,
                    hidden_since: if start_hidden {
                        Some(Instant::now())
                    } else {
                        None
                    },
                }),
            });
            build_main_window(app.handle(), start_hidden)?;
            setup_tray(app.handle())?;
            // Pre-create the settings window hidden so opening it is instant
            // and does not depend on creating a WebView2 window from an IPC
            // handler at click time.
            if let Err(e) = build_settings_window(app.handle(), false) {
                eprintln!("[MiSuiteClient] settings window pre-create failed: {e}");
            }

            // Relaunched by the updater: bring the window to the front robustly,
            // re-asserting a few times while first paint and WebView2 settle.
            if after_update {
                let app_fg = app.handle().clone();
                force_foreground_main(&app_fg);
                std::thread::spawn(move || {
                    for delay_ms in [150u64, 700, 1500] {
                        std::thread::sleep(Duration::from_millis(delay_ms));
                        if REBUILDING.load(Ordering::SeqCst) || FORCE_EXIT.load(Ordering::SeqCst) {
                            break;
                        }
                        let app2 = app_fg.clone();
                        let _ = app_fg.run_on_main_thread(move || force_foreground_main(&app2));
                    }
                });
            }

            // Periodic eviction of unviewed pages (5 min TTL) and enforcement
            // of the 5 active redirected pages limit, keeping memory bounded.
            let gc_handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(NAV_SWEEP_INTERVAL);
                if REBUILDING.load(Ordering::SeqCst) || main_window(&gc_handle).is_err() {
                    continue;
                }
                run_eviction_sweep(&gc_handle);
            });

            // Mandatory GitHub update checks (every 2 hours + shortly after boot).
            updater::spawn_background_loop(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            overlay_action,
            window_action,
            clear_browsing_data,
            clear_app_data,
            get_update_status,
            check_updates_now,
            install_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Mi Suite");

    app.run(|app_handle, event| match event {
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if label == MAIN_LABEL => {
            let close_to_tray = current_settings(app_handle).close_to_tray;
            if !updater::is_updating(app_handle)
                && !FORCE_EXIT.load(Ordering::SeqCst)
                && !REBUILDING.load(Ordering::SeqCst)
                && close_to_tray
            {
                api.prevent_close();
                if let Ok(window) = main_window(app_handle) {
                    let _ = window.hide();
                }
                if let Some(state) = app_handle.try_state::<AppState>() {
                    if let Ok(mut nav) = state.nav.lock() {
                        nav.hidden_since = Some(Instant::now());
                    }
                }
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Resized(size),
            ..
        } if label == MAIN_LABEL && size.width > 0 && size.height > 0 => {
            let pending_label = app_handle
                .try_state::<AppState>()
                .and_then(|s| s.nav.lock().ok().and_then(|n| n.pending.as_ref().map(|p| p.label.clone())));
            if let Some(pl) = pending_label {
                if let Some(wv) = app_handle.get_webview(&pl) {
                    let offscreen_x = size.width.saturating_add(200) as i32;
                    let _ = wv.set_position(PhysicalPosition::new(offscreen_x, 0));
                    let _ = wv.set_size(size);
                }
            }
        }
        RunEvent::ExitRequested { api, .. } => {
            if REBUILDING.load(Ordering::SeqCst) {
                // Keep the event loop alive while the app data reset closes
                // the windows, wipes the profile and builds a fresh window.
                api.prevent_exit();
            } else if !FORCE_EXIT.load(Ordering::SeqCst)
                && !updater::is_updating(app_handle)
                && current_settings(app_handle).close_to_tray
            {
                api.prevent_exit();
            }
        }
        _ => {}
    });
}

// Automatic update checks against GitHub Releases (aarcanj0/misuiteclient).
//
// Behaviour (by design):
// - Checking every 2 hours is MANDATORY and always enabled (plus one check shortly
//   after startup and a manual "Verificar atualizações" button in Settings).
// - Downloads happen in the background and are cached in app_local_data_dir()/updates.
//   Integrity is verified with SHA-256 (from the GitHub asset `digest` field) before
//   anything is marked ready.
// - Installing ONLY happens after explicit user confirmation from the local Settings
//   window (`install_update` command, restricted to `settings` in capabilities).
// - Installation elevates only the installer process (one Windows UAC prompt) while a
//   non-elevated PowerShell helper waits, closes/relaunches Mi Suite as the normal user.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use winreg::enums::*;
use winreg::RegKey;

pub const CHECK_INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);
const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(25);
const TICK_INTERVAL: Duration = Duration::from_secs(20);
const API_TIMEOUT: Duration = Duration::from_secs(30);

const RELEASES_API: &str =
    "https://api.github.com/repos/aarcanj0/misuiteclient/releases?per_page=20";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatePhase {
    Idle,
    Checking,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatus {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub ready_version: Option<String>,
    pub tag_name: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_percent: u8,
    pub last_check_unix: u64,
    pub message: String,
    pub just_updated: Option<String>,
}

#[derive(Debug, Clone)]
struct ReadyInstaller {
    version: Version,
    tag: String,
    sha256_hex: String,
    file_path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingCacheFile {
    version: String,
    tag: String,
    asset_name: String,
    sha256: String,
    file_name: String,
}

struct Inner {
    phase: UpdatePhase,
    ready: Option<ReadyInstaller>,
    tag_name: Option<String>,
    message: String,
    last_check_unix: u64,
    next_check: Instant,
    just_updated: Option<String>,
}

pub struct UpdaterState {
    inner: Mutex<Inner>,
    downloaded_bytes: AtomicU64,
    total_bytes: AtomicU64,
    running: AtomicBool,
}

impl UpdaterState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                phase: UpdatePhase::Idle,
                ready: None,
                tag_name: None,
                message: "Verificação automática a cada 2 horas ativa.".to_string(),
                last_check_unix: 0,
                next_check: Instant::now() + STARTUP_CHECK_DELAY,
                just_updated: None,
            }),
            downloaded_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            running: AtomicBool::new(false),
        }
    }

    pub fn status(&self, app: &AppHandle) -> UpdateStatus {
        let current = effective_current_version(app);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let done = self.downloaded_bytes.load(Ordering::Relaxed);
        let total = self.total_bytes.load(Ordering::Relaxed);
        let pct = if total > 0 {
            ((done.min(total) * 100) / total) as u8
        } else {
            0
        };
        UpdateStatus {
            phase: inner.phase,
            current_version: current.to_string(),
            ready_version: inner.ready.as_ref().map(|r| r.version.to_string()),
            tag_name: inner
                .ready
                .as_ref()
                .map(|r| r.tag.clone())
                .or_else(|| inner.tag_name.clone()),
            downloaded_bytes: done,
            total_bytes: total,
            progress_percent: pct,
            last_check_unix: inner.last_check_unix,
            message: inner.message.clone(),
            just_updated: inner.just_updated.clone(),
        }
    }

    fn set_phase(&self, app: &AppHandle, phase: UpdatePhase, message: String) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.phase = phase;
            inner.message = message;
        }
        crate::sync_update_ui(app);
    }
}

/* ------------------------------------------------------------------ */
/* Helpers: versions, paths, hashes                                    */
/* ------------------------------------------------------------------ */

pub fn parse_tag_version(tag: &str) -> Option<Version> {
    let t = tag
        .trim()
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = Version::parse(t) {
        return Some(v);
    }
    let core = t.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    match parts.len() {
        1 if parts[0].chars().all(|c| c.is_ascii_digit()) => Version::parse(&format!("{core}.0.0")).ok(),
        2 if parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())) => {
            Version::parse(&format!("{core}.0")).ok()
        }
        _ => None,
    }
}

fn current_cargo_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(1, 0, 0))
}

/// Uses max(Cargo package version, installed MSI DisplayVersion from registry).
/// This also prevents an update loop if someone ships an installer whose MSI
/// ProductVersion is higher than Cargo.toml.
fn effective_current_version(_app: &AppHandle) -> Version {
    let cargo = current_cargo_version();
    match registry_display_version() {
        Some(v) if v > cargo => v,
        _ => cargo,
    }
}

fn find_install_location_in_uninstall(root_view_subkey: &str) -> Option<(String, String)> {
    let hkcu_or_machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let base = hkcu_or_machine.open_subkey(root_view_subkey).ok()?;
    for name in base.enum_keys().flatten() {
        let Ok(sub) = base.open_subkey(&name) else {
            continue;
        };
        let disp: String = sub.get_value("DisplayName").unwrap_or_default();
        if disp.trim().eq_ignore_ascii_case("Mi Suite") {
            let ver: String = sub.get_value("DisplayVersion").unwrap_or_default();
            let loc: String = sub.get_value("InstallLocation").unwrap_or_default();
            if !loc.trim().is_empty() || !ver.trim().is_empty() {
                return Some((ver, loc));
            }
        }
    }
    None
}

fn registry_display_version() -> Option<Version> {
    for key in [
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        if let Some((ver, _)) = find_install_location_in_uninstall(key) {
            if let Some(v) = parse_tag_version(&ver) {
                return Some(v);
            }
        }
    }
    None
}

fn resolve_app_exe_path() -> PathBuf {
    for key in [
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        if let Some((_, loc)) = find_install_location_in_uninstall(key) {
            if !loc.trim().is_empty() {
                let candidate = PathBuf::from(loc.trim()).join("mi-suite-client.exe");
                if candidate.exists() {
                    return candidate;
                }
            }
        }
    }
    // Fallback: read APPDIR stored by Advanced Installer under Manufacturer\ProductName.
    let hkcu = RegKey::predef(HKEY_LOCAL_MACHINE);
    for reg_path in [
        r"Software\WOW6432Node\aarcanj0\Mi Suite",
        r"Software\aarcanj0\Mi Suite",
    ] {
        if let Ok(k) = hkcu.open_subkey(reg_path) {
            if let Ok(p) = k.get_value::<String, _>("Path") {
                let candidate = PathBuf::from(p.trim()).join("mi-suite-client.exe");
                if candidate.exists() {
                    return candidate;
                }
            }
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mi-suite-client.exe"))
}

fn updates_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("pasta local do app indisponível: {e}"))?
        .join("updates");
    fs::create_dir_all(&dir).map_err(|e| format!("falha ao criar pasta de updates: {e}"))?;
    Ok(dir)
}

fn flag_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|d| d.join("updating.flag"))
}

pub fn is_updating(app: &AppHandle) -> bool {
    crate::FORCE_EXIT.load(Ordering::SeqCst)
        || flag_path(app).map(|p| p.exists()).unwrap_or(false)
}

pub fn clear_stale_flag(app: &AppHandle) {
    if let Some(p) = flag_path(app) {
        let _ = fs::remove_file(p);
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_digest(digest: &Option<String>) -> Option<String> {
    let raw = digest.as_ref()?.trim();
    let hex_part = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    if valid_sha256_hex(&hex_part) {
        Some(hex_part)
    } else {
        None
    }
}

/* ------------------------------------------------------------------ */
/* GitHub API                                                          */
/* ------------------------------------------------------------------ */

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

fn pick_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    let exes: Vec<&GhAsset> = assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
        .collect();
    exes
        .iter()
        .copied()
        .find(|a| a.name.to_ascii_lowercase().contains("setup"))
        .or_else(|| exes.first().copied())
}

fn build_client(timeout: Option<Duration>) -> Result<reqwest::blocking::Client, String> {
    let mut b = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(10))
        .user_agent(format!("MiSuite-Client/{}", env!("CARGO_PKG_VERSION")));
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| format!("falha ao criar cliente HTTP: {e}"))
}

fn fetch_latest_release(client: &reqwest::blocking::Client) -> Result<Option<(Version, GhRelease)>, String> {
    let resp = client
        .get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|e| format!("sem conexão com o GitHub ({e})"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("GitHub retornou HTTP {status}"));
    }
    let bytes = resp
        .bytes()
        .map_err(|e| format!("erro ao ler resposta do GitHub: {e}"))?;
    let releases: Vec<GhRelease> =
        serde_json::from_slice(&bytes).map_err(|e| format!("resposta inválida do GitHub: {e}"))?;
    Ok(select_best_release(releases, &current_cargo_version()))
}

/// Pure selection rule: highest non-draft, non-prerelease tag strictly greater than
/// both Cargo version and the installed MSI DisplayVersion (guards loops).
fn select_best_release(releases: Vec<GhRelease>, cargo_version: &Version) -> Option<(Version, GhRelease)> {
    let reg_version = registry_display_version();
    let min_floor = match reg_version {
        Some(v) if v > *cargo_version => v,
        _ => cargo_version.clone(),
    };
    releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| parse_tag_version(&r.tag_name).map(|v| (v, r)))
        .filter(|(v, _)| *v > min_floor)
        .max_by(|(a, _), (b, _)| a.cmp(b))
}

fn resolve_asset_sha256(
    client: &reqwest::blocking::Client,
    release: &GhRelease,
    asset: &GhAsset,
) -> Result<String, String> {
    if let Some(s) = parse_digest(&asset.digest) {
        return Ok(s);
    }
    // Fallback: a .sha256 checksum asset in the same release.
    if let Some(sum_asset) = release.assets.iter().find(|a| {
        let n = a.name.to_ascii_lowercase();
        n.ends_with(".sha256") || n.ends_with("sha256sum.txt") || n == "sha256sums"
    }) {
        let resp = client
            .get(&sum_asset.browser_download_url)
            .send()
            .map_err(|e| format!("falha ao baixar checksum SHA-256: {e}"))?;
        if resp.status().is_success() {
            if let Ok(text) = resp.text() {
                for tok in text.split_whitespace() {
                    let clean = tok.trim_start_matches('*').to_ascii_lowercase();
                    if valid_sha256_hex(&clean) {
                        return Ok(clean);
                    }
                }
            }
        }
    }
    Err("a release não informa hash SHA-256 para verificar o instalador".to_string())
}

/* ------------------------------------------------------------------ */
/* Download + cache                                                    */
/* ------------------------------------------------------------------ */

fn download_asset(
    app: &AppHandle,
    state: &UpdaterState,
    ver: &Version,
    tag: &str,
    asset: &GhAsset,
    sha256_hex: &str,
) -> Result<ReadyInstaller, String> {
    let dir = updates_dir(app)?;
    let safe_name: String = ver
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let file_name = format!("MiSuite-Setup-{safe_name}.exe");
    let final_path = dir.join(&file_name);
    let part_path = dir.join(format!("{file_name}.part"));
    let _ = fs::remove_file(&part_path);

    state
        .downloaded_bytes
        .store(0, Ordering::Relaxed);
    state.total_bytes.store(asset.size, Ordering::Relaxed);
    state.set_phase(
        app,
        UpdatePhase::Downloading,
        format!("Baixando versão {ver} em segundo plano…"),
    );

    // No overall timeout for file download: slow connections may take minutes.
    let dl_client = build_client(None)?;
    let mut resp = dl_client
        .get(&asset.browser_download_url)
        .send()
        .map_err(|e| format!("falha ao baixar o instalador: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download do instalador retornou HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len > 0 {
            state.total_bytes.store(len, Ordering::Relaxed);
        }
    }

    let result = (|| -> Result<(), String> {
        let mut file = File::create(&part_path).map_err(|e| format!("falha ao criar arquivo: {e}"))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = resp
                .read(&mut buf)
                .map_err(|e| format!("download interrompido: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("erro ao gravar instalador: {e}"))?;
            hasher.update(&buf[..n]);
            state.downloaded_bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        file.flush().map_err(|e| format!("erro ao finalizar arquivo: {e}"))?;
        drop(file);

        let actual = to_hex(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(sha256_hex) {
            let _ = fs::remove_file(&part_path);
            return Err("falha na verificação SHA-256 do instalador baixado".to_string());
        }

        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&part_path, &final_path).map_err(|e| format!("falha ao salvar instalador: {e}"))?;
        Ok(())
    })();

    if let Err(e) = result {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }

    // Remove older cached installers so disk usage stays bounded.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("MiSuite-Setup-") && name.ends_with(".exe") && name != file_name {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let cache_meta = PendingCacheFile {
        version: ver.to_string(),
        tag: tag.to_string(),
        asset_name: asset.name.clone(),
        sha256: sha256_hex.to_string(),
        file_name: file_name.clone(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&cache_meta) {
        let _ = fs::write(dir.join("pending.json"), json);
    }

    Ok(ReadyInstaller {
        version: ver.clone(),
        tag: tag.to_string(),
        sha256_hex: sha256_hex.to_string(),
        file_path: final_path,
    })
}

fn remove_cached_files(app: &AppHandle) {
    if let Ok(dir) = updates_dir(app) {
        let _ = fs::remove_file(dir.join("pending.json"));
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("MiSuite-Setup-") && name.ends_with(".exe") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

fn restore_cached(app: &AppHandle, state: &UpdaterState) {
    let dir = match updates_dir(app) {
        Ok(d) => d,
        Err(_) => return,
    };
    // Remove any leftover partial download from a previous process crash.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".part") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let Ok(text) = fs::read_to_string(dir.join("pending.json")) else {
        return;
    };
    let Ok(meta) = serde_json::from_str::<PendingCacheFile>(&text) else {
        let _ = fs::remove_file(dir.join("pending.json"));
        return;
    };
    let current = effective_current_version(app);
    let parsed = parse_tag_version(&meta.version);
    match parsed {
        Some(ver) if ver <= current => {
            // We already installed this (or a newer) version: clean cache and report.
            remove_cached_files(app);
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.just_updated = Some(current.to_string());
        }
        Some(ver) => {
            let path = dir.join(&meta.file_name);
            let ok = path.exists()
                && valid_sha256_hex(&meta.sha256)
                && sha256_file(&path)
                    .map(|h| h.eq_ignore_ascii_case(&meta.sha256))
                    .unwrap_or(false);
            if ok {
                let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.phase = UpdatePhase::Ready;
                inner.message = format!("Versão {} baixada e pronta para instalar.", ver);
                inner.tag_name = Some(meta.tag.clone());
                inner.ready = Some(ReadyInstaller {
                    version: ver,
                    tag: meta.tag,
                    sha256_hex: meta.sha256,
                    file_path: path,
                });
            } else {
                remove_cached_files(app);
            }
        }
        None => {
            let _ = fs::remove_file(dir.join("pending.json"));
        }
    }
}

/* ------------------------------------------------------------------ */
/* Check cycle + background 2-hour timer                               */
/* ------------------------------------------------------------------ */

struct RunningGuard<'a>(&'a AtomicBool);
impl<'a> Drop for RunningGuard<'a> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub fn trigger_manual_check(app: &AppHandle) -> bool {
    if is_updating(app) || crate::REBUILDING.load(Ordering::SeqCst) {
        return false;
    }
    let state = app.state::<UpdaterState>();
    if state.running.load(Ordering::SeqCst) {
        return false;
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        run_cycle(&app2);
    });
    true
}

fn run_cycle(app: &AppHandle) {
    let state = app.state::<UpdaterState>();
    if state
        .running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let _guard = RunningGuard(&state.running);

    state.set_phase(
        app,
        UpdatePhase::Checking,
        "Verificando atualizações no GitHub…".to_string(),
    );

    let result = (|| -> Result<Option<ReadyInstaller>, String> {
        let client = build_client(Some(API_TIMEOUT))?;
        let found = fetch_latest_release(&client)?;
        let Some((ver, release)) = found else {
            return Ok(None);
        };
        let Some(asset) = pick_asset(&release.assets) else {
            return Err(format!(
                "release {} não possui instalador .exe anexado",
                release.tag_name
            ));
        };
        let sha = resolve_asset_sha256(&client, &release, asset)?;

        // Reuse already-downloaded & verified installer for this exact version.
        let already = {
            let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.ready.as_ref().and_then(|r| {
                if r.version == ver
                    && r.file_path.exists()
                    && sha256_file(&r.file_path)
                        .map(|h| h.eq_ignore_ascii_case(&sha))
                        .unwrap_or(false)
                {
                    Some(r.clone())
                } else {
                    None
                }
            })
        };
        if let Some(r) = already {
            return Ok(Some(r));
        }

        let ready = download_asset(app, &state, &ver, &release.tag_name, asset, &sha)?;
        Ok(Some(ready))
    })();

    {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_check_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        inner.next_check = Instant::now() + CHECK_INTERVAL;
        inner.tag_name = None;

        match result {
            Ok(Some(ready)) => {
                inner.phase = UpdatePhase::Ready;
                inner.message = format!("Versão {} baixada e pronta para instalar.", ready.version);
                inner.tag_name = Some(ready.tag.clone());
                inner.ready = Some(ready);
            }
            Ok(None) => {
                inner.phase = UpdatePhase::Idle;
                inner.ready = None;
                let cur = effective_current_version(app);
                inner.message = format!("Você está na versão mais recente (v{cur}).");
            }
            Err(err) => {
                let ready_ver = inner.ready.as_ref().map(|r| r.version.to_string());
                if let Some(v) = ready_ver {
                    inner.phase = UpdatePhase::Ready;
                    inner.message = format!(
                        "Versão {} pronta para instalar. (Nova checagem falhou: {err})",
                        v
                    );
                } else {
                    inner.phase = UpdatePhase::Error;
                    inner.message = err;
                }
            }
        }
    }

    // Clean cache files if there is no ready update (or if the ready one differs).
    let has_ready = state
        .inner
        .lock()
        .map(|i| i.ready.is_some())
        .unwrap_or(false);
    if !has_ready {
        remove_cached_files(app);
    }

    crate::sync_update_ui(app);
}

pub fn spawn_background_loop(app: AppHandle) {
    std::thread::spawn(move || {
        clear_stale_flag(&app);
        let state = app.state::<UpdaterState>();
        restore_cached(&app, &state);
        crate::sync_update_ui(&app);

        loop {
            std::thread::sleep(TICK_INTERVAL);
            if is_updating(&app) || crate::REBUILDING.load(Ordering::SeqCst) {
                continue;
            }
            let due = state
                .inner
                .lock()
                .map(|i| Instant::now() >= i.next_check)
                .unwrap_or(false);
            if due {
                run_cycle(&app);
            }
        }
    });
}

/* ------------------------------------------------------------------ */
/* Confirmed installation                                              */
/* ------------------------------------------------------------------ */

const PS_HELPER_SCRIPT: &str = r#"
$ErrorActionPreference = 'Continue'
$installer = $env:MSU_INSTALLER
$script:appExe = $env:MSU_APPEXE
$targetPid = [int]$env:MSU_PID
$flagFile = $env:MSU_FLAG
$workDir = $env:MSU_UPDIR
$logFile = Join-Path $workDir 'install.log'

function Log($msg) {
  try {
    Add-Content -Path $logFile -Value ("[{0}] {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $msg) -Encoding UTF8
  } catch {}
}

function Resolve-AppExe {
  if ($script:appExe -and (Test-Path $script:appExe)) { return $script:appExe }
  $uninst = @(
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
    'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
  )
  $loc = Get-ItemProperty $uninst -ErrorAction SilentlyContinue |
    Where-Object { $_.DisplayName -eq 'Mi Suite' -and $_.InstallLocation } |
    Select-Object -First 1 -ExpandProperty InstallLocation
  if ($loc) {
    $alt = Join-Path $loc 'mi-suite-client.exe'
    if (Test-Path $alt) { $script:appExe = $alt; return $alt }
  }
  return $script:appExe
}

function Start-MiSuiteNormal {
  try {
    $exe = Resolve-AppExe
    if (Test-Path $exe) {
      $p = Start-Process -FilePath $exe -ArgumentList '--after-update' -WindowStyle Normal -PassThru
      Log ("Launched Mi Suite with --after-update (PID {0}) from {1}" -f $p.Id, $exe)
      return $p
    }
    Log "Executable not found for relaunch."
  } catch { Log "Relaunch error: $($_.Exception.Message)" }
  return $null
}

function Start-AppWithRetry {
  for ($attempt = 1; $attempt -le 3; $attempt++) {
    $proc = Start-MiSuiteNormal
    if ($proc) {
      Start-Sleep -Seconds 3
      $alive = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
      if ($alive) {
        Log ("App confirmed alive (PID {0}) after 3s on attempt {1}." -f $proc.Id, $attempt)
        return $true
      }
      Log ("Launched PID {0} exited within 3s (attempt {1})." -f $proc.Id, $attempt)
    }
    $other = Get-Process -Name 'mi-suite-client' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($other) {
      Log ("Existing mi-suite-client process is running (PID {0}); launch was delegated via single-instance." -f $other.Id)
      return $true
    }
  }
  Log "Could not keep Mi Suite running after relaunch attempts."
  return $false
}

function Stop-OrphanWebViews {
  try {
    $procs = Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue |
      Where-Object { $_.CommandLine -and $_.CommandLine.Contains('com.misuite.client\EBWebView') }
    $n = 0
    foreach ($wp in $procs) {
      try { Stop-Process -Id $wp.ProcessId -Force -ErrorAction Stop; $n++ } catch {}
    }
    if ($n -gt 0) { Log "Stopped $n leftover WebView2 processes from previous session." }
  } catch { Log "WebView2 cleanup skipped: $($_.Exception.Message)" }
}

Log "Update helper started (PID $PID). Waiting for app PID $targetPid to exit."
for ($i = 0; $i -lt 50; $i++) {
  if (-not (Get-Process -Id $targetPid -ErrorAction SilentlyContinue)) { break }
  Start-Sleep -Milliseconds 100
}

Get-Process -Name 'mi-suite-client' -ErrorAction SilentlyContinue | ForEach-Object {
  Log "Stopping lingering process $($_.Id)"
  try { Stop-Process -Id $_.Id -Force -ErrorAction Stop } catch {}
}
Start-Sleep -Milliseconds 500
Stop-OrphanWebViews
Start-Sleep -Milliseconds 500

$exitCode = 1
try {
  Log "Running installer with UAC: $installer"
  $p = Start-Process -FilePath $installer -ArgumentList '/exenoui /qn /norestart RUNAPPLICATION=0' -Verb RunAs -Wait -PassThru
  $exitCode = [int]$p.ExitCode
  Log "Installer exited with code $exitCode"
} catch {
  $exitCode = 1223
  Log "Installer elevation cancelled or failed: $($_.Exception.Message)"
}

if (Test-Path $flagFile) { Remove-Item $flagFile -Force -ErrorAction SilentlyContinue }

if ($exitCode -eq 0 -or $exitCode -eq 3010) {
  Start-Sleep -Seconds 2
  Get-Process -Name 'mi-suite-client' -ErrorAction SilentlyContinue | ForEach-Object {
    try { Stop-Process -Id $_.Id -Force -ErrorAction Stop } catch {}
  }
  Start-Sleep -Milliseconds 800
  Log "Install succeeded. Relaunching updated app in foreground."
  Start-AppWithRetry | Out-Null
} else {
  Log "Install failed or cancelled (code $exitCode). Relaunching existing version in foreground."
  Start-Sleep -Milliseconds 400
  Start-AppWithRetry | Out-Null
}
"#;

#[cfg(target_os = "windows")]
fn spawn_hidden_powershell(script_path: &Path, envs: &[(&str, &Path)]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ])
    .arg(script_path)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .creation_flags(CREATE_NO_WINDOW);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("falha ao iniciar auxiliar de atualização: {e}"))
}

pub fn start_confirmed_install(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<UpdaterState>();
    if state.running.load(Ordering::SeqCst) {
        return Err("Aguarde a verificação/download atual terminar.".to_string());
    }

    let ready = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.ready.clone()
    }
    .ok_or_else(|| "Nenhuma atualização pronta para instalar.".to_string())?;

    if !ready.file_path.exists() {
        remove_cached_files(app);
        state.set_phase(
            app,
            UpdatePhase::Idle,
            "Arquivo da atualização não foi encontrado. Verifique novamente.".to_string(),
        );
        return Err("Instalador baixado não encontrado; verifique novamente.".to_string());
    }

    // Re-verify SHA-256 immediately before running anything.
    let actual = sha256_file(&ready.file_path)
        .map_err(|e| format!("não foi possível conferir o instalador: {e}"))?;
    if !actual.eq_ignore_ascii_case(&ready.sha256_hex) {
        remove_cached_files(app);
        state.set_phase(
            app,
            UpdatePhase::Error,
            "Falha na integridade do instalador em cache. Verifique novamente.".to_string(),
        );
        return Err("SHA-256 inválido no instalador em cache; faça nova verificação.".to_string());
    }

    let app_exe = resolve_app_exe_path();
    let flag = flag_path(app).ok_or_else(|| "pasta local indisponível".to_string())?;
    let dir = updates_dir(app)?;

    state.set_phase(
        app,
        UpdatePhase::Installing,
        format!("Instalando versão {}… confirme a permissão do Windows (UAC).", ready.version),
    );

    // Mark forced update mode BEFORE closing windows so CloseRequested / ExitRequested
    // handlers never send us back to the system tray.
    let _ = fs::write(&flag, ready.version.to_string());
    crate::FORCE_EXIT.store(true, Ordering::SeqCst);

    // Write script with UTF-8 BOM so Windows PowerShell 5.1 reads it reliably.
    let script_path = dir.join("run-update.ps1");
    let mut script_bytes = Vec::with_capacity(PS_HELPER_SCRIPT.len() + 3);
    script_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    script_bytes.extend_from_slice(PS_HELPER_SCRIPT.as_bytes());
    if let Err(e) = fs::write(&script_path, &script_bytes) {
        clear_stale_flag(app);
        crate::FORCE_EXIT.store(false, Ordering::SeqCst);
        return Err(format!("falha ao gravar script de instalação: {e}"));
    }

    let pid_str = format!("{}", std::process::id());
    let envs: Vec<(&str, &Path)> = vec![
        ("MSU_INSTALLER", &ready.file_path),
        ("MSU_APPEXE", &app_exe),
        ("MSU_PID", Path::new(&pid_str)),
        ("MSU_FLAG", &flag),
        ("MSU_UPDIR", &dir),
    ];

    #[cfg(target_os = "windows")]
    if let Err(e) = spawn_hidden_powershell(&script_path, &envs) {
        clear_stale_flag(app);
        crate::FORCE_EXIT.store(false, Ordering::SeqCst);
        return Err(e);
    }

    // Close all webviews/windows on main thread, then exit for real.
    let app_to_exit = app.clone();
    let _ = app.run_on_main_thread(move || {
        for wv in app_to_exit.webviews().into_values() {
            let _ = wv.close();
        }
        for (_, win) in app_to_exit.windows() {
            let _ = win.close();
        }
        app_to_exit.exit(0);
    });

    Ok(())
}

/* ------------------------------------------------------------------ */
/* Unit tests                                                          */
/* ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_tag_formats() {
        assert_eq!(parse_tag_version("1.2"), Some(Version::new(1, 2, 0)));
        assert_eq!(parse_tag_version("1.2.0"), Some(Version::new(1, 2, 0)));
        assert_eq!(parse_tag_version("v1.3"), Some(Version::new(1, 3, 0)));
        assert_eq!(parse_tag_version("V2"), Some(Version::new(2, 0, 0)));
        assert_eq!(parse_tag_version(" 1.3.1 "), Some(Version::new(1, 3, 1)));
        assert_eq!(parse_tag_version(""), None);
        assert_eq!(parse_tag_version("beta"), None);
        assert_eq!(parse_tag_version("latest"), None);
    }

    #[test]
    fn compares_semver_numerically_not_lexically() {
        let v12 = parse_tag_version("1.2").unwrap();
        let v110 = parse_tag_version("1.10").unwrap();
        let v12_patch = parse_tag_version("1.2.1").unwrap();
        assert!(v110 > v12);
        assert!(v12_patch > v12);
        assert_eq!(parse_tag_version("v1.3").unwrap(), Version::parse("1.3.0").unwrap());
    }

    #[test]
    fn picks_setup_exe_asset_over_other_files() {
        let assets = vec![
            GhAsset {
                name: "checksums.txt".into(),
                size: 10,
                browser_download_url: "https://example.com/c".into(),
                digest: None,
            },
            GhAsset {
                name: "SomeTool.exe".into(),
                size: 100,
                browser_download_url: "https://example.com/tool".into(),
                digest: None,
            },
            GhAsset {
                name: "Mi.Suite-Setup-13.exe".into(),
                size: 200,
                browser_download_url: "https://example.com/setup".into(),
                digest: None,
            },
        ];
        let chosen = pick_asset(&assets).unwrap();
        assert_eq!(chosen.name, "Mi.Suite-Setup-13.exe");

        // Falls back to any .exe when none has "setup" in the name.
        let only = vec![GhAsset {
            name: "MiSuite13.EXE".into(),
            size: 10,
            browser_download_url: "https://example.com/a".into(),
            digest: None,
        }];
        assert_eq!(pick_asset(&only).unwrap().name, "MiSuite13.EXE");
        assert!(pick_asset(&assets[0..1]).is_none());
    }

    #[test]
    fn parses_and_validates_sha256_digests() {
        let good = "eb792994978f83c6a503dbe3030392ab4215f5daa461d3d533d7148da95e01d4";
        let d1 = Some(format!("sha256:{}", good.to_ascii_uppercase()));
        assert_eq!(parse_digest(&d1).as_deref(), Some(good));
        let d2 = Some(good.to_string());
        assert_eq!(parse_digest(&d2).as_deref(), Some(good));
        assert_eq!(parse_digest(&Some("sha256:abcd".to_string())), None);
        assert_eq!(parse_digest(&None), None);
        assert!(valid_sha256_hex(good));
        assert!(!valid_sha256_hex("zzzz"));
    }

    fn mk_release(tag: &str, draft: bool, prerelease: bool) -> GhRelease {
        GhRelease {
            tag_name: tag.to_string(),
            draft,
            prerelease,
            assets: Vec::new(),
        }
    }

    #[test]
    fn picks_highest_stable_release_strictly_above_current() {
        let releases = vec![
            mk_release("1.2", false, false),
            mk_release("2.0-beta", false, true), // prerelease ignored
            mk_release("9.9", true, false),      // draft ignored
            mk_release("1.3", false, false),
            mk_release("1.10", false, false),
            mk_release("random-tag", false, false),
        ];
        let cur = Version::new(1, 2, 0);
        let (v, rel) = select_best_release(releases, &cur).expect("expected an update");
        assert_eq!(v, Version::new(1, 10, 0));
        assert_eq!(rel.tag_name, "1.10");

        // Same version (e.g. installed 1.2 via tag "1.2") is never offered again.
        let same = vec![mk_release("1.2", false, false)];
        assert!(select_best_release(same, &Version::new(1, 2, 0)).is_none());
    }

    #[test]
    fn embedded_powershell_helper_is_valid() {
        assert!(PS_HELPER_SCRIPT.contains("/exenoui"));
        assert!(PS_HELPER_SCRIPT.contains("-Verb RunAs"));
        assert!(PS_HELPER_SCRIPT.contains("RUNAPPLICATION=0"));
        assert!(PS_HELPER_SCRIPT.contains("mi-suite-client.exe"));
        assert!(PS_HELPER_SCRIPT.contains("--after-update"));
        assert!(PS_HELPER_SCRIPT.contains("Start-AppWithRetry"));
    }

    /// Manual network check (run with `cargo test --lib -- --ignored live_github`):
    /// exercises real GitHub API, asset pick, digest parsing and redirect download.
    #[test]
    #[ignore]
    fn live_github_download_and_hash_check() {
        let client = build_client(Some(API_TIMEOUT)).expect("client");
        let resp = client
            .get(RELEASES_API)
            .header("Accept", "application/vnd.github+json")
            .send()
            .expect("send");
        assert!(resp.status().is_success());
        let bytes = resp.bytes().expect("body");
        let releases: Vec<GhRelease> = serde_json::from_slice(&bytes).expect("json");
        assert!(!releases.is_empty(), "expected at least one GitHub release");

        // Pick highest stable release regardless of current installed version.
        let best = releases
            .into_iter()
            .filter(|r| !r.draft && !r.prerelease)
            .filter_map(|r| parse_tag_version(&r.tag_name).map(|v| (v, r)))
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .expect("stable release with valid semver tag");
        let asset = pick_asset(&best.1.assets).expect("exe asset");
        let expected = resolve_asset_sha256(&client, &best.1, asset).expect("sha256");
        println!("Downloading {} ({}) -> sha256 {}", asset.name, asset.browser_download_url, expected);

        let dl_client = build_client(None).expect("dl client");
        let bin = dl_client.get(&asset.browser_download_url).send().expect("dl send").bytes().expect("dl bytes");
        assert_eq!(bin.len() as u64, asset.size, "downloaded size mismatch");
        let actual = to_hex(&Sha256::digest(&bin));
        assert_eq!(actual, expected, "SHA-256 mismatch on real download!");
    }
}

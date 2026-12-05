//! Live `recomplauncher.com` catalog client, ETag/Last-Modified offline cache,
//! multi-forge release fetcher (`/api/gh.php`, `/api/gl.php`, `/api/sf.php`, `/api/backup.php`,
//! direct GitHub fallback), and Windows x64/x86 asset picker.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config;

pub const CATALOG_BASE: &str = "https://recomplauncher.com";
pub const PC_CATALOG_URL: &str = "https://recomplauncher.com/pc-catalog.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ps5Compat {
    /// Confirmed by an embedded catalog manifest to have NO PC compiler step (prebuilt .exe or single-exe asset prep).
    VerifiedPs5,
    /// Catalog entry has no embedded manifest yet (`launcher: null`) — may work on PS5 or may ship a PC compiler inside the archive.
    Unverified,
    /// Confirmed to require external multi-process PC build/script (`ps2x_build`, `zig`, `clang`, `builder`, `python`, `.bat`).
    NeedsPcSetup,
}

impl Ps5Compat {
    pub fn is_known_pc_only(self) -> bool {
        self == Ps5Compat::NeedsPcSetup
    }

    pub fn is_verified_ps5(self) -> bool {
        self == Ps5Compat::VerifiedPs5
    }
}

/// True if a catalog Windows download asset is a Windows Setup/MSI installer or PC source-builder archive
/// that cannot install or compile inside PS5's single-process Wine runtime.
pub fn is_installer_or_builder_asset(raw: &str) -> bool {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    if low.ends_with(".msi") {
        return true;
    }
    if low.ends_with(".exe")
        && (low.contains("setup")
            || low.contains("installer")
            || low.contains("builder")
            || low.contains("install"))
    {
        return true;
    }
    low.contains("-builder")
        || low.contains("builder-")
        || low.contains("builder.")
        || low.contains("recompbuilder")
        || low.contains("-setup-")
        || low.contains("-setup.")
        || low.contains("_setup")
}

/// Returns true if a manifest `program` candidate list contains at least one native Windows `.exe`
/// that can execute inside PS5's single-process Wine runtime (no C++ source compiler, batch script, or Python wrapper).
pub fn is_ps5_runnable_programs(candidates: &[String]) -> bool {
    if candidates.is_empty() {
        return true;
    }
    candidates.iter().any(|raw| is_single_process_win_exe(raw))
}

/// Returns true if a `start.program` list contains a real playable Windows `.exe` (not a `*Setup.exe` / installer).
pub fn is_ps5_runnable_start_programs(candidates: &[String]) -> bool {
    if candidates.is_empty() {
        return true;
    }
    candidates.iter().any(|raw| {
        if !is_single_process_win_exe(raw) {
            return false;
        }
        let base = raw.trim().rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
        !base.ends_with("setup.exe")
            && !base.ends_with("installer.exe")
            && !base.contains("-setup")
            && !base.contains("setup-")
    })
}

/// Returns true if a manifest `prepare` step can run inside PS5's single-process Wine runtime
/// (not a C++ source compiler / toolchain builder that spawns clang/cmake/ninja/python/batch).
pub fn is_ps5_runnable_prepare(candidates: &[String], label: &str) -> bool {
    if !is_ps5_runnable_programs(candidates) {
        return false;
    }
    let lbl = label.to_ascii_lowercase();
    if lbl.contains("build ") && !lbl.contains("build assets") && !lbl.contains("build cache") {
        return false;
    }
    for marker in [
        "building ",
        "builds the",
        "recompiling",
        "compiling ",
        "compile ",
        "compiler",
        "build tools",
        "verify tools",
        "game code",
        "its code",
        "code is compiled",
        "compiles once",
    ] {
        if lbl.contains(marker) {
            return false;
        }
    }
    true
}

fn is_single_process_win_exe(raw: &str) -> bool {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if base.is_empty() {
        return false;
    }
    if base.contains("ps2x_build")
        || base.contains("builder")
        || base.contains("recompiler")
        || base.starts_with("python")
        || matches!(
            base.as_str(),
            "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
                | "bash" | "sh" | "cmake" | "cmake.exe" | "ninja" | "ninja.exe"
                | "make" | "make.exe" | "msbuild" | "msbuild.exe" | "docker" | "docker.exe"
        )
    {
        return false;
    }
    for bad_ext in [".bat", ".cmd", ".ps1", ".sh", ".py", ".appimage", ".app", ".command"] {
        if base.ends_with(bad_ext) {
            return false;
        }
    }
    base.ends_with(".exe") || !base.contains('.')
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CatalogApp {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub forge: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub blurb: String,
    #[serde(default)]
    pub needs: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub hero: String,
    #[serde(default)]
    pub systems: Vec<String>,
    #[serde(default)]
    pub assets: BTreeMap<String, Value>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub stars: u64,
    #[serde(default)]
    pub launcher: Option<Value>,
    #[serde(default)]
    pub files: Option<Value>,
    #[serde(default)]
    pub backup: bool,
}

impl CatalogApp {
    pub fn display_name(&self) -> &str {
        if !self.name.trim().is_empty() {
            self.name.trim()
        } else if !self.game.trim().is_empty() {
            self.game.trim()
        } else {
            &self.id
        }
    }

    pub fn supports_windows(&self) -> bool {
        if self.systems.is_empty() {
            return true;
        }
        self.systems.iter().any(|s| s.eq_ignore_ascii_case("windows"))
    }

    pub fn windows_asset_pattern(&self) -> Option<String> {
        let val = self.assets.get("windows")?;
        if let Some(s) = val.as_str() {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
        if let Some(arr) = val.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.trim().is_empty() {
                        return Some(s.trim().to_owned());
                    }
                }
            }
        }
        None
    }

    /// Direct URL + optional SHA-256 from `files.windows` (for direct/non-GitHub catalog items).
    pub fn direct_windows_file(&self) -> Option<(String, Option<String>, Option<String>)> {
        let win = self.files.as_ref()?.get("windows")?;
        let url = win.get("url")?.as_str()?.trim();
        if url.is_empty() {
            return None;
        }
        let sha = win
            .get("sha256")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let name = win
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some((url.to_owned(), sha, name))
    }

    pub fn cover_url(&self) -> String {
        for raw in [&self.cover, &self.icon, &self.hero] {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return trimmed.to_owned();
            }
            if trimmed.starts_with('/') {
                return format!("{CATALOG_BASE}{trimmed}");
            }
            return format!("{CATALOG_BASE}/{trimmed}");
        }
        String::new()
    }

    pub fn origin_bucket(&self) -> &'static str {
        let low = self.origin.trim().to_ascii_lowercase();
        if low.contains("n64") || low.contains("nintendo 64") {
            "N64"
        } else if low.contains("gamecube") || low.contains("wii") || low == "gc" {
            "GC / Wii"
        } else if low.contains("360") || low.contains("xbox") {
            "Xbox"
        } else if low.contains("ps2") || low.contains("playstation 2") {
            "PS2"
        } else if low.contains("ps1") || low.contains("psx") || low.contains("playstation") || low.contains("psp") {
            "PS1 / PSP"
        } else if low.contains("snes") || low.contains("nes") || low.contains("gba") || low.contains("gb") || low.contains("ds") {
            "Nintendo"
        } else if low.contains("pc") || low.contains("dos") || low.contains("win") {
            "PC"
        } else {
            "Other"
        }
    }

    /// Classify whether this catalog title is manifest-verified for PS5, unverified (no manifest in catalog),
    /// or known to require a PC C++/Zig/Python/Batch compiler or Windows Setup/MSI installer step.
    pub fn ps5_compat(&self) -> Ps5Compat {
        if let Some(pat) = self.windows_asset_pattern() {
            if is_installer_or_builder_asset(&pat) {
                return Ps5Compat::NeedsPcSetup;
            }
        }
        if let Some((url, _, name)) = self.direct_windows_file() {
            if name.as_deref().is_some_and(is_installer_or_builder_asset)
                || is_installer_or_builder_asset(&url)
            {
                return Ps5Compat::NeedsPcSetup;
            }
        }
        let Some(launcher) = &self.launcher else {
            return Ps5Compat::Unverified;
        };
        if let Some(prep) = launcher.get("prepare") {
            let prep_progs = extract_program_list(Some(prep)).unwrap_or_default();
            let prep_label = prep.get("label").and_then(Value::as_str).unwrap_or("");
            if !prep_progs.is_empty() && !is_ps5_runnable_prepare(&prep_progs, prep_label) {
                return Ps5Compat::NeedsPcSetup;
            }
        }
        if let Some(start_progs) = extract_program_list(launcher.get("start")) {
            if !start_progs.is_empty() && !is_ps5_runnable_start_programs(&start_progs) {
                return Ps5Compat::NeedsPcSetup;
            }
        }
        Ps5Compat::VerifiedPs5
    }

    /// True if the embedded manifest declares required user game files (ROM/ISO/folder).
    pub fn requires_original_copy(&self) -> bool {
        let Some(launcher) = &self.launcher else {
            return false;
        };
        if launcher.get("game").is_some_and(|v| !v.is_null()) {
            return true;
        }
        if let Some(arr) = launcher.get("inputs").and_then(Value::as_array) {
            return arr
                .iter()
                .any(|inp| !inp.get("optional").and_then(Value::as_bool).unwrap_or(false));
        }
        false
    }

    /// Number of visual settings declared in the embedded `recomplauncher.json` manifest.
    pub fn manifest_settings_count(&self) -> usize {
        self.launcher
            .as_ref()
            .and_then(|l| l.get("settings"))
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0)
    }
}

fn extract_program_list(section: Option<&Value>) -> Option<Vec<String>> {
    let prog = section?.get("program")?;
    if let Some(arr) = prog.as_array() {
        Some(
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    } else if let Some(s) = prog.as_str() {
        Some(vec![s.to_owned()])
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: Option<String>,
    pub browser_download_url: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Default)]
pub struct CatalogSnapshot {
    pub apps: Vec<CatalogApp>,
    pub offline: bool,
    pub status_note: String,
}

fn http_client(timeout_secs: u64) -> Result<Client, String> {
    Client::builder()
        .user_agent(format!("RecompLauncher-PS5/{}", config::APP_VERSION))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

fn catalog_cache_path() -> PathBuf {
    config::cache_dir().join("pc-catalog.json")
}

fn catalog_meta_path() -> PathBuf {
    config::cache_dir().join("pc-catalog.meta.json")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheTag {
    etag: Option<String>,
    modified: Option<String>,
}

fn parse_catalog_bytes(bytes: &[u8]) -> Result<Vec<CatalogApp>, String> {
    let val: Value = serde_json::from_slice(bytes).map_err(|e| format!("Invalid catalog JSON: {e}"))?;
    let list = if let Some(arr) = val.get("apps").and_then(Value::as_array) {
        arr.clone()
    } else if let Some(arr) = val.as_array() {
        arr.clone()
    } else {
        return Err("Catalog JSON has no apps array".into());
    };
    let mut apps = Vec::with_capacity(list.len());
    for item in list {
        if let Ok(app) = serde_json::from_value::<CatalogApp>(item) {
            if !app.id.trim().is_empty() && app.supports_windows() {
                apps.push(app);
            }
        }
    }
    Ok(apps)
}

/// Load cached catalog immediately from disk (instant startup even offline).
pub fn load_cached_catalog() -> Option<CatalogSnapshot> {
    let path = catalog_cache_path();
    let bytes = fs::read(&path).ok()?;
    let apps = parse_catalog_bytes(&bytes).ok()?;
    Some(CatalogSnapshot {
        apps,
        offline: true,
        status_note: "Cached catalog".into(),
    })
}

/// Fetch fresh `pc-catalog.json` with conditional `ETag` / `Last-Modified` and disk fallback.
pub fn fetch_catalog(force_refresh: bool) -> Result<CatalogSnapshot, String> {
    let cache_path = catalog_cache_path();
    let meta_path = catalog_meta_path();
    let client = http_client(20)?;

    let mut req = client.get(PC_CATALOG_URL);
    if !force_refresh && cache_path.is_file() {
        if let Ok(meta_bytes) = fs::read(&meta_path) {
            if let Ok(tag) = serde_json::from_slice::<CacheTag>(&meta_bytes) {
                if let Some(etag) = tag.etag {
                    req = req.header(IF_NONE_MATCH, etag);
                }
                if let Some(lm) = tag.modified {
                    req = req.header(IF_MODIFIED_SINCE, lm);
                }
            }
        }
    }

    match req.send() {
        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_MODIFIED => {
            if let Some(mut snap) = load_cached_catalog() {
                snap.offline = false;
                snap.status_note = "Up to date (304)".into();
                return Ok(snap);
            }
            Err("304 received but cache file missing".into())
        }
        Ok(resp) if resp.status().is_success() => {
            let tag = CacheTag {
                etag: resp
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                modified: resp
                    .headers()
                    .get(LAST_MODIFIED)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
            };
            let bytes = resp.bytes().map_err(|e| format!("Catalog read error: {e}"))?;
            let apps = parse_catalog_bytes(&bytes)?;
            let _ = fs::create_dir_all(config::cache_dir());
            let tmp = cache_path.with_extension("json.tmp");
            if fs::write(&tmp, &bytes).is_ok() {
                let _ = fs::rename(&tmp, &cache_path);
            }
            if let Ok(tag_bytes) = serde_json::to_vec(&tag) {
                let _ = fs::write(&meta_path, tag_bytes);
            }
            Ok(CatalogSnapshot {
                apps,
                offline: false,
                status_note: "Live catalog".into(),
            })
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            if let Some(mut snap) = load_cached_catalog() {
                snap.status_note = format!("Offline cache (HTTP {code})");
                return Ok(snap);
            }
            Err(format!("Catalog server returned HTTP {code}"))
        }
        Err(err) => {
            if let Some(mut snap) = load_cached_catalog() {
                snap.status_note = "Offline (using cached catalog)".into();
                return Ok(snap);
            }
            Err(format!("Cannot reach recomplauncher.com: {err}"))
        }
    }
}

/// Resolve the downloadable Windows release asset (URL, filename, version tag, optional SHA-256)
/// for a catalog entry, supporting GitHub/GitLab/SourceForge proxies, direct files, and backup mirror.
#[derive(Debug, Clone)]
pub struct ResolvedDownload {
    pub url: String,
    pub fallback_api_url: Option<String>,
    pub filename: String,
    pub version: String,
    pub expected_sha256: Option<String>,
    pub size: u64,
}

pub fn resolve_windows_download(app: &CatalogApp) -> Result<ResolvedDownload, String> {
    // 1. Direct catalog file entry (used by projects hosted outside GitHub Releases).
    if let Some((url, sha, name)) = app.direct_windows_file() {
        let filename = name.unwrap_or_else(|| filename_from_url(&url, &app.id));
        let version = if !app.version.trim().is_empty() {
            app.version.trim().to_owned()
        } else if !app.tag.trim().is_empty() {
            app.tag.trim().to_owned()
        } else {
            "latest".into()
        };
        return Ok(ResolvedDownload {
            url,
            fallback_api_url: None,
            filename,
            version,
            expected_sha256: sha,
            size: 0,
        });
    }

    let client = http_client(20)?;
    let releases = fetch_releases_for_app(&client, app)?;
    let pattern = app.windows_asset_pattern();

    // Prefer non-draft, non-prerelease releases first, then prereleases if that's all a project ships.
    for allow_pre in [false, true] {
        for rel in releases.iter().filter(|r| !r.draft && (allow_pre || !r.prerelease)) {
            if let Some(asset) = pick_windows_asset(&rel.assets, pattern.as_deref()) {
                let sha = parse_sha256_digest(asset.digest.as_deref());
                let ver = if !rel.tag_name.trim().is_empty() {
                    rel.tag_name.trim().to_owned()
                } else {
                    app.version.clone()
                };
                return Ok(ResolvedDownload {
                    url: asset.browser_download_url.clone(),
                    fallback_api_url: asset.url.clone(),
                    filename: asset.name.clone(),
                    version: ver,
                    expected_sha256: sha,
                    size: asset.size,
                });
            }
        }
    }

    // 2. Fallback to recomplauncher.com backup mirror if flagged in catalog.
    if app.backup {
        let backup_url = format!("{CATALOG_BASE}/api/backup.php?id={}", url_encode(&app.id));
        if let Ok(resp) = client.get(&backup_url).send() {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>() {
                    if let Some(url) = val.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let name = val
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| filename_from_url(url, &app.id));
                        let sha = val
                            .get("sha256")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        return Ok(ResolvedDownload {
                            url: url.to_owned(),
                            fallback_api_url: None,
                            filename: name,
                            version: app.version.clone(),
                            expected_sha256: sha,
                            size: val.get("size").and_then(Value::as_u64).unwrap_or(0),
                        });
                    }
                }
            }
        }
    }

    Err(format!(
        "No Windows x64/x86 release build found for {}",
        app.display_name()
    ))
}

fn fetch_releases_for_app(client: &Client, app: &CatalogApp) -> Result<Vec<Release>, String> {
    let repo = app.repo.trim();
    if repo.is_empty() {
        return Err("Catalog entry has no repository or direct download".into());
    }
    let forge = app.forge.trim().to_ascii_lowercase();
    let encoded_repo = url_encode(repo);

    let mut endpoints = Vec::new();
    match forge.as_str() {
        "gitlab" => {
            endpoints.push(format!("{CATALOG_BASE}/api/gl.php?repo={encoded_repo}"));
        }
        "sourceforge" | "sf" => {
            endpoints.push(format!("{CATALOG_BASE}/api/sf.php?repo={encoded_repo}"));
        }
        _ => {
            endpoints.push(format!("{CATALOG_BASE}/api/gh.php?repo={encoded_repo}"));
            if repo.contains('/') && !repo.contains("://") {
                endpoints.push(format!("https://api.github.com/repos/{repo}/releases?per_page=10"));
            }
        }
    }

    let mut last_err = String::from("No release endpoints succeeded");
    for endpoint in endpoints {
        match client.get(&endpoint).send() {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(val) = resp.json::<Value>() {
                    let arr = if let Some(a) = val.as_array() {
                        Some(a.clone())
                    } else {
                        val.get("releases").and_then(Value::as_array).cloned()
                    };
                    if let Some(items) = arr {
                        let parsed: Vec<Release> = items
                            .into_iter()
                            .filter_map(|v| serde_json::from_value::<Release>(v).ok())
                            .collect();
                        if !parsed.is_empty() {
                            return Ok(parsed);
                        }
                    }
                }
            }
            Ok(resp) => {
                last_err = format!("Release API HTTP {}", resp.status().as_u16());
            }
            Err(e) => {
                last_err = format!("Release lookup failed: {e}");
            }
        }
    }
    Err(last_err)
}

fn parse_sha256_digest(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    let hex_part = s.strip_prefix("sha256:").unwrap_or(s).trim();
    if hex_part.len() == 64 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex_part.to_ascii_lowercase())
    } else {
        None
    }
}

fn filename_from_url(url: &str, fallback_id: &str) -> String {
    let base = url.split('?').next().unwrap_or(url);
    let last = base.rsplit('/').next().unwrap_or("");
    if !last.is_empty() && last.contains('.') {
        last.to_owned()
    } else {
        format!("{fallback_id}.zip")
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ---- Wildcard & Windows x64/x86 asset matching -----------------------------

pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn name_words(name: &str) -> Vec<String> {
    name.to_ascii_lowercase()
        .replace("x86_64", "x64")
        .replace("x86-64", "x64")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn archive_kind(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    for (end, k) in [
        (".tar.gz", "tar.gz"),
        (".tgz", "tar.gz"),
        (".tar.xz", "tar.xz"),
        (".txz", "tar.xz"),
        (".tar.zst", "tar.zst"),
        (".tzst", "tar.zst"),
        (".zip", "zip"),
        (".7z", "7z"),
        (".rar", "rar"),
        (".exe", "exe"),
    ] {
        if n.ends_with(end) {
            return Some(k);
        }
    }
    None
}

fn is_non_build(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    for bad_end in [".sha256", ".sig", ".asc", ".pdb", ".apk", ".ipa", ".dmg", ".appimage", ".deb", ".rpm", ".flatpak", ".nsp", ".nro", ".vpk", ".pkg", ".msi"] {
        if n.ends_with(bad_end) {
            return true;
        }
    }
    let w = name_words(&n);
    w.iter().any(|x| {
        matches!(
            x.as_str(),
            "symbols" | "pdb" | "debug" | "dbg" | "source" | "sources" | "src"
                | "devel" | "toolchain" | "sdk" | "arm64" | "aarch64" | "arm" | "armhf" | "armv7"
                | "macos" | "darwin" | "osx" | "apple" | "linux" | "ubuntu" | "debian" | "steamdeck"
                | "android" | "switch" | "nx" | "ios" | "vita" | "psp" | "3ds" | "wiiu"
        )
    })
}

fn score_windows_asset(name: &str) -> Option<i32> {
    let kind = archive_kind(name)?;
    if is_non_build(name) {
        return None;
    }
    let w = name_words(name);
    let has = |list: &[&str]| w.iter().any(|x| list.contains(&x.as_str()));
    let has_win = has(&["windows", "win", "win64", "win32", "msvc", "mingw", "pc"]);
    // Tarballs on Windows only count if explicitly tagged for Windows
    if matches!(kind, "tar.gz" | "tar.xz" | "tar.zst") && !has_win {
        return None;
    }

    let mut score = 0i32;
    if has_win {
        score += 50;
    }
    if has(&["x64", "amd64", "win64", "64bit"]) {
        score += 25;
    } else if has(&["x86", "win32", "32bit", "i686"]) {
        score += 10;
    }
    match kind {
        "zip" => score += 20,
        "7z" | "rar" => score += 16,
        "tar.gz" | "tar.xz" | "tar.zst" => score += 12,
        "exe" => score += 6,
        _ => {}
    }
    if has(&["portable", "standalone", "release"]) {
        score += 8;
    }
    if has(&["installer", "setup", "server", "dedicated", "headless", "tools", "editor"]) {
        score -= 25;
    }
    Some(score)
}

/// Choose the best Windows x64/x86 build from a release's assets.
pub fn pick_windows_asset<'a>(assets: &'a [ReleaseAsset], pattern: Option<&str>) -> Option<&'a ReleaseAsset> {
    if let Some(pat) = pattern {
        let mut matched: Vec<(&ReleaseAsset, i32)> = assets
            .iter()
            .filter(|a| wildcard_match(pat, &a.name) && !is_non_build(&a.name))
            .filter_map(|a| Some((a, score_windows_asset(&a.name).unwrap_or(10))))
            .collect();
        matched.sort_by(|a, b| b.1.cmp(&a.1));
        if let Some((best, _)) = matched.first() {
            return Some(*best);
        }
    }

    let mut scored: Vec<(&ReleaseAsset, i32)> = assets
        .iter()
        .filter_map(|a| Some((a, score_windows_asset(&a.name)?)))
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1));
    scored.first().map(|(a, _)| *a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            size: 1024,
            digest: None,
            browser_download_url: format!("https://example.invalid/{name}"),
            url: None,
        }
    }

    #[test]
    fn picks_windows_x64_zip_over_linux_macos_and_arm64() {
        let assets = vec![
            asset("Zelda64Recompiled-v1.2.2-Linux-X64.tar.gz"),
            asset("Zelda64Recompiled-v1.2.2-macOS-Universal.dmg"),
            asset("Zelda64Recompiled-v1.2.2-Windows-ARM64.zip"),
            asset("Zelda64Recompiled-v1.2.2-Windows-X64-Symbols.pdb"),
            asset("Zelda64Recompiled-v1.2.2-Windows-X64.zip"),
        ];
        let picked = pick_windows_asset(&assets, Some("Zelda64Recompiled-*-Windows*.zip")).unwrap();
        assert_eq!(picked.name, "Zelda64Recompiled-v1.2.2-Windows-X64.zip");
    }

    #[test]
    fn falls_back_to_scoring_when_pattern_misses() {
        let assets = vec![
            asset("Game-1.0-linux-x86_64.AppImage"),
            asset("Game-1.0-win64.7z"),
            asset("Game-1.0-win32.zip"),
        ];
        let picked = pick_windows_asset(&assets, Some("OldName-*.zip")).unwrap();
        assert_eq!(picked.name, "Game-1.0-win64.7z");
    }

    #[test]
    fn wildcard_matching_is_case_insensitive() {
        assert!(wildcard_match("StarFox*-Win*.zip", "starfox64-v2-win64.ZIP"));
        assert!(!wildcard_match("*-Linux.tar.gz", "Game-Win64.zip"));
    }

    #[test]
    fn ps5_compat_distinguishes_standalone_single_exe_prepare_and_pc_builders() {
        let mut standalone = CatalogApp::default();
        assert_eq!(standalone.ps5_compat(), Ps5Compat::Unverified);

        let mut single_exe_prep = CatalogApp::default();
        single_exe_prep.launcher = Some(serde_json::json!({
            "prepare": { "program": ["reblue.AppImage", "reblue.exe"], "args": ["--prepare-content"] },
            "start": { "program": ["reblue.exe"] }
        }));
        assert_eq!(single_exe_prep.ps5_compat(), Ps5Compat::VerifiedPs5);

        let mut ps2x = CatalogApp::default();
        ps2x.launcher = Some(serde_json::json!({
            "prepare": { "program": ["ps2x_build.exe"], "args": ["--prepare"] },
            "start": { "program": ["ps2x_build.exe"] }
        }));
        assert_eq!(ps2x.ps5_compat(), Ps5Compat::NeedsPcSetup);

        let mut bat_prep = CatalogApp::default();
        bat_prep.launcher = Some(serde_json::json!({
            "prepare": { "program": ["extract.bat"] },
            "start": { "program": ["game.exe"] }
        }));
        assert_eq!(bat_prep.ps5_compat(), Ps5Compat::NeedsPcSetup);

        let mut py_prep = CatalogApp::default();
        py_prep.launcher = Some(serde_json::json!({
            "prepare": { "program": ["python.exe"], "args": ["extract.py"] },
            "start": { "program": ["game.exe"] }
        }));
        assert_eq!(py_prep.ps5_compat(), Ps5Compat::NeedsPcSetup);

        let mut heylisten = CatalogApp::default();
        heylisten.launcher = Some(serde_json::json!({
            "prepare": { "program": ["HeyListenBuilder.exe"], "label": "Building the game from your copy (30 to 60 minutes)" },
            "start": { "program": ["HeyListenBuilder-Setup.exe"] }
        }));
        assert_eq!(heylisten.ps5_compat(), Ps5Compat::NeedsPcSetup);

        let mut asset_prep = CatalogApp::default();
        asset_prep.launcher = Some(serde_json::json!({
            "prepare": { "program": ["skate3.exe"], "label": "Game files from your disc" },
            "start": { "program": ["skate3.exe"] }
        }));
        assert_eq!(asset_prep.ps5_compat(), Ps5Compat::VerifiedPs5);

        let mut pla_setup = CatalogApp::default();
        pla_setup.assets.insert("windows".into(), serde_json::json!("PLARecompSetup.exe"));
        pla_setup.launcher = Some(serde_json::json!({
            "start": { "program": ["PLA.exe"] }
        }));
        assert_eq!(pla_setup.ps5_compat(), Ps5Compat::NeedsPcSetup);

        let mut nx2_setup = CatalogApp::default();
        nx2_setup.assets.insert("windows".into(), serde_json::json!("NX2navi-Setup-*.exe"));
        assert_eq!(nx2_setup.ps5_compat(), Ps5Compat::NeedsPcSetup);

        standalone.launcher = Some(serde_json::json!({
            "game": { "kind": "iso" },
            "settings": [{ "id": "fps", "label": "60 FPS" }]
        }));
        assert!(standalone.requires_original_copy());
        assert_eq!(standalone.manifest_settings_count(), 1);
    }
}

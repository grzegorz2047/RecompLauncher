//! PS5 storage paths, UI preferences, prospero-win profile sync, and diagnostics helpers.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::Lang;

pub const TITLE_ID: &str = "PPSA83603";
pub const PS5_STORAGE_ROOT: &str = r"Z:\data\homebrew\PPSA83603";
pub const APP_DIR_WIN: &str = r"C:\RecompLauncher";
pub const LIBRARY_PROFILE_ID: &str = "recomplauncher-library";
pub const GAME_PROFILE_ID: &str = "recomplauncher-game";
pub const LIBRARY_WINDOW_FLAG: &str = "library-window.flag";
pub const STARTUP_PROBLEM_FILE: &str = "RECOMPLAUNCHER-PROBLEM.txt";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Root directory for PS5 writable app data (`/data/homebrew/PPSA83603` via Wine `Z:\`).
/// Falls back to `%LOCALAPPDATA%\RecompLauncherPS5` or `./.rl-ps5-data` when running on desktop Windows.
pub fn storage_root_dir() -> PathBuf {
    let ps5 = PathBuf::from(PS5_STORAGE_ROOT);
    if ps5.join("profiles").is_dir() || ps5.is_dir() {
        return ps5;
    }
    if let Ok(override_root) = std::env::var("RECOMPLAUNCHER_PS5_ROOT") {
        let trimmed = override_root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("RecompLauncherPS5");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".rl-ps5-data")
}

/// Directory holding `recomp-launcher-ps5.exe`, `games/`, `cache/`, `installed.json`, etc.
pub fn app_dir() -> PathBuf {
    let ps5_app = PathBuf::from(APP_DIR_WIN);
    if ps5_app.is_dir() {
        return ps5_app;
    }
    storage_root_dir().join("app")
}

pub fn default_games_dir() -> PathBuf {
    app_dir().join("games")
}

pub fn cache_dir() -> PathBuf {
    app_dir().join("cache")
}

pub fn art_cache_dir() -> PathBuf {
    cache_dir().join("art")
}

pub fn saves_backup_dir() -> PathBuf {
    app_dir().join("saves-backups")
}

pub fn uploads_dir() -> PathBuf {
    // Prefer external drive D:\recomps-uploads if mounted, else C:\RecompLauncher\uploads
    let ext = PathBuf::from(r"D:\recomps-uploads");
    if Path::new(r"D:\").is_dir() {
        let _ = fs::create_dir_all(&ext);
        if ext.is_dir() {
            return ext;
        }
    }
    let fallback = app_dir().join("uploads");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn installed_db_path() -> PathBuf {
    app_dir().join("installed.json")
}

pub fn paths_file() -> PathBuf {
    app_dir().join("game_paths.txt")
}

pub fn ui_settings_file() -> PathBuf {
    app_dir().join("ui_settings.toml")
}

pub fn runtime_profile_file() -> PathBuf {
    storage_root_dir()
        .join("profiles")
        .join(format!("{LIBRARY_PROFILE_ID}.profile"))
}

pub fn ensure_base_dirs() {
    for dir in [
        app_dir(),
        default_games_dir(),
        cache_dir(),
        art_cache_dir(),
        cache_dir().join("library"),
        cache_dir().join("game"),
        saves_backup_dir(),
    ] {
        let _ = fs::create_dir_all(dir);
    }
}

#[derive(Debug, Clone)]
pub struct UiSettings {
    pub language: Lang,
    pub install_root: String,
    pub auto_backup_saves: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            language: Lang::En,
            install_root: default_games_dir().to_string_lossy().into_owned(),
            auto_backup_saves: true,
        }
    }
}

pub fn load_ui_settings(path: &Path) -> UiSettings {
    let mut s = UiSettings::default();
    let Ok(raw) = fs::read_to_string(path) else {
        return s;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"');
        match key {
            "language" => s.language = Lang::parse(val),
            "install_root" if !val.is_empty() => s.install_root = val.to_owned(),
            "auto_backup_saves" => s.auto_backup_saves = matches!(val, "true" | "1" | "yes"),
            _ => {}
        }
    }
    s
}

pub fn save_ui_settings(path: &Path, s: &UiSettings) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = format!(
        "# RecompLauncher PS5 UI settings\n\
         language = \"{}\"\n\
         install_root = \"{}\"\n\
         auto_backup_saves = {}\n",
        s.language.code(),
        s.install_root.replace('"', ""),
        if s.auto_backup_saves { "true" } else { "false" },
    );
    fs::write(path, body)
}

/// Candidate install roots offered in Settings (internal C:, external D:, USB E:, /data F:).
pub fn candidate_install_roots() -> Vec<String> {
    let mut out = vec![default_games_dir().to_string_lossy().into_owned()];
    for candidate in [r"D:\recomps", r"E:\recomps", r"F:\recomps"] {
        let drive = &candidate[..3];
        if Path::new(drive).is_dir() && !out.iter().any(|p| p.eq_ignore_ascii_case(candidate)) {
            out.push(candidate.to_owned());
        }
    }
    out
}

pub fn load_or_init_paths(path: &Path) -> Vec<String> {
    if let Ok(raw) = fs::read_to_string(path) {
        let parsed: Vec<String> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let defaults = vec![
        default_games_dir().to_string_lossy().into_owned(),
        r"D:\recomps".to_owned(),
        r"E:\recomps".to_owned(),
        r"F:\recomps".to_owned(),
    ];
    let _ = save_paths(path, &defaults);
    defaults
}

pub fn save_paths(path: &Path, paths: &[String]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut body = String::from("# RecompLauncher PS5 scan folders (one Windows path per line)\n");
    for p in paths {
        let clean = p.trim();
        if !clean.is_empty() {
            body.push_str(clean);
            body.push('\n');
        }
    }
    fs::write(path, body)
}

// ---- prospero-win runtime profile settings sync ----------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemoteInput {
    #[default]
    Off,
    Sender,
    Browser,
    Both,
}

impl RemoteInput {
    pub fn code(self) -> &'static str {
        match self {
            RemoteInput::Off => "off",
            RemoteInput::Sender => "sender",
            RemoteInput::Browser => "browser",
            RemoteInput::Both => "both",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sender" | "txin" => RemoteInput::Sender,
            "browser" | "web" => RemoteInput::Browser,
            "both" | "all" => RemoteInput::Both,
            _ => RemoteInput::Off,
        }
    }

    pub fn next(self) -> Self {
        match self {
            RemoteInput::Off => RemoteInput::Browser,
            RemoteInput::Browser => RemoteInput::Sender,
            RemoteInput::Sender => RemoteInput::Both,
            RemoteInput::Both => RemoteInput::Off,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            RemoteInput::Off => RemoteInput::Both,
            RemoteInput::Both => RemoteInput::Sender,
            RemoteInput::Sender => RemoteInput::Browser,
            RemoteInput::Browser => RemoteInput::Off,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RemoteInputStatus {
    pub url: String,
    pub pin: String,
    pub active: bool,
}

pub fn read_remote_input_status() -> Option<RemoteInputStatus> {
    let raw = fs::read_to_string(storage_root_dir().join("remote_input_status.txt")).ok()?;
    let mut out = RemoteInputStatus::default();
    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "url" => out.url = v.trim().to_owned(),
            "pin" => out.pin = v.trim().to_owned(),
            "active" | "connected" => out.active = matches!(v.trim(), "1" | "true" | "yes"),
            _ => {}
        }
    }
    Some(out)
}

fn read_profile_key(profile_path: &Path, section: &str, key: &str) -> Option<String> {
    let raw = fs::read_to_string(profile_path).ok()?;
    let mut in_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let name = &trimmed[1..trimmed.len() - 1];
            in_section = name.eq_ignore_ascii_case(section);
            continue;
        }
        if in_section {
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    return Some(v.trim().to_owned());
                }
            }
        }
    }
    None
}

pub fn write_profile_key(profile_path: &Path, section: &str, key: &str, value: &str) -> io::Result<()> {
    let raw = fs::read_to_string(profile_path).unwrap_or_default();
    let mut lines: Vec<String> = raw.lines().map(str::to_owned).collect();
    let mut in_section = false;
    let mut section_found = false;
    let mut key_written = false;
    let mut insert_idx = lines.len();

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_section && !key_written {
                insert_idx = idx;
            }
            let name = &trimmed[1..trimmed.len() - 1];
            in_section = name.eq_ignore_ascii_case(section);
            if in_section {
                section_found = true;
                insert_idx = idx + 1;
            }
            continue;
        }
        if in_section {
            if !trimmed.is_empty() && !trimmed.starts_with(';') && !trimmed.starts_with('#') {
                if let Some((k, _)) = trimmed.split_once('=') {
                    if k.trim().eq_ignore_ascii_case(key) {
                        *line = format!("{key} = {value}");
                        key_written = true;
                        break;
                    }
                }
                insert_idx = idx + 1;
            }
        }
    }

    if !key_written {
        if section_found {
            lines.insert(insert_idx.min(lines.len()), format!("{key} = {value}"));
        } else {
            if !lines.is_empty() && !lines.last().unwrap().is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(format!("{key} = {value}"));
        }
    }

    if let Some(parent) = profile_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = lines.join("\n");
    out.push('\n');
    fs::write(profile_path, out)
}

pub fn read_framegen_setting(profile_path: &Path) -> u8 {
    match read_profile_key(profile_path, "display", "framegen")
        .unwrap_or_default()
        .as_str()
    {
        "2" => 2,
        "3" => 3,
        "4" => 4,
        _ => 0,
    }
}

pub fn write_framegen_setting(profile_path: &Path, fg: u8) -> io::Result<()> {
    let val = match fg {
        2 => "2",
        3 => "3",
        4 => "4",
        _ => "off",
    };
    write_profile_key(profile_path, "display", "framegen", val)
}

pub fn read_show_fps_setting(profile_path: &Path) -> bool {
    matches!(
        read_profile_key(profile_path, "display", "show_fps")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "true" | "1" | "yes"
    )
}

pub fn write_show_fps_setting(profile_path: &Path, show: bool) -> io::Result<()> {
    write_profile_key(profile_path, "display", "show_fps", if show { "true" } else { "false" })
}

pub fn read_toasts_setting(profile_path: &Path) -> bool {
    match read_profile_key(profile_path, "display", "toasts") {
        Some(v) => !matches!(v.to_ascii_lowercase().as_str(), "false" | "0" | "no" | "off"),
        None => true,
    }
}

pub fn write_toasts_setting(profile_path: &Path, enabled: bool) -> io::Result<()> {
    write_profile_key(
        profile_path,
        "display",
        "toasts",
        if enabled { "true" } else { "false" },
    )
}

pub fn read_remote_input_setting(profile_path: &Path) -> RemoteInput {
    read_profile_key(profile_path, "input", "remote")
        .map(|v| RemoteInput::parse(&v))
        .unwrap_or(RemoteInput::Off)
}

pub fn write_remote_input_setting(profile_path: &Path, mode: RemoteInput) -> io::Result<()> {
    write_profile_key(profile_path, "input", "remote", mode.code())
}

// ---- Lifecycle flags shared with eboot.bin & pw_runner.bin -----------------

pub fn write_library_window_flag() {
    let root = storage_root_dir();
    if root.is_dir() {
        let _ = fs::write(root.join(LIBRARY_WINDOW_FLAG), "1\n");
    }
}

pub fn clear_startup_problem() -> bool {
    let path = storage_root_dir().join(STARTUP_PROBLEM_FILE);
    if path.is_file() {
        return fs::remove_file(path).is_ok();
    }
    false
}

pub fn request_app_restart() -> io::Result<()> {
    let root = storage_root_dir();
    fs::create_dir_all(&root)?;
    fs::write(root.join("restart.flag"), "1\n")
}

#[derive(Debug, Clone)]
pub struct LastExitReport {
    pub game: String,
    pub duration_s: String,
    pub log_error: String,
}

/// Reads and deletes `last_exit.txt` left by `pw_runner.bin` when a launched recomp exits within 10s,
/// enriching the report with any clear error line found in the latest `session-*.log`.
pub fn take_last_exit_report() -> Option<LastExitReport> {
    let path = storage_root_dir().join("last_exit.txt");
    let raw = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    let mut game = String::new();
    let mut duration = String::new();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "game" => game = v.trim().to_owned(),
                "duration_s" => duration = v.trim().to_owned(),
                _ => {}
            }
        }
    }
    if game.is_empty() {
        return None;
    }
    let log_error = read_latest_session_error_hint().unwrap_or_default();
    Some(LastExitReport {
        game,
        duration_s: duration,
        log_error,
    })
}

#[derive(Debug, Clone)]
pub struct LastLaunchMeta {
    pub game_id: String,
    pub game_name: String,
    pub is_setup_tool: bool,
}

pub fn save_last_launch_meta(game_id: &str, game_name: &str, is_setup_tool: bool) {
    let root = storage_root_dir();
    let _ = fs::create_dir_all(&root);
    let body = format!(
        "game_id={game_id}\ngame_name={game_name}\nis_setup={}\n",
        if is_setup_tool { 1 } else { 0 }
    );
    let _ = fs::write(root.join("last_launch_meta.txt"), body);
}

pub fn take_last_launch_meta() -> Option<LastLaunchMeta> {
    let path = storage_root_dir().join("last_launch_meta.txt");
    let raw = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    let mut game_id = String::new();
    let mut game_name = String::new();
    let mut is_setup_tool = false;
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "game_id" => game_id = v.trim().to_owned(),
                "game_name" => game_name = v.trim().to_owned(),
                "is_setup" => is_setup_tool = v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    if game_id.is_empty() && game_name.is_empty() {
        return None;
    }
    Some(LastLaunchMeta {
        game_id,
        game_name,
        is_setup_tool,
    })
}

/// Inspect the newest GAME `logs/session-*.log` (`profile=recomplauncher-game`) for a concise root-cause hint.
/// Crucially skips `profile=recomplauncher-library` logs (the launcher's own current session is always newest!).
pub fn read_latest_session_error_hint() -> Option<String> {
    let logs_dir = storage_root_dir().join("logs");
    let rd = fs::read_dir(&logs_dir).ok()?;
    let mut game_logs: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.starts_with("session-") || !name.ends_with(".log") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(mtime) = meta.modified() {
                game_logs.push((mtime, p));
            }
        }
    }
    game_logs.sort_by(|a, b| b.0.cmp(&a.0));

    let mut target_text = None;
    for (_, p) in game_logs {
        if let Ok(text) = fs::read_to_string(&p) {
            let first = text.lines().next().unwrap_or("");
            if first.contains("profile=recomplauncher-game") {
                target_text = Some(text);
                break;
            }
        }
    }
    let text = target_text?;
    for line in text.lines().rev() {
        let t = line.trim();
        let low = t.to_ascii_lowercase();
        if low.contains("needs building") {
            return Some("This title needs to be compiled on PC first (ps2x_build).".into());
        }
        if low.contains("err:commdlg:create_dialog")
            || low.contains("system.windows.application")
            || low.contains("fatal error in the mono runtime")
        {
            return Some("Windows .NET / WPF GUI setup wizard cannot run on PS5 Wine.".into());
        }
        if low.contains("could not be started (error 50)")
            || (low.contains("c00000bb") && !low.contains("wineboot"))
        {
            return Some("Child process spawn blocked by PS5 single-process Wine (error 50).".into());
        }
        if let Some((_, msg)) = t.split_once("WINESERVER ") {
            let m = msg.trim();
            let ml = m.to_ascii_lowercase();
            if ml.starts_with("fatal")
                || ml.contains("fatal:")
                || ml.contains("[error]")
                || ml.contains("missing or unreadable")
                || ml.contains("failed to initialize")
                || ml.contains("cannot open")
            {
                let short: String = m.chars().take(160).collect();
                return Some(short);
            }
        }
        if low.contains("module not found") || low.contains("import_dll") {
            let short: String = t.chars().take(160).collect();
            return Some(format!("Missing DLL: {short}"));
        }
        if let Some((_, msg)) = t.split_once("STDOUT ") {
            let m = msg.trim();
            let ml = m.to_ascii_lowercase();
            if !m.is_empty()
                && (ml.contains("required")
                    || ml.contains("error")
                    || ml.contains("fatal")
                    || ml.contains("failed")
                    || ml.contains("missing")
                    || ml.contains("not found"))
            {
                let short: String = m.chars().take(160).collect();
                return Some(short);
            }
        }
        if low.contains("wined3d_adapter_gl_init") || low.contains("wined3d_caps_gl_ctx_create") {
            return Some("Graphics init failed (Direct3D/OpenGL context unavailable — try DXVK/OpenGL/GDI in Game Options).".into());
        }
        if low.contains("cannot find") || low.contains("failed to open") || low.contains("rom not found") {
            let short: String = t.chars().take(160).collect();
            return Some(short);
        }
    }
    None
}

pub fn clear_shader_cache() -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    for sub in ["library", "game"] {
        let dir = cache_dir().join(sub);
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        bytes = bytes.saturating_add(meta.len());
                        if fs::remove_file(&p).is_ok() {
                            files += 1;
                        }
                    }
                }
            }
        }
    }
    (files, bytes)
}

#[cfg(windows)]
pub fn free_bytes_for_path(path: &Path) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    wide.push(0);
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 && total > 0 {
        Some((avail, total))
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn free_bytes_for_path(_path: &Path) -> Option<(u64, u64)> {
    None
}

pub fn storage_summary_line() -> String {
    let mut parts = Vec::new();
    for (label, root) in [("C:", r"C:\"), ("D:", r"D:\"), ("E:", r"E:\")] {
        if let Some((avail, _total)) = free_bytes_for_path(Path::new(root)) {
            let gib = avail as f64 / (1024.0 * 1024.0 * 1024.0);
            parts.push(format!("{label} {gib:.1} GiB"));
        }
    }
    if parts.is_empty() {
        format!("PS5 {TITLE_ID}")
    } else {
        format!("Free: {}", parts.join("  ·  "))
    }
}

pub fn format_bytes_human(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_key_roundtrip_updates_and_inserts() {
        let dir = std::env::temp_dir().join(format!("rl_cfg_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("test.profile");
        fs::write(
            &p,
            "[application]\nid = recomplauncher-library\n\n[display]\ndesktop = 1920x1080\n",
        )
        .unwrap();

        assert_eq!(read_framegen_setting(&p), 0);
        assert!(!read_show_fps_setting(&p));
        assert!(read_toasts_setting(&p));
        assert_eq!(read_remote_input_setting(&p), RemoteInput::Off);

        write_framegen_setting(&p, 3).unwrap();
        write_show_fps_setting(&p, true).unwrap();
        write_toasts_setting(&p, false).unwrap();
        write_remote_input_setting(&p, RemoteInput::Browser).unwrap();

        assert_eq!(read_framegen_setting(&p), 3);
        assert!(read_show_fps_setting(&p));
        assert!(!read_toasts_setting(&p));
        assert_eq!(read_remote_input_setting(&p), RemoteInput::Browser);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_settings_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rl_ui_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("ui_settings.toml");
        let s = UiSettings {
            language: Lang::Pl,
            install_root: r"D:\recomps".into(),
            auto_backup_saves: false,
        };
        save_ui_settings(&p, &s).unwrap();
        let loaded = load_ui_settings(&p);
        assert_eq!(loaded.language, Lang::Pl);
        assert_eq!(loaded.install_root, r"D:\recomps");
        assert!(!loaded.auto_backup_saves);
        let _ = fs::remove_dir_all(&dir);
    }
}

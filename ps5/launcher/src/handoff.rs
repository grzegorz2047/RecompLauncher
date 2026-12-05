//! PE32/PE32+ executable analyzer and prospero-win dynamic handoff writer for PS5.
//!
//! Launches any installed Windows PC recompilation (or Easy Setup prepare utility) by writing
//! `profiles/recomplauncher-game.profile` and `pc_launch.flag` so `pw_runner.bin` restarts
//! cleanly into the target executable and returns automatically to RecompLauncher on exit.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{self, APP_DIR_WIN, GAME_PROFILE_ID};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PcInputMode {
    #[default]
    Auto,
    Gamepad,
    MouseKeyboard,
    ArrowsAction,
    FpsWasd,
}

impl PcInputMode {
    pub fn next(self) -> Self {
        match self {
            PcInputMode::Auto => PcInputMode::Gamepad,
            PcInputMode::Gamepad => PcInputMode::MouseKeyboard,
            PcInputMode::MouseKeyboard => PcInputMode::ArrowsAction,
            PcInputMode::ArrowsAction => PcInputMode::FpsWasd,
            PcInputMode::FpsWasd => PcInputMode::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            PcInputMode::Auto => PcInputMode::FpsWasd,
            PcInputMode::Gamepad => PcInputMode::Auto,
            PcInputMode::MouseKeyboard => PcInputMode::Gamepad,
            PcInputMode::ArrowsAction => PcInputMode::MouseKeyboard,
            PcInputMode::FpsWasd => PcInputMode::ArrowsAction,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            PcInputMode::Auto => "Auto",
            PcInputMode::Gamepad => "Gamepad (XInput)",
            PcInputMode::MouseKeyboard => "Mouse + WASD",
            PcInputMode::ArrowsAction => "Arrows + Action",
            PcInputMode::FpsWasd => "FPS (WASD + Look)",
        }
    }

    pub fn resolve(self, has_gamepad_api: bool) -> Self {
        match self {
            PcInputMode::Auto => {
                if has_gamepad_api {
                    PcInputMode::Gamepad
                } else {
                    PcInputMode::MouseKeyboard
                }
            }
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsOverride {
    #[default]
    Auto,
    Dxvk,
    Zink,
    Gdi,
}

impl GraphicsOverride {
    pub fn next(self) -> Self {
        match self {
            GraphicsOverride::Auto => GraphicsOverride::Dxvk,
            GraphicsOverride::Dxvk => GraphicsOverride::Zink,
            GraphicsOverride::Zink => GraphicsOverride::Gdi,
            GraphicsOverride::Gdi => GraphicsOverride::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            GraphicsOverride::Auto => GraphicsOverride::Gdi,
            GraphicsOverride::Dxvk => GraphicsOverride::Auto,
            GraphicsOverride::Zink => GraphicsOverride::Dxvk,
            GraphicsOverride::Gdi => GraphicsOverride::Zink,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GraphicsOverride::Auto => "Auto",
            GraphicsOverride::Dxvk => "DXVK / Vulkan / DX12",
            GraphicsOverride::Zink => "OpenGL (Mesa Zink)",
            GraphicsOverride::Gdi => "GDI (Software)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagnosticTraceMode {
    #[default]
    Off,
    CrashTrace,
    FileMemoryTrace,
    FullTrace,
}

impl DiagnosticTraceMode {
    pub fn code(self) -> &'static str {
        match self {
            DiagnosticTraceMode::Off => "off",
            DiagnosticTraceMode::CrashTrace => "crash",
            DiagnosticTraceMode::FileMemoryTrace => "file_mem",
            DiagnosticTraceMode::FullTrace => "full",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "crash" | "seh" => DiagnosticTraceMode::CrashTrace,
            "file_mem" | "file" => DiagnosticTraceMode::FileMemoryTrace,
            "full" | "all" => DiagnosticTraceMode::FullTrace,
            _ => DiagnosticTraceMode::Off,
        }
    }

    pub fn next(self) -> Self {
        match self {
            DiagnosticTraceMode::Off => DiagnosticTraceMode::CrashTrace,
            DiagnosticTraceMode::CrashTrace => DiagnosticTraceMode::FileMemoryTrace,
            DiagnosticTraceMode::FileMemoryTrace => DiagnosticTraceMode::FullTrace,
            DiagnosticTraceMode::FullTrace => DiagnosticTraceMode::Off,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            DiagnosticTraceMode::Off => DiagnosticTraceMode::FullTrace,
            DiagnosticTraceMode::CrashTrace => DiagnosticTraceMode::Off,
            DiagnosticTraceMode::FileMemoryTrace => DiagnosticTraceMode::CrashTrace,
            DiagnosticTraceMode::FullTrace => DiagnosticTraceMode::FileMemoryTrace,
        }
    }

    pub fn winedebug_value(self) -> &'static str {
        match self {
            DiagnosticTraceMode::Off => "err+all",
            DiagnosticTraceMode::CrashTrace => "err+all,+seh",
            DiagnosticTraceMode::FileMemoryTrace => "err+all,warn+file,warn+virtual",
            DiagnosticTraceMode::FullTrace => "err+all,+seh,warn+file,warn+virtual",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DiagnosticTraceMode::Off => "Off",
            DiagnosticTraceMode::CrashTrace => "Crash (+seh)",
            DiagnosticTraceMode::FileMemoryTrace => "File + Memory",
            DiagnosticTraceMode::FullTrace => "Full Trace",
        }
    }
}

const DIAG_ONCE_FILE: &str = "pc_diag_once.txt";

pub fn read_diag_once() -> DiagnosticTraceMode {
    fs::read_to_string(config::storage_root_dir().join(DIAG_ONCE_FILE))
        .map(|s| DiagnosticTraceMode::parse(&s))
        .unwrap_or(DiagnosticTraceMode::Off)
}

pub fn write_diag_once(mode: DiagnosticTraceMode) -> io::Result<()> {
    let root = config::storage_root_dir();
    let path = root.join(DIAG_ONCE_FILE);
    if mode == DiagnosticTraceMode::Off {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        return Ok(());
    }
    fs::create_dir_all(&root)?;
    fs::write(path, format!("{}\n", mode.code()))
}

pub fn take_diag_once() -> DiagnosticTraceMode {
    let mode = read_diag_once();
    if mode != DiagnosticTraceMode::Off {
        let _ = fs::remove_file(config::storage_root_dir().join(DIAG_ONCE_FILE));
    }
    mode
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeInfo {
    pub is_64bit: bool,
    pub uses_vulkan: bool,
    pub uses_d3d12: bool,
    pub uses_d3d11: bool,
    pub uses_d3d9: bool,
    pub uses_opengl: bool,
    pub has_gamepad_api: bool,
}

impl Default for PeInfo {
    fn default() -> Self {
        Self {
            is_64bit: true,
            uses_vulkan: false,
            uses_d3d12: false,
            uses_d3d11: false,
            uses_d3d9: false,
            uses_opengl: false,
            has_gamepad_api: true,
        }
    }
}

impl PeInfo {
    pub fn prefer_opengl(self) -> bool {
        self.uses_opengl && !self.uses_vulkan && !self.uses_d3d12 && !self.uses_d3d11 && !self.uses_d3d9
    }

    pub fn arch_badge(self) -> &'static str {
        if self.is_64bit { "PE64" } else { "PE32" }
    }

    pub fn api_badge(self) -> &'static str {
        if self.uses_vulkan {
            "VK"
        } else if self.uses_d3d12 {
            "DX12"
        } else if self.uses_d3d11 {
            "DX11"
        } else if self.uses_d3d9 {
            "DX9"
        } else if self.uses_opengl {
            "GL"
        } else {
            "WIN"
        }
    }
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn is_gamepad_import(dll_lower: &str) -> bool {
    dll_lower.starts_with("xinput")
        || matches!(
            dll_lower,
            "sdl2.dll" | "sdl3.dll" | "unityplayer.dll" | "gameinput.dll" | "dinput8.dll"
        )
}

/// Inspect a PE executable's bitness, graphics API imports, gamepad imports, and sibling/folder DLLs.
pub fn inspect_pe(pe_path: &Path) -> PeInfo {
    let Some((is_64bit, mut imports)) = read_pe_imports(pe_path) else {
        return PeInfo::default();
    };
    // Also scan the executable's folder (and immediate parent if under `bin/`) for runtime DLLs
    // so dynamically loaded backends (SDL2/SDL3, Vulkan, D3D11/12, OpenGL/GLFW/GLEW, Unity) are detected!
    let mut scan_dirs = Vec::new();
    if let Some(dir) = pe_path.parent() {
        scan_dirs.push(dir.to_path_buf());
        if dir
            .file_name()
            .is_some_and(|n| matches!(n.to_string_lossy().to_ascii_lowercase().as_str(), "bin" | "x64" | "win64" | "game"))
        {
            if let Some(parent) = dir.parent() {
                scan_dirs.push(parent.to_path_buf());
            }
        }
    }
    for dir in scan_dirs {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten().take(128) {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "sdl2.dll" | "sdl3.dll" | "unityplayer.dll" | "gameinput.dll" | "dinput8.dll"
                        | "xinput1_4.dll" | "xinput1_3.dll" | "xinput9_1_0.dll"
                        | "vulkan-1.dll" | "d3d12.dll" | "d3d12core.dll" | "d3d11.dll"
                        | "dxgi.dll" | "d3dcompiler_47.dll" | "d3d9.dll"
                        | "opengl32.dll" | "glew32.dll" | "glfw3.dll" | "libglesv2.dll" | "libegl.dll"
                ) && !imports.contains(&name)
                {
                    imports.push(name);
                }
            }
        }
    }

    let has = |needle: &str| imports.iter().any(|d| d == needle);
    let uses_vulkan = has("vulkan-1.dll");
    let uses_d3d12 = has("d3d12.dll") || has("d3d12core.dll");
    let uses_d3d11 = has("d3d11.dll") || has("dxgi.dll") || has("d3d10.dll") || has("d3dcompiler_47.dll");
    let uses_d3d9 = has("d3d9.dll") || has("d3d8.dll") || has("ddraw.dll");
    let uses_opengl = has("opengl32.dll") || has("glew32.dll") || has("glfw3.dll") || has("libglesv2.dll") || has("libegl.dll");
    let has_gamepad_api = imports.iter().any(|d| is_gamepad_import(d));

    PeInfo {
        is_64bit,
        uses_vulkan,
        uses_d3d12,
        uses_d3d11,
        uses_d3d9,
        uses_opengl,
        has_gamepad_api,
    }
}

fn read_pe_imports(pe_path: &Path) -> Option<(bool, Vec<String>)> {
    let mut f = File::open(pe_path).ok()?;
    let mut header = vec![0u8; 64 * 1024];
    let n = f.read(&mut header).unwrap_or(0);
    header.truncate(n);
    if header.len() < 0x100 || &header[0..2] != b"MZ" {
        return None;
    }
    let pe_off = read_u32_le(&header, 0x3C)? as usize;
    if header.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return None;
    }
    let num_sections = read_u16_le(&header, pe_off + 6).unwrap_or(0) as usize;
    let opt_size = read_u16_le(&header, pe_off + 20).unwrap_or(0) as usize;
    let opt_off = pe_off + 24;
    let magic = read_u16_le(&header, opt_off).unwrap_or(0);
    let (is_64bit, image_base, num_rva_off, data_dir_off) = match magic {
        0x20B => (true, read_u32_le(&header, opt_off + 24).unwrap_or(0), opt_off + 108, opt_off + 112),
        0x10B => (false, read_u32_le(&header, opt_off + 28).unwrap_or(0), opt_off + 92, opt_off + 96),
        _ => return None,
    };

    let num_data_dirs = read_u32_le(&header, num_rva_off).unwrap_or(0) as usize;
    let import_rva = read_u32_le(&header, data_dir_off + 8).unwrap_or(0);
    let delay_import_rva = if num_data_dirs == 0 || num_data_dirs > 13 {
        read_u32_le(&header, data_dir_off + 13 * 8).unwrap_or(0)
    } else {
        0
    };
    let sec_off = opt_off + opt_size;
    let mut sections = Vec::with_capacity(num_sections.min(64));
    for i in 0..num_sections.min(64) {
        let s = sec_off + i * 40;
        let Some(va) = read_u32_le(&header, s + 12) else { break };
        let Some(vsize) = read_u32_le(&header, s + 8) else { break };
        let Some(raw_size) = read_u32_le(&header, s + 16) else { break };
        let Some(raw_ptr) = read_u32_le(&header, s + 20) else { break };
        sections.push((va, vsize.max(raw_size), raw_ptr, raw_size));
    }

    let rva_to_off = |rva: u32| -> Option<usize> {
        for &(va, span, raw_ptr, raw_size) in &sections {
            if rva >= va && rva < va.saturating_add(span) {
                let delta = rva - va;
                if delta < raw_size {
                    return Some((raw_ptr + delta) as usize);
                }
            }
        }
        None
    };

    let mut imports = Vec::new();
    let mut name_buf = [0u8; 128];
    let mut push_dll_at_rva = |f: &mut File, name_rva: u32| {
        if let Some(name_off) = rva_to_off(name_rva) {
            if f.seek(SeekFrom::Start(name_off as u64)).is_ok() {
                if let Ok(got) = f.read(&mut name_buf) {
                    let end = name_buf[..got].iter().position(|&b| b == 0).unwrap_or(got);
                    if let Ok(s) = std::str::from_utf8(&name_buf[..end]) {
                        let low = s.trim().to_ascii_lowercase();
                        if !low.is_empty() && !imports.contains(&low) {
                            imports.push(low);
                        }
                    }
                }
            }
        }
    };

    // Standard Import Directory (20-byte IMAGE_IMPORT_DESCRIPTOR)
    if import_rva != 0 {
        if let Some(off) = rva_to_off(import_rva) {
            let mut desc = [0u8; 20];
            for idx in 0..256usize {
                if f.seek(SeekFrom::Start((off + idx * 20) as u64)).is_err() || f.read_exact(&mut desc).is_err() {
                    break;
                }
                if desc.iter().all(|&b| b == 0) {
                    break;
                }
                let name_rva = read_u32_le(&desc, 12).unwrap_or(0);
                if name_rva != 0 {
                    push_dll_at_rva(&mut f, name_rva);
                }
            }
        }
    }

    // Delay-Load Import Directory (32-byte ImgDelayDescr)
    if delay_import_rva != 0 {
        if let Some(off) = rva_to_off(delay_import_rva) {
            let mut desc = [0u8; 32];
            for idx in 0..128usize {
                if f.seek(SeekFrom::Start((off + idx * 32) as u64)).is_err() || f.read_exact(&mut desc).is_err() {
                    break;
                }
                let attrs = read_u32_le(&desc, 0).unwrap_or(0);
                let name_val = read_u32_le(&desc, 4).unwrap_or(0);
                if attrs == 0 && name_val == 0 {
                    break;
                }
                let name_rva = if (attrs & 1) != 0 {
                    name_val
                } else {
                    name_val.saturating_sub(image_base)
                };
                if name_rva != 0 {
                    push_dll_at_rva(&mut f, name_rva);
                }
            }
        }
    }

    Some((is_64bit, imports))
}

pub fn ps5_handoff_available() -> bool {
    config::storage_root_dir().join("profiles").is_dir()
}

pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

pub fn ensure_dosdevices_storage_drives(prefix_dir: &Path) -> bool {
    let dosdevices = prefix_dir.join("dosdevices");
    if !dosdevices.is_dir() {
        return false;
    }
    let table_path = dosdevices.join(".pw-symlinks");
    let existing = fs::read_to_string(&table_path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let mut changed = false;
    for &(drive, target) in &[
        ("c:", "../drive_c"),
        ("d:", "/mnt/ext1"),
        ("e:", "/mnt/usb0"),
        ("f:", "/data"),
        ("z:", "/"),
    ] {
        let prefix = format!("{drive}\t");
        if !lines.iter().any(|l| l.to_ascii_lowercase().starts_with(&prefix)) {
            lines.push(format!("{drive}\t{target}"));
            changed = true;
        }
    }
    if changed {
        let mut content = lines.join("\n");
        content.push('\n');
        if fs::write(&table_path, content).is_err() {
            return false;
        }
    }
    true
}

pub fn map_ps5_storage_to_canonical_drive(prefix_dir: &Path, win_path: &str) -> String {
    const MOUNTS: &[(&str, char)] = &[
        (r"z:\mnt\ext1\", 'D'),
        (r"c:\ext1\", 'D'),
        (r"z:\mnt\usb0\", 'E'),
        (r"c:\usb0\", 'E'),
        (r"z:\data\", 'F'),
        (r"c:\data\", 'F'),
    ];
    let normalized = win_path.replace('/', "\\");
    let low = normalized.to_ascii_lowercase();
    let Some(&(prefix_pat, drive_letter)) = MOUNTS.iter().find(|(p, _)| low.starts_with(p)) else {
        return normalized;
    };
    if !ensure_dosdevices_storage_drives(prefix_dir) {
        return normalized;
    }
    let rest = &normalized[prefix_pat.len()..];
    format!("{drive_letter}:\\{rest}")
}

fn sanitize_profile_line(raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\n' && *c != '\r')
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn ensure_profile_listed(profiles_dir: &Path, profile_filename: &str) -> io::Result<()> {
    let lst = profiles_dir.join("profiles.lst");
    let existing = fs::read_to_string(&lst).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == profile_filename) {
        return Ok(());
    }
    let mut lines: Vec<String> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    lines.push(profile_filename.to_owned());
    let mut out = lines.join("\n");
    out.push('\n');
    fs::write(lst, out)
}

fn pc_input_section(mode: PcInputMode, is_setup_tool: bool) -> &'static str {
    if is_setup_tool {
        return "[input]\n\
                mode = keyboard\n\
                mouse = left_stick\n\
                mouse_speed = 900\n\
                cross = mouse_left\n\
                r2 = mouse_left\n\
                square = mouse_right\n\
                l2 = mouse_right\n\
                circle = escape\n\
                options = escape\n\
                triangle = enter\n\
                up = up\n\
                down = down\n\
                left = left\n\
                right = right\n\
                l1 = space\n\
                r1 = tab\n";
    }
    match mode {
        PcInputMode::Gamepad => "[input]\nmode = xinput\n",
        PcInputMode::ArrowsAction => {
            "[input]\n\
             mode = keyboard\n\
             mouse = right_stick\n\
             mouse_speed = 900\n\
             up = up\n\
             down = down\n\
             left = left\n\
             right = right\n\
             cross = space\n\
             r2 = space\n\
             square = c\n\
             triangle = enter\n\
             circle = backspace\n\
             options = escape\n\
             r1 = ctrl\n\
             l1 = shift\n\
             l2 = z\n"
        }
        PcInputMode::FpsWasd => {
            "[input]\n\
             mode = keyboard\n\
             mouse = right_stick\n\
             mouse_speed = 900\n\
             up = w\n\
             down = s\n\
             left = a\n\
             right = d\n\
             r2 = mouse_left\n\
             cross = mouse_left\n\
             l2 = mouse_right\n\
             square = mouse_right\n\
             l1 = space\n\
             r1 = e\n\
             circle = ctrl\n\
             triangle = r\n\
             options = escape\n"
        }
        PcInputMode::MouseKeyboard | PcInputMode::Auto => {
            "[input]\n\
             mode = keyboard\n\
             mouse = left_stick\n\
             mouse_speed = 900\n\
             cross = mouse_left\n\
             r2 = mouse_left\n\
             square = mouse_right\n\
             l2 = mouse_right\n\
             circle = escape\n\
             options = escape\n\
             triangle = enter\n\
             up = w\n\
             down = s\n\
             left = a\n\
             right = d\n\
             l1 = space\n\
             r1 = tab\n"
        }
    }
}

pub struct HandoffRequest<'a> {
    pub display_name: &'a str,
    pub exe_path: &'a Path,
    pub work_dir: Option<&'a Path>,
    pub arguments: Option<&'a str>,
    pub extra_env: &'a [(String, String)],
    pub input_mode: PcInputMode,
    pub graphics_override: GraphicsOverride,
    pub is_setup_tool: bool,
}

/// Returns true if `key` is accepted by prospero-win's `[debug] env =` whitelist (`pw_game_profile.c`).
pub fn is_pw_debug_env_key(key: &str) -> bool {
    const ALLOWED_PREFIXES: &[&str] = &[
        "PW_", "DXVK_", "VKD3D_", "MESA_", "GALLIUM_", "ZINK_", "RADV_", "VK_",
    ];
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return false;
    }
    if key.starts_with("PW_QPC_TSC_")
        || matches!(
            key,
            "PW_VK_BATCH" | "PW_INPUT_SHARED_FAST" | "GALLIUM_DRIVER" | "DXVK_HUD" | "GALLIUM_HUD"
        )
    {
        return false;
    }
    ALLOWED_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Write single-process PS5 compatibility env vars (`H2_NO_FRAME=1`, `CS_NO_FRAME=1`) plus any
/// non-debug game `start.env` pairs into `HKCU\Environment` (`user.reg`) via live Win32 Registry
/// APIs so Wine loads them into the next game's PEB environment without violating prospero-win's
/// `[debug] env =` prefix whitelist.
#[cfg(windows)]
fn persist_wine_user_env(pairs: &[(&str, &str)]) {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegFlushKey, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut hkey: HKEY = null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if rc != 0 || hkey.is_null() {
        return;
    }
    for (k, v) in pairs {
        let name: Vec<u16> = k.encode_utf16().chain(std::iter::once(0)).collect();
        let val: Vec<u16> = v.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = (val.len() * 2) as u32;
        unsafe {
            RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, val.as_ptr() as *const u8, byte_len);
        }
    }
    unsafe {
        RegFlushKey(hkey);
        RegCloseKey(hkey);
    }
}

#[cfg(not(windows))]
fn persist_wine_user_env(_pairs: &[(&str, &str)]) {}

/// Write `profiles/recomplauncher-game.profile` and `pc_launch.flag` for `pw_runner.bin` handoff.
pub fn write_game_handoff(req: &HandoffRequest<'_>) -> Result<PeInfo, String> {
    let root = config::storage_root_dir();
    let profiles_dir = root.join("profiles");
    if !profiles_dir.is_dir() {
        return Err("PS5 profiles directory not available (run inside PS5 prospero-win runtime)".into());
    }
    let prefix_dir = root.join("prefix");
    let _ = ensure_dosdevices_storage_drives(&prefix_dir);

    let pe = inspect_pe(req.exe_path);
    let resolved_input = req.input_mode.resolve(pe.has_gamepad_api);
    let gfx = match req.graphics_override {
        GraphicsOverride::Auto => {
            if pe.prefer_opengl() {
                "zink"
            } else {
                "dxvk"
            }
        }
        GraphicsOverride::Dxvk => "dxvk",
        GraphicsOverride::Zink => "zink",
        GraphicsOverride::Gdi => "gdi",
    };
    let arch = if pe.is_64bit { "pe64" } else { "pe32" };

    // Copy vkd3d-proton D3D12 DLLs into system32 for 64-bit launches while keeping
    // prospero-win's PS5-tuned DXVK d3d11.dll/dxgi.dll intact.
    if pe.is_64bit {
        let sys32 = prefix_dir.join("drive_c").join("windows").join("system32");
        let app_dir = prefix_dir.join("drive_c").join("RecompLauncher");
        if sys32.is_dir() && app_dir.is_dir() {
            for dll in ["d3d12.dll", "d3d12core.dll"] {
                let src = app_dir.join(dll);
                let dst = sys32.join(dll);
                if let Ok(src_meta) = fs::metadata(&src) {
                    let matches = fs::metadata(&dst).is_ok_and(|m| m.len() == src_meta.len());
                    if src_meta.is_file() && !matches {
                        let _ = fs::copy(&src, &dst);
                    }
                }
            }
        }
    }

    let clean_exe_raw = strip_verbatim_prefix(&req.exe_path.to_string_lossy());
    let work_dir_raw = req
        .work_dir
        .or_else(|| req.exe_path.parent())
        .map(|p| strip_verbatim_prefix(&p.to_string_lossy()))
        .unwrap_or_else(|| APP_DIR_WIN.to_owned());
    let clean_exe = map_ps5_storage_to_canonical_drive(&prefix_dir, &clean_exe_raw);
    let work_dir = map_ps5_storage_to_canonical_drive(&prefix_dir, &work_dir_raw);

    let safe_name: String = req
        .display_name
        .chars()
        .filter(|c| !c.is_control() && *c != '\n' && *c != '\r')
        .take(80)
        .collect();
    let safe_name = if safe_name.trim().is_empty() {
        "Recomp Game"
    } else {
        safe_name.trim()
    };

    let lib_profile = config::runtime_profile_file();
    let fg = config::read_framegen_setting(&lib_profile);
    let show_fps = config::read_show_fps_setting(&lib_profile);
    let fg_val = match fg {
        2 => "2",
        3 => "3",
        4 => "4",
        _ => "off",
    };
    let fps_val = if show_fps { "true" } else { "false" };

    let has_local_dxvk_conf = req.exe_path.parent().is_some_and(|d| d.join("dxvk.conf").is_file());
    let dxvk_conf_path = if gfx == "dxvk" && !req.is_setup_tool && !has_local_dxvk_conf {
        let app_dir = prefix_dir.join("drive_c").join("RecompLauncher");
        let _ = fs::create_dir_all(&app_dir);
        if pe.is_64bit {
            let conf_path = app_dir.join("dxvk-pe64.conf");
            const CONF: &str = "# Auto-generated by RecompLauncher PS5 for 64-bit DXVK/DXGI titles\n\
                                dxvk.numCompilerThreads = 2\n\
                                dxgi.maxDeviceMemory = 4096\n\
                                dxgi.maxSharedMemory = 1024\n";
            if fs::read_to_string(&conf_path).ok().as_deref() != Some(CONF) {
                let _ = fs::write(&conf_path, CONF);
            }
            Some("C:/RecompLauncher/dxvk-pe64.conf")
        } else {
            let conf_path = app_dir.join("dxvk-pe32.conf");
            const CONF: &str = "# Auto-generated by RecompLauncher PS5 for 32-bit DXVK titles\n\
                                dxvk.numCompilerThreads = 2\n\
                                dxvk.enableMemoryDefrag = True\n\
                                dxvk.trackPipelineLifetime = True\n\
                                d3d9.allowDirectBufferMapping = False\n\
                                d3d9.maxAvailableMemory = 1024\n\
                                d3d9.textureMemory = 32\n";
            if fs::read_to_string(&conf_path).ok().as_deref() != Some(CONF) {
                let _ = fs::write(&conf_path, CONF);
            }
            Some("C:/RecompLauncher/dxvk-pe32.conf")
        }
    } else {
        None
    };

    let diag_mode = take_diag_once();
    let winedebug = diag_mode.winedebug_value();

    // Persist single-process PS5 compatibility flags (`H2_NO_FRAME=1` for Halo 2 Recomp,
    // `CS_NO_FRAME=1` for CounterStrikeXB) plus any non-debug game env vars into HKCU\Environment
    // so Wine injects them into the launched game without tripping pw_game_profile's whitelist.
    let mut reg_owned: Vec<(String, String)> = vec![
        ("H2_NO_FRAME".into(), "1".into()),
        ("CS_NO_FRAME".into(), "1".into()),
    ];
    for (k, v) in req.extra_env {
        if !k.is_empty() && !is_pw_debug_env_key(k) {
            if let Some(clean_v) = sanitize_profile_line(v) {
                reg_owned.push((k.clone(), clean_v));
            }
        }
    }
    let reg_refs: Vec<(&str, &str)> = reg_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    persist_wine_user_env(&reg_refs);

    let profile_text = format_handoff_profile(
        safe_name,
        &clean_exe,
        req.arguments,
        &work_dir,
        arch,
        gfx,
        fg_val,
        fps_val,
        resolved_input,
        req.is_setup_tool,
        dxvk_conf_path,
        winedebug,
        req.extra_env,
    );

    let profile_file = format!("{GAME_PROFILE_ID}.profile");
    fs::write(profiles_dir.join(&profile_file), profile_text)
        .map_err(|e| format!("Cannot write handoff profile: {e}"))?;
    ensure_profile_listed(&profiles_dir, &profile_file)
        .map_err(|e| format!("Cannot update profiles.lst: {e}"))?;
    fs::write(root.join("pc_launch.flag"), format!("{GAME_PROFILE_ID}\n"))
        .map_err(|e| format!("Cannot write pc_launch.flag: {e}"))?;
    Ok(pe)
}

#[allow(clippy::too_many_arguments)]
pub fn format_handoff_profile(
    safe_name: &str,
    clean_exe: &str,
    arguments: Option<&str>,
    work_dir: &str,
    arch: &str,
    gfx: &str,
    fg_val: &str,
    fps_val: &str,
    resolved_mode: PcInputMode,
    is_setup_tool: bool,
    dxvk_conf_path: Option<&str>,
    winedebug: &str,
    extra_env: &[(String, String)],
) -> String {
    let input_block = pc_input_section(resolved_mode, is_setup_tool);
    let view_mode = if is_setup_tool { "desktop" } else { "window" };
    let args_line = arguments
        .and_then(sanitize_profile_line)
        .map(|a| format!("arguments = {a}\n"))
        .unwrap_or_default();
    let dxvk_conf_line = dxvk_conf_path
        .map(|p| format!("env = DXVK_CONFIG_FILE={p}\n"))
        .unwrap_or_default();
    let vkd3d_env_lines = if arch == "pe64" && gfx == "dxvk" {
        "env = VKD3D_FEATURE_LEVEL=12_1\nenv = VKD3D_CONFIG=no_descriptor_heap,nodxr\n"
    } else {
        ""
    };
    let mut custom_env = String::new();
    for (k, v) in extra_env {
        if is_pw_debug_env_key(k) {
            if let Some(clean_v) = sanitize_profile_line(v) {
                custom_env.push_str(&format!("env = {k}={clean_v}\n"));
            }
        }
    }

    format!(
        "; Generated dynamically by RecompLauncher PS5\n\
         [application]\n\
         id = {GAME_PROFILE_ID}\n\
         name = {safe_name}\n\
         executable = {clean_exe}\n\
         {args_line}\
         working_directory = {work_dir}\n\
         dll_overrides = d3d12,d3d12core,dxgi,d3d11,d3d10core,d3d9,d3d8=n,b;xinput1_1,xinput1_2,xinput1_3,xinput1_4,xinput9_1_0=b;windows.gaming.input,krnl386.exe16=d\n\
         prefix = default\n\
         runtime = wine-wow64\n\
         architecture = {arch}\n\
         graphics = {gfx}\n\
         \n\
         [runtime]\n\
         thread_scheduling = true\n\
         \n\
         [display]\n\
         desktop = 1920x1080\n\
         view = {view_mode}\n\
         framegen = {fg_val}\n\
         show_fps = {fps_val}\n\
         menu = true\n\
         \n\
         {input_block}\n\
         [debug]\n\
         winedebug = {winedebug}\n\
         env = VKD3D_SHADER_CACHE_PATH=C:/RecompLauncher/cache/game\n\
         {vkd3d_env_lines}\
         env = DXVK_LOG_PATH=C:/RecompLauncher\n\
         {dxvk_conf_line}\
         {custom_env}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_drive_remapping_works() {
        let dir = std::env::temp_dir().join(format!("rl_drv_test_{}", std::process::id()));
        let dos = dir.join("dosdevices");
        let _ = fs::create_dir_all(&dos);
        fs::write(dos.join(".pw-symlinks"), "c:\t../drive_c\nz:\t/\n").unwrap();
        assert_eq!(
            map_ps5_storage_to_canonical_drive(&dir, r"Z:\mnt\ext1\recomps\zelda\Zelda64Recomp.exe"),
            r"D:\recomps\zelda\Zelda64Recomp.exe"
        );
        assert_eq!(
            map_ps5_storage_to_canonical_drive(&dir, r"Z:\mnt\usb0\roms\mm.z64"),
            r"E:\roms\mm.z64"
        );
        assert_eq!(
            map_ps5_storage_to_canonical_drive(&dir, r"Z:\data\recomps\game.exe"),
            r"F:\recomps\game.exe"
        );
        assert_eq!(
            map_ps5_storage_to_canonical_drive(&dir, r"C:\RecompLauncher\games\foo\bar.exe"),
            r"C:\RecompLauncher\games\foo\bar.exe"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_handoff_profile_contains_ps5_tuning() {
        let text = format_handoff_profile(
            "Zelda 64: Recompiled",
            r"C:\RecompLauncher\games\zelda64\Zelda64Recompiled.exe",
            Some("--fullscreen"),
            r"C:\RecompLauncher\games\zelda64",
            "pe64",
            "dxvk",
            "2",
            "true",
            PcInputMode::Gamepad,
            false,
            Some("C:/RecompLauncher/dxvk-pe64.conf"),
            "err+all",
            &[
                ("DXVK_ASYNC".into(), "1".into()),
                ("H2_NO_FRAME".into(), "1".into()),
            ],
        );
        assert!(text.contains("id = recomplauncher-game"));
        assert!(text.contains("arguments = --fullscreen"));
        assert!(text.contains("VKD3D_FEATURE_LEVEL=12_1"));
        assert!(text.contains("VKD3D_CONFIG=no_descriptor_heap,nodxr"));
        assert!(text.contains("thread_scheduling = true"));
        assert!(text.contains("framegen = 2"));
        assert!(text.contains("mode = xinput"));
        assert!(text.contains("env = DXVK_ASYNC=1"));
        assert!(!text.contains("env = H2_NO_FRAME=1"));
    }
}

//! Installed recompilation database (`installed.json`), multi-root folder discovery,
//! `recomplauncher.json` manifest reader, Easy Setup file placement + CRC32 verification,
//! and ZIP save backup / restore.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crc32fast::Hasher as Crc32Hasher;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::config;
use crate::handoff::{self, GraphicsOverride, PcInputMode, PeInfo};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledGame {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub version: String,
    pub install_dir: String,
    #[serde(default)]
    pub executable_rel: String,
    #[serde(default)]
    pub custom_args: String,
    #[serde(default)]
    pub input_mode: PcInputMode,
    #[serde(default)]
    pub graphics_override: GraphicsOverride,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub cover_file: String,
    #[serde(default)]
    pub needs: String,
    #[serde(default)]
    pub input_paths: BTreeMap<String, String>,
    #[serde(default)]
    pub arg_settings: BTreeMap<String, String>,
    #[serde(default)]
    pub prepare_completed: bool,
    #[serde(default)]
    pub installed_at: u64,
    #[serde(skip)]
    pub discovered_local: bool,
    #[serde(skip)]
    pub pe_info: PeInfo,
    #[serde(skip)]
    pub available_exes: Vec<String>,
    #[serde(skip)]
    pub manifest: Option<RecompManifest>,
}

impl InstalledGame {
    pub fn exe_path(&self) -> PathBuf {
        PathBuf::from(&self.install_dir).join(&self.executable_rel)
    }

    pub fn art_key(&self) -> String {
        if !self.cover_file.is_empty() && Path::new(&self.cover_file).is_file() {
            return self.cover_file.clone();
        }
        self.cover_url.clone()
    }

    pub fn setup_inputs(&self) -> Vec<SetupInput> {
        if let Some(m) = &self.manifest {
            let list = m.resolved_inputs();
            if !list.is_empty() {
                return list;
            }
        }
        // Catalog `needs` is free-text metadata (often present even on standalone games like Luanti
        // or recomps with built-in ROM pickers): expose it as an OPTIONAL helper slot so it never
        // blocks launching standalone executables directly.
        if !self.needs.trim().is_empty() {
            return vec![SetupInput {
                id: "game".into(),
                role: "game".into(),
                label: self.needs.trim().to_owned(),
                help: "Optional: copy an original ROM / ISO / game file into the install folder.".into(),
                optional: true,
                into: ".".into(),
                name: String::new(),
                destination: String::new(),
                extract: String::new(),
                accepts_folder: true,
                extensions: Vec::new(),
                known_crc32: Vec::new(),
                check: ManifestCheck::default(),
            }];
        }
        Vec::new()
    }

    /// True when this recompilation requires an external multi-process PC build/script or Windows installer
    /// (e.g. `ps2x_build.exe`, `.bat`/`.cmd`, `python.exe`, `*Setup.exe`, bundled `zig/`) that cannot run
    /// in single-process PS5 Wine, and no prebuilt runner executable is ready yet.
    pub fn needs_pc_build(&self) -> bool {
        let dir = Path::new(&self.install_dir);
        let exe_low = self.executable_rel.to_ascii_lowercase();
        let exe_base = exe_low.rsplit(['/', '\\']).next().unwrap_or("");
        let is_ps2x_builder = exe_low.ends_with("ps2x_build.exe")
            || self
                .manifest
                .as_ref()
                .and_then(|m| m.prepare.as_ref())
                .is_some_and(|p| p.program.iter().any(|n| n.to_ascii_lowercase().contains("ps2x_build")));
        if is_ps2x_builder {
            return self.find_built_ps2_runner().is_none();
        }
        // Windows Setup/MSI/Builder GUI installers (e.g. PLARecompSetup.exe, TriforceSetup.exe, HeyListenBuilder-Setup.exe)
        if exe_base.ends_with("setup.exe")
            || exe_base.ends_with("installer.exe")
            || exe_base.contains("-setup")
            || exe_base.contains("setup-")
            || exe_base.contains("builder")
        {
            return true;
        }
        // Bundled Zig/C++ compiler toolchain or CMake source repository inside an unverified archive
        // (e.g. Arceuszada, SavageWindRecomp, gta-vcs-recomp VCSLauncher.exe)
        if (dir.join("zig").is_dir() || (dir.join("CMakeLists.txt").is_file() && dir.join("src").is_dir()))
            && !self.is_prepare_done()
        {
            return true;
        }
        // Unmanifested CMake source repos have no `prepare` step (so `is_prepare_done()` is true),
        // yet ship `CMakeLists.txt` + `src/` + a Python/CMake `*Launcher.exe` builder!
        if dir.join("CMakeLists.txt").is_file()
            && dir.join("src").is_dir()
            && (dir.join("python").is_dir() || exe_base.contains("launcher"))
            && self.find_built_ps2_runner().is_none()
        {
            return true;
        }
        if let Some(prep) = self.prepare_step() {
            if !prep.program.is_empty()
                && !crate::catalog::is_ps5_runnable_prepare(&prep.program, &prep.label)
                && !self.is_prepare_done()
            {
                return true;
            }
        }
        if let Some(start) = self.manifest.as_ref().and_then(|m| m.start.as_ref()) {
            if !start.program.is_empty() {
                if !crate::catalog::is_ps5_runnable_start_programs(&start.program)
                    && self.find_built_ps2_runner().is_none()
                {
                    return true;
                }
                // If manifest names a Windows start binary (e.g. PLA.exe) but only a Setup.exe was downloaded,
                // mark it as requiring PC installation instead of launching the wrong installer binary!
                let expects_win_exe = start
                    .program
                    .iter()
                    .any(|p| p.to_ascii_lowercase().ends_with(".exe"));
                if expects_win_exe
                    && find_program_in(dir, &start.program).is_none()
                    && self.find_built_ps2_runner().is_none()
                {
                    return true;
                }
            }
        }
        false
    }

    /// True if the manifest's `prepare` step has already completed (either explicitly marked or all `done` outputs exist).
    pub fn is_prepare_done(&self) -> bool {
        let Some(prep) = self.prepare_step() else {
            return true;
        };
        if !prep.done.is_empty() {
            let dir = Path::new(&self.install_dir);
            let all_exist = prep.done.iter().all(|raw| {
                let expanded = expand_tokens(raw, dir, &self.input_paths);
                let p = PathBuf::from(&expanded);
                if p.is_absolute() {
                    p.exists()
                } else {
                    dir.join(p).exists()
                }
            });
            if all_exist {
                return true;
            }
        }
        self.prepare_completed
    }

    /// True if this game has a PS5-compatible single-exe `prepare` step ready to run now.
    pub fn needs_prepare(&self) -> bool {
        let Some(prep) = self.prepare_step() else {
            return false;
        };
        if prep.program.is_empty() || !crate::catalog::is_ps5_runnable_prepare(&prep.program, &prep.label) {
            return false;
        }
        !self.needs_pc_build() && !self.needs_setup() && !self.is_prepare_done()
    }

    /// Number of visual game settings declared in this game's `recomplauncher.json`.
    pub fn game_settings_count(&self) -> usize {
        crate::game_settings::load_game_setting_rows(self).len()
    }

    /// Build a storage auto-scan matching specification for a `SetupInput`.
    pub fn match_spec_for(&self, input: &SetupInput) -> crate::disc::MatchSpec {
        let is_key_slot = input.role.eq_ignore_ascii_case("key")
            || input.id.to_ascii_lowercase().contains("key")
            || input.extensions.iter().any(|e| e.eq_ignore_ascii_case("keys"));
        let mut extensions = input.extensions.clone();
        if input.accepts_folder && extensions.is_empty() {
            let chk = input.check.file.to_ascii_lowercase();
            if chk.contains("default.xex")
                || chk.contains("default.xbe")
                || chk.contains("system.cnf")
            {
                extensions.push("iso".into());
                extensions.push("xiso".into());
            }
        }
        crate::disc::MatchSpec {
            game_name: self.name.clone(),
            extensions,
            accepts_folder: input.accepts_folder,
            is_key_slot,
            check_file: input.check.file.clone(),
            check_iso9660: input.check.iso9660.clone(),
            check_xdvdfs: input.check.xdvdfs.clone(),
            check_nup_build_id: input.check.nup_build_id.clone(),
            check_ids: input.check.ids.clone(),
            check_n64_id: input.check.n64_id.clone(),
        }
    }

    /// Locate a PC-compiled `ps2EntryRunner.exe` inside a `ps2x_build` project folder so PS5 can
    /// launch it directly without invoking `ps2x_build.exe --play` (which spawns a child process).
    pub fn find_built_ps2_runner(&self) -> Option<PathBuf> {
        let dir = Path::new(&self.install_dir);
        for rel in [
            r"src\build\ps2xRuntime\ps2EntryRunner.exe",
            r"build\ps2xRuntime\ps2EntryRunner.exe",
            r"ps2xRuntime\ps2EntryRunner.exe",
            "ps2EntryRunner.exe",
        ] {
            let p = dir.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    pub fn input_status(&self, input: &SetupInput) -> InputState {
        let dir = Path::new(&self.install_dir);
        let expects_folder_only = input.accepts_folder
            && !input
                .extensions
                .iter()
                .any(|e| e.eq_ignore_ascii_case("iso") || e.eq_ignore_ascii_case("xiso"));
        if let Some(saved) = self.input_paths.get(&input.id) {
            let sp = Path::new(saved);
            if sp.exists() && (!expects_folder_only || sp.is_dir()) {
                return InputState::Ready(saved.clone());
            }
        }
        if !input.destination.trim().is_empty() {
            let p = dir.join(input.destination.trim());
            if p.exists() {
                return InputState::Ready(p.to_string_lossy().into_owned());
            }
        }
        if !input.into.trim().is_empty() && !input.name.trim().is_empty() {
            let base = if input.into.trim() == "." {
                dir.to_path_buf()
            } else {
                dir.join(input.into.trim())
            };
            let p = base.join(input.name.trim());
            if p.exists() {
                return InputState::Ready(p.to_string_lossy().into_owned());
            }
        }
        if input.optional {
            InputState::OptionalMissing
        } else {
            InputState::Missing
        }
    }

    pub fn needs_setup(&self) -> bool {
        self.setup_inputs()
            .iter()
            .any(|inp| matches!(self.input_status(inp), InputState::Missing))
    }

    pub fn prepare_step(&self) -> Option<&ManifestPrepare> {
        self.manifest.as_ref()?.prepare.as_ref()
    }

    /// Resolve launch executable, working directory, arguments, and environment from `recomplauncher.json`
    /// plus user overrides. Applies pre-launch INI/JSON/TOML config rules automatically.
    pub fn resolve_launch_plan(&self) -> (PathBuf, PathBuf, Option<String>, Vec<(String, String)>) {
        crate::game_settings::apply_prelaunch_configs(self);
        let dir = PathBuf::from(&self.install_dir);

        // If a PC-compiled ps2EntryRunner.exe exists, launch it directly (bypassing ps2x_build.exe
        // which would try to spawn a child process via CreateProcessW -> c00000bb on PS5 Wine).
        if let Some(runner) = self.find_built_ps2_runner() {
            let work_dir = runner.parent().unwrap_or(&dir).to_path_buf();
            let mut args_parts = Vec::new();
            if let Some(start) = self.manifest.as_ref().and_then(|m| m.start.as_ref()) {
                // Keep everything after `--` from `ps2x_build --play -- <elf_path>`
                if let Some(pos) = start.args.iter().position(|a| a == "--") {
                    for a in &start.args[pos + 1..] {
                        let filled = expand_tokens(a, &dir, &self.input_paths);
                        if !filled.contains("{input:") && !filled.contains("{game}") {
                            args_parts.push(quote_arg(&filled));
                        }
                    }
                }
            }
            for flag in crate::game_settings::collect_arg_setting_flags(self) {
                args_parts.push(quote_arg(&flag));
            }
            if !self.custom_args.trim().is_empty() {
                args_parts.push(self.custom_args.trim().to_owned());
            }
            let args = if args_parts.is_empty() { None } else { Some(args_parts.join(" ")) };
            return (runner, work_dir, args, Vec::new());
        }

        let mut exe = self.exe_path();
        let mut work_dir = exe.parent().unwrap_or(&dir).to_path_buf();
        let mut args_parts: Vec<String> = Vec::new();
        let mut env_pairs: Vec<(String, String)> = Vec::new();

        if let Some(start) = self.manifest.as_ref().and_then(|m| m.start.as_ref()) {
            if self.executable_rel.is_empty() {
                if let Some(found) = find_program_in(&dir, &start.program) {
                    exe = found;
                    work_dir = exe.parent().unwrap_or(&dir).to_path_buf();
                }
            }
            if !start.workdir.trim().is_empty() {
                work_dir = PathBuf::from(expand_tokens(&start.workdir, &dir, &self.input_paths));
            }
            for a in &start.args {
                let filled = expand_tokens(a, &dir, &self.input_paths);
                if !filled.contains("{input:") && !filled.contains("{game}") {
                    args_parts.push(quote_arg(&filled));
                }
            }
            for (k, v) in &start.env {
                let filled = expand_tokens(v, &dir, &self.input_paths);
                if !filled.contains("{input:") {
                    env_pairs.push((k.clone(), filled));
                }
            }
        }
        for flag in crate::game_settings::collect_arg_setting_flags(self) {
            args_parts.push(quote_arg(&flag));
        }
        if !self.custom_args.trim().is_empty() {
            args_parts.push(self.custom_args.trim().to_owned());
        }
        let args = if args_parts.is_empty() {
            None
        } else {
            Some(args_parts.join(" "))
        };
        (exe, work_dir, args, env_pairs)
    }

    /// Build launch plan for Easy Setup's `prepare` `.exe` (single-process PS5 handoff).
    pub fn resolve_prepare_plan(&self) -> Result<(PathBuf, PathBuf, Option<String>, Vec<(String, String)>), String> {
        let dir = PathBuf::from(&self.install_dir);
        let prep = self
            .prepare_step()
            .ok_or_else(|| "This recompilation has no external setup tool".to_owned())?;
        let exe = find_program_in(&dir, &prep.program)
            .ok_or_else(|| "Setup executable not found in install folder".to_owned())?;
        let work_dir = exe.parent().unwrap_or(&dir).to_path_buf();
        let mut args_parts = Vec::new();
        for a in &prep.args {
            let filled = expand_tokens(a, &dir, &self.input_paths);
            if !filled.contains("{input:") && !filled.contains("{game}") {
                args_parts.push(quote_arg(&filled));
            }
        }
        let mut env_pairs = Vec::new();
        for (k, v) in &prep.env {
            let filled = expand_tokens(v, &dir, &self.input_paths);
            if !filled.contains("{input:") {
                env_pairs.push((k.clone(), filled));
            }
        }
        let args = if args_parts.is_empty() {
            None
        } else {
            Some(args_parts.join(" "))
        };
        Ok((exe, work_dir, args, env_pairs))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputState {
    Ready(String),
    Missing,
    OptionalMissing,
}

#[derive(Debug, Clone)]
pub struct SetupInput {
    pub id: String,
    pub role: String,
    pub label: String,
    pub help: String,
    pub optional: bool,
    pub into: String,
    pub name: String,
    pub destination: String,
    pub extract: String,
    pub accepts_folder: bool,
    pub extensions: Vec<String>,
    pub known_crc32: Vec<String>,
    pub check: ManifestCheck,
}

// ---- recomplauncher.json lightweight manifest model ------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecompManifest {
    #[serde(default)]
    pub start: Option<ManifestStart>,
    #[serde(default)]
    pub prepare: Option<ManifestPrepare>,
    #[serde(default)]
    pub game: Option<ManifestGame>,
    #[serde(default)]
    pub inputs: Vec<ManifestInput>,
    #[serde(default)]
    pub saves: Vec<String>,
    #[serde(default)]
    pub config: Vec<crate::game_settings::ManifestConfig>,
    #[serde(default)]
    pub settings: Vec<crate::game_settings::ManifestSetting>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestStart {
    #[serde(default)]
    pub program: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub workdir: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestPrepare {
    #[serde(default)]
    pub program: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default, deserialize_with = "paths_lenient")]
    pub done: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn paths_lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::String(s) if !s.trim().is_empty() => vec![s],
        Value::Array(l) => l
            .into_iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .filter(|x| !x.trim().is_empty())
            .collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestCheck {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub iso9660: String,
    #[serde(default)]
    pub xdvdfs: String,
    #[serde(default)]
    pub nup_build_id: String,
    #[serde(default)]
    pub n64_id: String,
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestGame {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub into: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub extract: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub check: ManifestCheck,
    #[serde(default)]
    pub dumps: Vec<ManifestDump>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub into: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub extract: String,
    #[serde(default)]
    pub check: ManifestCheck,
    #[serde(default)]
    pub formats: Vec<ManifestFormat>,
    #[serde(default)]
    pub dumps: Vec<ManifestDump>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestFormat {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestDump {
    #[serde(default)]
    pub crc32: String,
}

impl RecompManifest {
    pub fn resolved_inputs(&self) -> Vec<SetupInput> {
        let mut out = Vec::new();
        for inp in &self.inputs {
            if inp.id.trim().is_empty() {
                continue;
            }
            let accepts_folder = inp.formats.is_empty()
                || inp.formats.iter().any(|f| f.kind.eq_ignore_ascii_case("folder"));
            let extensions: Vec<String> = inp
                .formats
                .iter()
                .flat_map(|f| f.extensions.iter().map(|e| e.trim_start_matches('.').to_ascii_lowercase()))
                .collect();
            let known_crc32: Vec<String> = inp
                .dumps
                .iter()
                .map(|d| d.crc32.trim().to_ascii_lowercase())
                .filter(|c| !c.is_empty())
                .collect();
            out.push(SetupInput {
                id: inp.id.clone(),
                role: if inp.role.is_empty() { "game".into() } else { inp.role.clone() },
                label: if inp.label.is_empty() { inp.id.clone() } else { inp.label.clone() },
                help: inp.help.clone(),
                optional: inp.optional,
                into: inp.into.clone(),
                name: inp.name.clone(),
                destination: inp.destination.clone(),
                extract: inp.extract.clone(),
                accepts_folder,
                extensions,
                known_crc32,
                check: inp.check.clone(),
            });
        }
        if out.is_empty() {
            if let Some(g) = &self.game {
                let accepts_folder = matches!(g.kind.as_str(), "folder" | "iso_or_folder" | "");
                let known_crc32: Vec<String> = g
                    .dumps
                    .iter()
                    .map(|d| d.crc32.trim().to_ascii_lowercase())
                    .filter(|c| !c.is_empty())
                    .collect();
                let mut exts: Vec<String> = g
                    .extensions
                    .iter()
                    .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
                    .collect();
                if exts.is_empty() && matches!(g.kind.as_str(), "iso" | "iso_or_folder") {
                    exts.push("iso".into());
                    exts.push("xiso".into());
                }
                out.push(SetupInput {
                    id: "game".into(),
                    role: "game".into(),
                    label: if g.label.is_empty() { "Original Game File / ROM".into() } else { g.label.clone() },
                    help: String::new(),
                    optional: false,
                    into: g.into.clone(),
                    name: g.name.clone(),
                    destination: String::new(),
                    extract: g.extract.clone(),
                    accepts_folder,
                    extensions: exts,
                    known_crc32,
                    check: g.check.clone(),
                });
            }
        }
        out
    }
}

pub fn load_manifest_for_dir(dir: &Path) -> Option<RecompManifest> {
    let path = dir.join("recomplauncher.json");
    let raw = fs::read(&path).ok()?;
    serde_json::from_slice::<RecompManifest>(&raw).ok()
}

pub fn save_catalog_manifest_if_missing(dir: &Path, launcher_json: Option<&Value>) {
    let Some(val) = launcher_json else {
        return;
    };
    let path = dir.join("recomplauncher.json");
    if path.is_file() {
        return;
    }
    if let Ok(pretty) = serde_json::to_vec_pretty(val) {
        let _ = fs::write(path, pretty);
    }
}

// ---- DB persistence & scanning ---------------------------------------------

pub fn load_installed_db() -> Vec<InstalledGame> {
    let path = config::installed_db_path();
    let Ok(raw) = fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<InstalledGame>>(&raw).unwrap_or_default()
}

pub fn save_installed_db(games: &[InstalledGame]) -> io::Result<()> {
    let persistable: Vec<&InstalledGame> = games.iter().filter(|g| !g.discovered_local).collect();
    let path = config::installed_db_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(&persistable)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, &path)
}

/// Persist an updated `InstalledGame` record verbatim (preserving all caller-modified user settings).
pub fn upsert_installed_game(entry: InstalledGame) -> io::Result<()> {
    let mut db = load_installed_db();
    if let Some(existing) = db.iter_mut().find(|g| g.id.eq_ignore_ascii_case(&entry.id)) {
        *existing = entry;
    } else {
        db.push(entry);
    }
    save_installed_db(&db)
}

/// Upsert an installed/updated game from the catalog installer, preserving user preferences
/// (controller preset, graphics override, favorites, custom args, input paths, game args, prepare state).
pub fn upsert_from_installer(entry: InstalledGame) -> io::Result<()> {
    let mut db = load_installed_db();
    if let Some(existing) = db.iter_mut().find(|g| g.id.eq_ignore_ascii_case(&entry.id)) {
        let preserved_input = existing.input_mode;
        let preserved_gfx = existing.graphics_override;
        let preserved_fav = existing.favorite;
        let preserved_args = existing.custom_args.clone();
        let preserved_inputs = existing.input_paths.clone();
        let preserved_arg_settings = existing.arg_settings.clone();
        let preserved_prep = existing.prepare_completed;
        *existing = entry;
        existing.input_mode = preserved_input;
        existing.graphics_override = preserved_gfx;
        existing.favorite = preserved_fav;
        existing.custom_args = preserved_args;
        existing.arg_settings = preserved_arg_settings;
        existing.prepare_completed = preserved_prep;
        for (k, v) in preserved_inputs {
            existing.input_paths.entry(k).or_insert(v);
        }
    } else {
        db.push(entry);
    }
    save_installed_db(&db)
}

/// Load registered games + auto-discover manually copied PC recomps in `scan_paths`.
pub fn scan_library(scan_paths: &[String]) -> Vec<InstalledGame> {
    let mut games = load_installed_db();
    games.retain(|g| Path::new(&g.install_dir).is_dir());

    let mut known_dirs: HashSet<String> = games
        .iter()
        .map(|g| normalize_key(&g.install_dir))
        .collect();

    for root_str in scan_paths {
        let root = Path::new(root_str);
        let Ok(rd) = fs::read_dir(root) else {
            continue;
        };
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let dir_str = dir.to_string_lossy().into_owned();
            let key = normalize_key(&dir_str);
            if known_dirs.contains(&key) {
                continue;
            }
            let exes = find_windows_executables(&dir);
            if exes.is_empty() {
                continue;
            }
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            if folder_name.starts_with('.') || folder_name.starts_with("_tmp") {
                continue;
            }
            let manifest = load_manifest_for_dir(&dir);
            let picked_exe = manifest
                .as_ref()
                .and_then(|m| m.start.as_ref())
                .and_then(|s| find_program_in(&dir, &s.program))
                .and_then(|p| p.strip_prefix(&dir).ok().map(|r| r.to_string_lossy().into_owned()))
                .unwrap_or_else(|| exes[0].clone());
            let cover_file = find_local_cover(&dir).unwrap_or_default();

            known_dirs.insert(key);
            games.push(InstalledGame {
                id: slugify(&folder_name),
                name: prettify_folder_name(&folder_name),
                origin: "Local".into(),
                repo: String::new(),
                version: "local".into(),
                install_dir: dir_str,
                executable_rel: picked_exe,
                custom_args: String::new(),
                input_mode: PcInputMode::Auto,
                graphics_override: GraphicsOverride::Auto,
                favorite: false,
                cover_url: String::new(),
                cover_file,
                needs: String::new(),
                input_paths: BTreeMap::new(),
                arg_settings: BTreeMap::new(),
                prepare_completed: false,
                installed_at: 0,
                discovered_local: true,
                pe_info: PeInfo::default(),
                available_exes: Vec::new(),
                manifest: None,
            });
        }
    }

    for g in &mut games {
        let dir = Path::new(&g.install_dir);
        g.manifest = load_manifest_for_dir(dir);
        g.available_exes = find_windows_executables(dir);
        if g.executable_rel.is_empty() || !dir.join(&g.executable_rel).is_file() {
            if let Some(first) = g.available_exes.first() {
                g.executable_rel = first.clone();
            }
        }
        if g.cover_file.is_empty() {
            if let Some(cf) = find_local_cover(dir) {
                g.cover_file = cf;
            }
        }
        g.pe_info = handoff::inspect_pe(&g.exe_path());
    }

    games.sort_by(|a, b| {
        b.favorite
            .cmp(&a.favorite)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    games
}

fn normalize_key(s: &str) -> String {
    s.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_ascii_lowercase()
}

pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '-' | '_' | ' ') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() { "recomp".into() } else { trimmed }
}

fn prettify_folder_name(raw: &str) -> String {
    raw.replace(['_', '-'], " ").trim().to_owned()
}

const SKIP_EXE_HINTS: &[&str] = &[
    "unins", "uninstall", "crashpad", "crashreport", "vc_redist", "vcredist",
    "dxsetup", "dotnet", "directx", "ue4prereq", "ueprereq", "redist",
    "unitycrashhandler", "createdump",
];

/// Recursively locate candidate Windows `.exe` binaries (up to depth 3), ranked by likelihood.
pub fn find_windows_executables(root: &Path) -> Vec<String> {
    let mut scored: Vec<(String, i32)> = Vec::new();
    collect_exes(root, root, 0, &mut scored);
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.len().cmp(&b.0.len())));
    scored.into_iter().map(|(rel, _)| rel).collect()
}

fn collect_exes(root: &Path, cur: &Path, depth: usize, out: &mut Vec<(String, i32)>) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = fs::read_dir(cur) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !matches!(name.as_str(), "saves" | "save" | "logs" | "cache" | "docs" | "licenses") {
                collect_exes(root, &p, depth + 1, out);
            }
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.ends_with(".exe") {
            continue;
        }
        if SKIP_EXE_HINTS.iter().any(|h| name.contains(h)) {
            continue;
        }
        let Ok(rel) = p.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().into_owned();
        let mut score = 100 - (depth as i32 * 20);
        if name.contains("recomp") {
            score += 30;
        }
        if name.contains("setup") || name.contains("config") || name.contains("tool") || name.contains("extract") {
            score -= 25;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.len() > 2 * 1024 * 1024 {
                score += 15;
            }
        }
        out.push((rel_str, score));
    }
}

/// Locate the best matching Windows executable from a manifest `program` candidate list.
/// Prefers explicit `.exe` entries over Linux `.AppImage` / macOS `.app` entries.
pub fn find_program_in(dir: &Path, candidates: &[String]) -> Option<PathBuf> {
    // Pass 1: explicit Windows `.exe` candidates first
    for raw in candidates {
        let low = raw.trim().to_ascii_lowercase();
        if low.ends_with(".appimage") || low.ends_with(".app") || low.ends_with(".sh") {
            continue;
        }
        if low.ends_with(".exe") {
            let direct = dir.join(raw);
            if direct.is_file() {
                return Some(direct);
            }
        }
        let exe = dir.join(format!("{raw}.exe"));
        if exe.is_file() {
            return Some(exe);
        }
    }
    // Pass 2: exact fallback (ignoring Linux/macOS binaries)
    for raw in candidates {
        let low = raw.trim().to_ascii_lowercase();
        if low.ends_with(".appimage") || low.ends_with(".app") || low.ends_with(".sh") {
            continue;
        }
        let direct = dir.join(raw);
        if direct.is_file() {
            return Some(direct);
        }
    }
    None
}

fn find_local_cover(dir: &Path) -> Option<String> {
    for name in ["cover.png", "cover.jpg", "cover.webp", "icon.png", "icon.ico", "logo.png"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

// ---- Easy Setup file/folder placement + CRC32 verification -----------------

#[derive(Debug, Clone)]
pub struct PlaceOutcome {
    pub destination: PathBuf,
    pub crc32_hex: Option<String>,
    pub crc_verified: Option<bool>,
    pub unpacked_bytes: Option<u64>,
}

/// Place a user-picked ROM / ISO / folder into the recomp's expected slot.
pub fn place_setup_input(
    game: &mut InstalledGame,
    input: &SetupInput,
    source: &Path,
) -> Result<PlaceOutcome, String> {
    place_setup_input_with_progress(game, input, source, |_, _, _| true)
}

/// Streaming, cancelable, progress-reporting placement of a ROM / ISO / folder (never blocks UI when run on worker thread).
pub fn place_setup_input_with_progress<F>(
    game: &mut InstalledGame,
    input: &SetupInput,
    source: &Path,
    mut on_progress: F,
) -> Result<PlaceOutcome, String>
where
    F: FnMut(&str, u64, u64) -> bool,
{
    if !source.exists() {
        return Err(format!("Selected file does not exist: {}", source.display()));
    }
    let install_dir = PathBuf::from(&game.install_dir);

    let (crc32_hex, crc_verified) = if source.is_file() && !input.known_crc32.is_empty() {
        let crc = file_crc32_with_progress(source, |d, t| on_progress("Verifying CRC32...", d, t))
            .map_err(|e| format!("CRC32 check failed: {e}"))?;
        let ok = input.known_crc32.iter().any(|k| k.eq_ignore_ascii_case(&crc));
        (Some(crc), Some(ok))
    } else {
        (None, None)
    };

    // Pure-Rust disc/archive extraction directly on PS5 when manifest specifies `extract`,
    // OR when manifest asks for an extracted folder (`kind: "folder"`, e.g. Forza Horizon 2's `default.xex`)
    // and the player supplies an Xbox/Xbox 360 (XDVDFS) or PS2/PSP (ISO 9660) disc image!
    let extract_kind = input.extract.trim().to_ascii_lowercase();
    let expects_folder_only = input.accepts_folder
        && !input
            .extensions
            .iter()
            .any(|e| e.eq_ignore_ascii_case("iso") || e.eq_ignore_ascii_case("xiso"));
    let auto_disc_kind = if extract_kind.is_empty() && source.is_file() && expects_folder_only {
        crate::disc::detect_disc_image_kind(source)
    } else {
        None
    };
    let effective_extract = if !extract_kind.is_empty() {
        extract_kind.as_str()
    } else {
        auto_disc_kind.unwrap_or("")
    };
    if source.is_file() && matches!(effective_extract, "iso9660" | "xdvdfs" | "zip") {
        let dest_dir = if !input.destination.trim().is_empty() {
            install_dir.join(input.destination.trim())
        } else if !input.into.trim().is_empty() && input.into.trim() != "." {
            install_dir.join(input.into.trim())
        } else if auto_disc_kind.is_some() {
            if install_dir.join("assets").is_dir() {
                install_dir.join("assets").join("game_root")
            } else {
                install_dir.join("game_files")
            }
        } else {
            install_dir.clone()
        };
        let bytes = if effective_extract == "zip" {
            let _ = on_progress("Unpacking archive...", 0, 0);
            crate::install::extract_archive_in_process(source, &dest_dir)?;
            fs::metadata(source).map(|m| m.len()).unwrap_or(0)
        } else {
            crate::disc::unpack_disc_image_with_progress(source, effective_extract, &dest_dir, |d, t| {
                on_progress("Unpacking disc image on PS5...", d, t)
            })?
        };
        game.input_paths
            .insert(input.id.clone(), dest_dir.to_string_lossy().into_owned());
        return Ok(PlaceOutcome {
            destination: dest_dir,
            crc32_hex,
            crc_verified,
            unpacked_bytes: Some(bytes),
        });
    }

    // Determine target path inside install folder (if manifest asks for placement), else keep reference path.
    let target = if !input.destination.trim().is_empty() {
        install_dir.join(input.destination.trim())
    } else if !input.into.trim().is_empty() {
        let base = if input.into.trim() == "." {
            install_dir.clone()
        } else {
            install_dir.join(input.into.trim())
        };
        let fname = if !input.name.trim().is_empty() {
            input.name.trim().to_owned()
        } else {
            source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "game.rom".into())
        };
        base.join(fname)
    } else {
        // Passed as `{input:id}` directly without copying!
        game.input_paths
            .insert(input.id.clone(), source.to_string_lossy().into_owned());
        return Ok(PlaceOutcome {
            destination: source.to_path_buf(),
            crc32_hex,
            crc_verified,
            unpacked_bytes: None,
        });
    };

    if source.is_dir() {
        let total = dir_total_bytes(source);
        let mut done = 0u64;
        copy_dir_streaming(source, &target, &mut done, total, &mut on_progress)?;
    } else {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Cannot create folder: {e}"))?;
        }
        if normalize_key(&source.to_string_lossy()) != normalize_key(&target.to_string_lossy()) {
            // Try instant hard link first (zero extra space on same drive), fall back to buffered streaming copy.
            let _ = fs::remove_file(&target);
            if fs::hard_link(source, &target).is_err() {
                let total = fs::metadata(source).map(|m| m.len()).unwrap_or(0);
                let mut done = 0u64;
                copy_file_streaming(source, &target, &mut done, total, &mut on_progress)?;
            }
        }
    }

    game.input_paths
        .insert(input.id.clone(), target.to_string_lossy().into_owned());
    Ok(PlaceOutcome {
        destination: target,
        crc32_hex,
        crc_verified,
        unpacked_bytes: None,
    })
}

/// Automatically link a detected local game copy (and optional `prod.keys` / `title.keys`) into an
/// installed game's matching `SetupInput` slots with streaming progress reporting.
pub fn auto_link_game_inputs_with_progress<F>(
    game: &mut InstalledGame,
    preferred_copy: Option<&Path>,
    preferred_keys: Option<&Path>,
    mut on_progress: F,
) -> Result<Vec<String>, String>
where
    F: FnMut(&str, u64, u64) -> bool,
{
    let mut notes = Vec::new();
    let inputs = game.setup_inputs();
    let has_manifest = game.manifest.is_some();
    let mut used_copy = false;

    for inp in inputs {
        if matches!(game.input_status(&inp), InputState::Ready(_)) {
            continue;
        }
        let is_key_slot = inp.role.eq_ignore_ascii_case("key")
            || inp.id.to_ascii_lowercase().contains("key")
            || inp.extensions.iter().any(|e| e.eq_ignore_ascii_case("keys"));

        if is_key_slot {
            if let Some(kp) = preferred_keys.filter(|p| p.exists()) {
                if place_setup_input_with_progress(game, &inp, kp, &mut on_progress).is_ok() {
                    notes.push(format!(
                        "Keys: {}",
                        kp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                    ));
                }
            }
            continue;
        }

        // NEVER stuff the base game disc/ROM into optional DLC/mappack/update slots (e.g. Halo 2's optional `dlc1`)
        // and never duplicate the same single copy across multiple input slots!
        if inp.optional || used_copy {
            continue;
        }

        if let Some(cp) = preferred_copy.filter(|p| p.exists()) {
            used_copy = true;
            let huge_no_manifest = !has_manifest
                && cp.is_file()
                && fs::metadata(cp).map(|m| m.len() > 512 * 1024 * 1024).unwrap_or(false);
            if huge_no_manifest {
                game.input_paths
                    .insert(inp.id.clone(), cp.to_string_lossy().into_owned());
                notes.push(format!(
                    "Linked {}",
                    cp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                ));
            } else {
                let outcome = place_setup_input_with_progress(game, &inp, cp, &mut on_progress)?;
                if let Some(bytes) = outcome.unpacked_bytes {
                    notes.push(format!(
                        "Unpacked ({})",
                        crate::config::format_bytes_human(bytes)
                    ));
                } else {
                    notes.push(format!(
                        "Linked {}",
                        cp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                    ));
                }
            }
        }
    }

    if !notes.is_empty() {
        game.discovered_local = false;
        let _ = upsert_installed_game(game.clone());
    }
    Ok(notes)
}

fn file_crc32_with_progress<F>(path: &Path, mut on_progress: F) -> io::Result<String>
where
    F: FnMut(u64, u64) -> bool,
{
    let total = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut f = File::open(path)?;
    let mut hasher = Crc32Hasher::new();
    let mut buf = vec![0u8; 512 * 1024];
    let mut done = 0u64;
    loop {
        if !on_progress(done, total) {
            return Err(io::Error::other("Cancelled by user"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
    }
    Ok(format!("{:08x}", hasher.finalize()))
}

fn dir_total_bytes(dir: &Path) -> u64 {
    let mut sum = 0u64;
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    sum = sum.saturating_add(dir_total_bytes(&p));
                } else {
                    sum = sum.saturating_add(meta.len());
                }
            }
        }
    }
    sum
}

fn copy_file_streaming<F>(
    src: &Path,
    dst: &Path,
    done: &mut u64,
    total: u64,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(&str, u64, u64) -> bool,
{
    let fname = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let stage = format!("Copying {fname}...");
    let mut r = File::open(src).map_err(|e| format!("Open source failed: {e}"))?;
    let mut w = File::create(dst).map_err(|e| format!("Create destination failed: {e}"))?;
    let mut buf = vec![0u8; 512 * 1024];
    loop {
        if !on_progress(&stage, *done, total) {
            drop(w);
            let _ = fs::remove_file(dst);
            return Err("Cancelled by user".into());
        }
        let n = r.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(|e| format!("Write error: {e}"))?;
        *done = done.saturating_add(n as u64);
    }
    w.flush().map_err(|e| format!("Flush error: {e}"))?;
    let _ = on_progress(&stage, *done, total.max(*done));
    Ok(())
}

fn copy_dir_streaming<F>(
    src: &Path,
    dst: &Path,
    done: &mut u64,
    total: u64,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(&str, u64, u64) -> bool,
{
    fs::create_dir_all(dst).map_err(|e| format!("Mkdir failed: {e}"))?;
    let rd = fs::read_dir(src).map_err(|e| format!("Read dir failed: {e}"))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("Dir entry failed: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_streaming(&from, &to, done, total, on_progress)?;
        } else {
            let _ = fs::remove_file(&to);
            if fs::hard_link(&from, &to).is_ok() {
                *done = done.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            } else {
                copy_file_streaming(&from, &to, done, total, on_progress)?;
            }
        }
    }
    Ok(())
}

// ---- Save Backup & Restore -------------------------------------------------

/// Create a timestamped ZIP backup of a game's saves inside `C:\RecompLauncher\saves-backups\`.
pub fn backup_game_saves(game: &InstalledGame) -> Result<Option<PathBuf>, String> {
    let install_dir = PathBuf::from(&game.install_dir);
    let mut sources: Vec<(PathBuf, String)> = Vec::new();

    if let Some(manifest) = &game.manifest {
        for raw_pat in &manifest.saves {
            let expanded = expand_tokens(raw_pat, &install_dir, &game.input_paths);
            let p = PathBuf::from(&expanded);
            if p.exists() {
                let rel = p
                    .strip_prefix(&install_dir)
                    .map(|r| format!("install/{}", r.to_string_lossy().replace('\\', "/")))
                    .unwrap_or_else(|_| {
                        format!(
                            "ext/{}",
                            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "save".into())
                        )
                    });
                sources.push((p, rel));
            }
        }
    }

    // Fallback scan inside install_dir for common save/config files & folders
    if sources.is_empty() {
        for candidate in ["saves", "save", "savedata", "config", "settings"] {
            let p = install_dir.join(candidate);
            if p.is_dir() {
                sources.push((p, format!("install/{candidate}")));
            }
        }
        if let Ok(rd) = fs::read_dir(&install_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.ends_with(".sav")
                        || name.ends_with(".srm")
                        || name.ends_with(".eep")
                        || name.ends_with(".fla")
                        || name.ends_with(".mpk")
                        || name.ends_with(".ini")
                        || name == "config.json"
                        || name == "settings.json"
                    {
                        sources.push((p, format!("install/{}", entry.file_name().to_string_lossy())));
                    }
                }
            }
        }
    }

    if sources.is_empty() {
        return Ok(None);
    }

    let backups_dir = config::saves_backup_dir();
    fs::create_dir_all(&backups_dir).map_err(|e| format!("Cannot create backups dir: {e}"))?;
    let ts = unix_now();
    let out_zip = backups_dir.join(format!("{}-{ts}.zip", slugify(&game.id)));
    let file = File::create(&out_zip).map_err(|e| format!("Cannot create backup ZIP: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut count = 0usize;

    for (src, prefix) in sources {
        if src.is_file() {
            if add_file_to_zip(&mut zip, &src, &prefix, opts).is_ok() {
                count += 1;
            }
        } else if src.is_dir() {
            count += add_dir_to_zip(&mut zip, &src, &prefix, opts);
        }
    }
    zip.finish().map_err(|e| format!("Backup ZIP finish failed: {e}"))?;
    if count == 0 {
        let _ = fs::remove_file(&out_zip);
        return Ok(None);
    }
    Ok(Some(out_zip))
}

fn add_file_to_zip(
    zip: &mut ZipWriter<File>,
    src: &Path,
    arc_name: &str,
    opts: SimpleFileOptions,
) -> io::Result<()> {
    let mut f = File::open(src)?;
    zip.start_file(arc_name, opts)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    io::copy(&mut f, zip)?;
    Ok(())
}

fn add_dir_to_zip(
    zip: &mut ZipWriter<File>,
    dir: &Path,
    prefix: &str,
    opts: SimpleFileOptions,
) -> usize {
    let mut added = 0;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        let child_name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        if p.is_dir() {
            added += add_dir_to_zip(zip, &p, &child_name, opts);
        } else if add_file_to_zip(zip, &p, &child_name, opts).is_ok() {
            added += 1;
        }
    }
    added
}

pub fn list_backups_for_game(game_id: &str) -> Vec<PathBuf> {
    let prefix = format!("{}-", slugify(game_id));
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(config::saves_backup_dir()) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with(&prefix) && name.ends_with(".zip") {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out.reverse(); // Newest first
    out
}

pub fn restore_latest_backup(game: &InstalledGame) -> Result<usize, String> {
    let backups = list_backups_for_game(&game.id);
    let latest = backups
        .first()
        .ok_or_else(|| "No save backup found for this game".to_owned())?;
    restore_backup_zip(latest, Path::new(&game.install_dir))
}

pub fn restore_backup_zip(zip_path: &Path, install_dir: &Path) -> Result<usize, String> {
    let file = File::open(zip_path).map_err(|e| format!("Open backup failed: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid backup ZIP: {e}"))?;
    let mut restored = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("ZIP entry error: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let rel = enclosed
            .strip_prefix("install")
            .or_else(|_| enclosed.strip_prefix("ext"))
            .unwrap_or(&enclosed);
        let dst = install_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Mkdir failed: {e}"))?;
        }
        let mut out = File::create(&dst).map_err(|e| format!("Write failed: {e}"))?;
        io::copy(&mut entry, &mut out).map_err(|e| format!("Restore copy failed: {e}"))?;
        restored += 1;
    }
    Ok(restored)
}

pub fn uninstall_game(game: &InstalledGame, backup_first: bool) -> Result<(), String> {
    if backup_first {
        let _ = backup_game_saves(game);
    }
    let dir = Path::new(&game.install_dir);
    if dir.is_dir() {
        fs::remove_dir_all(dir).map_err(|e| format!("Cannot remove game folder: {e}"))?;
    }
    let mut db = load_installed_db();
    db.retain(|g| !g.id.eq_ignore_ascii_case(&game.id));
    save_installed_db(&db).map_err(|e| format!("Cannot update installed.json: {e}"))?;
    Ok(())
}

// ---- Token expansion helpers -----------------------------------------------

pub fn expand_tokens_pub(raw: &str, install_dir: &Path, inputs: &BTreeMap<String, String>) -> String {
    expand_tokens(raw, install_dir, inputs)
}

fn expand_tokens(raw: &str, install_dir: &Path, inputs: &BTreeMap<String, String>) -> String {
    let user_home = PathBuf::from(r"C:\users\prospero");
    let mut out = raw
        .replace("{install}", &install_dir.to_string_lossy())
        .replace("{data}", &install_dir.to_string_lossy())
        .replace("{local}", &user_home.join(r"AppData\Local").to_string_lossy())
        .replace("{roaming}", &user_home.join(r"AppData\Roaming").to_string_lossy())
        .replace("{documents}", &user_home.join("Documents").to_string_lossy())
        .replace("{user}", &user_home.to_string_lossy());
    if let Some(game_path) = inputs.get("game") {
        out = out.replace("{game}", game_path);
    }
    for (k, v) in inputs {
        out = out.replace(&format!("{{input:{k}}}"), v);
    }
    if out.contains(":\\") || out.contains(":/") {
        out = out.replace('/', "\\");
    }
    out
}

fn quote_arg(s: &str) -> String {
    if s.contains(' ') && !(s.starts_with('"') && s.ends_with('"')) {
        format!("\"{s}\"")
    } else {
        s.to_owned()
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_resolves_inputs_and_saves_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rl_lib_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("MyRecomp.exe"), b"MZ").unwrap();
        fs::write(dir.join("save0.sav"), b"hello-save").unwrap();

        let manifest: RecompManifest = serde_json::from_str(
            r#"{
                "start": { "program": ["MyRecomp.exe"], "args": ["--rom", "{input:rom}"] },
                "inputs": [{ "id": "rom", "label": "N64 ROM", "into": ".", "name": "baserom.z64" }],
                "saves": ["{install}/save0.sav"]
            }"#,
        )
        .unwrap();

        let mut game = InstalledGame {
            id: "my-recomp".into(),
            name: "My Recomp".into(),
            origin: "N64".into(),
            repo: "owner/repo".into(),
            version: "1.0.0".into(),
            install_dir: dir.to_string_lossy().into_owned(),
            executable_rel: "MyRecomp.exe".into(),
            custom_args: String::new(),
            input_mode: PcInputMode::Auto,
            graphics_override: GraphicsOverride::Auto,
            favorite: false,
            cover_url: String::new(),
            cover_file: String::new(),
            needs: String::new(),
            input_paths: BTreeMap::new(),
            arg_settings: BTreeMap::new(),
            prepare_completed: false,
            installed_at: 0,
            discovered_local: false,
            pe_info: PeInfo::default(),
            available_exes: vec!["MyRecomp.exe".into()],
            manifest: Some(manifest),
        };

        assert!(game.needs_setup());
        let src_rom = dir.join("picked.z64");
        fs::write(&src_rom, b"ROMDATA1234").unwrap();
        let inp = game.setup_inputs().remove(0);
        let placed = place_setup_input(&mut game, &inp, &src_rom).unwrap();
        assert_eq!(placed.destination, dir.join("baserom.z64"));
        assert!(!game.needs_setup());

        let (_, _, args, _) = game.resolve_launch_plan();
        assert!(args.unwrap().contains("baserom.z64"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn autolink_fills_required_game_only_and_skips_optional_dlc() {
        let dir = std::env::temp_dir().join(format!("rl_autolink_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("halo2_recomp.exe"), b"MZ").unwrap();
        fs::write(dir.join("halo2_import.exe"), b"MZ").unwrap();
        let iso = dir.join("Halo 2.iso");
        fs::write(&iso, b"XDVDFS").unwrap();

        let manifest: RecompManifest = serde_json::from_str(
            r#"{
                "start": { "program": ["halo2_recomp.exe"] },
                "prepare": {
                    "program": ["halo2_import.exe"],
                    "args": ["--prepare", "--game={input:game}", "--mappack={input:dlc1}"],
                    "done": ["{install}/game_files/.halo2-prepared"]
                },
                "inputs": [
                    { "id": "game", "role": "game", "label": "Halo 2 disc" },
                    { "id": "dlc1", "role": "dlc", "optional": true, "label": "Map Pack disc" }
                ]
            }"#,
        )
        .unwrap();

        let mut game = InstalledGame {
            id: "halo2-recomp".into(),
            name: "Halo 2 Recomp".into(),
            origin: "xbox".into(),
            repo: "dalves408/halo2-recomp".into(),
            version: "1.1.9".into(),
            install_dir: dir.to_string_lossy().into_owned(),
            executable_rel: "halo2_recomp.exe".into(),
            custom_args: String::new(),
            input_mode: PcInputMode::Auto,
            graphics_override: GraphicsOverride::Auto,
            favorite: false,
            cover_url: String::new(),
            cover_file: String::new(),
            needs: String::new(),
            input_paths: BTreeMap::new(),
            arg_settings: BTreeMap::new(),
            prepare_completed: false,
            installed_at: 0,
            discovered_local: false,
            pe_info: PeInfo::default(),
            available_exes: vec!["halo2_recomp.exe".into(), "halo2_import.exe".into()],
            manifest: Some(manifest),
        };

        let notes = auto_link_game_inputs_with_progress(&mut game, Some(&iso), None, |_, _, _| true).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(game.input_paths.contains_key("game"));
        assert!(!game.input_paths.contains_key("dlc1"), "optional dlc1 must never be auto-filled with base game ISO");

        let (_, _, prep_args, _) = game.resolve_prepare_plan().unwrap();
        let prep_args = prep_args.unwrap();
        assert!(prep_args.contains("--game="));
        assert!(!prep_args.contains("--mappack="), "missing optional dlc1 arg must be omitted: {prep_args}");
        let _ = fs::remove_dir_all(&dir);
    }
}

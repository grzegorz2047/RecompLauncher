//! Streaming HTTPS downloader, SHA-256 verifier, and pure-Rust in-process archive extractor
//! (`zip`, `7z`, `tar.gz`, `tar.xz`, `tar.zst`, standalone `.exe`) for single-process PS5 Wine.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::catalog::{self, CatalogApp};
use crate::config;
use crate::handoff::{GraphicsOverride, PcInputMode, PeInfo};
use crate::library::{self, InstalledGame};

#[derive(Debug, Clone, Default)]
pub struct InstallProgress {
    pub app_id: String,
    pub app_name: String,
    pub stage: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub active: bool,
    pub finished: bool,
    pub error: Option<String>,
    pub installed_version: Option<String>,
    pub completion_note: String,
}

#[derive(Clone, Default)]
pub struct InstallManager {
    pub state: Arc<Mutex<InstallProgress>>,
    pub cancel: Arc<AtomicBool>,
    pub completed_dirty: Arc<AtomicBool>,
}

impl InstallManager {
    pub fn snapshot(&self) -> InstallProgress {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn is_busy(&self) -> bool {
        self.state.lock().map(|g| g.active).unwrap_or(false)
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn take_completed(&self) -> bool {
        self.completed_dirty.swap(false, Ordering::AcqRel)
    }

    /// Launch a background download + verify + extract + register job for `app`.
    pub fn start_install(
        &self,
        app: CatalogApp,
        install_root: PathBuf,
        auto_backup: bool,
    ) -> Result<(), String> {
        self.start_install_with_autolink(app, install_root, auto_backup, None)
    }

    /// Launch a background download + extract + optional automatic local game-copy/keys linking job.
    pub fn start_install_with_autolink(
        &self,
        app: CatalogApp,
        install_root: PathBuf,
        auto_backup: bool,
        autolink: Option<(PathBuf, Option<PathBuf>)>,
    ) -> Result<(), String> {
        {
            let mut st = self.state.lock().map_err(|_| "lock poisoned")?;
            if st.active {
                return Err(format!("Already busy with {}", st.app_name));
            }
            *st = InstallProgress {
                app_id: app.id.clone(),
                app_name: app.display_name().to_owned(),
                stage: "Checking release...".into(),
                done_bytes: 0,
                total_bytes: 0,
                speed_bps: 0.0,
                active: true,
                finished: false,
                error: None,
                installed_version: None,
                completion_note: String::new(),
            };
        }
        self.cancel.store(false, Ordering::Release);

        let state = Arc::clone(&self.state);
        let cancel = Arc::clone(&self.cancel);
        let done_flag = Arc::clone(&self.completed_dirty);

        thread::spawn(move || {
            let outcome = run_install_pipeline(&app, &install_root, auto_backup, autolink, &state, &cancel);
            if let Ok(mut st) = state.lock() {
                st.active = false;
                st.finished = true;
                match outcome {
                    Ok((ver, note)) => {
                        st.stage = format!("Installed {ver}");
                        st.installed_version = Some(ver);
                        st.completion_note = note;
                        st.error = None;
                    }
                    Err(e) => {
                        st.stage = "Failed".into();
                        st.error = Some(e);
                    }
                }
            }
            done_flag.store(true, Ordering::Release);
        });
        Ok(())
    }

    /// Run a single setup-input placement (copy / hard-link / ISO9660 / XDVDFS unpack / CRC32) on a background thread.
    pub fn start_place_input(
        &self,
        mut game: InstalledGame,
        input: library::SetupInput,
        source: PathBuf,
    ) -> Result<(), String> {
        {
            let mut st = self.state.lock().map_err(|_| "lock poisoned")?;
            if st.active {
                return Err(format!("Already busy with {}", st.app_name));
            }
            *st = InstallProgress {
                app_id: game.id.clone(),
                app_name: game.name.clone(),
                stage: "Preparing file copy...".into(),
                done_bytes: 0,
                total_bytes: 0,
                speed_bps: 0.0,
                active: true,
                finished: false,
                error: None,
                installed_version: None,
                completion_note: String::new(),
            };
        }
        self.cancel.store(false, Ordering::Release);
        let state = Arc::clone(&self.state);
        let cancel = Arc::clone(&self.cancel);
        let done_flag = Arc::clone(&self.completed_dirty);

        thread::spawn(move || {
            let started = Instant::now();
            let mut last_ui = Instant::now();
            let res = library::place_setup_input_with_progress(&mut game, &input, &source, |stage, done, total| {
                if cancel.load(Ordering::Acquire) {
                    return false;
                }
                if last_ui.elapsed() >= Duration::from_millis(120) || done == total {
                    last_ui = Instant::now();
                    let elapsed = started.elapsed().as_secs_f64().max(0.05);
                    if let Ok(mut st) = state.lock() {
                        st.stage = stage.to_owned();
                        st.done_bytes = done;
                        st.total_bytes = total;
                        st.speed_bps = if done > 0 { done as f64 / elapsed } else { 0.0 };
                    }
                }
                true
            });
            let note = match res {
                Ok(outcome) => {
                    game.discovered_local = false;
                    let _ = library::upsert_installed_game(game);
                    if let Some(bytes) = outcome.unpacked_bytes {
                        Ok(format!("Unpacked disc ({})", config::format_bytes_human(bytes)))
                    } else if let (Some(crc), Some(true)) = (outcome.crc32_hex.as_ref(), outcome.crc_verified) {
                        Ok(format!("Verified CRC32 {crc}"))
                    } else {
                        Ok(format!("Linked {}", outcome.destination.display()))
                    }
                }
                Err(e) => Err(e),
            };
            if let Ok(mut st) = state.lock() {
                st.active = false;
                st.finished = true;
                match note {
                    Ok(msg) => {
                        st.completion_note = msg;
                        st.error = None;
                    }
                    Err(e) => {
                        st.stage = "Failed".into();
                        st.error = Some(e);
                    }
                }
            }
            done_flag.store(true, Ordering::Release);
        });
        Ok(())
    }

    /// Auto-link detected local copy + optional `prod.keys` into an already-installed game on a background thread.
    pub fn start_auto_link(
        &self,
        mut game: InstalledGame,
        copy: PathBuf,
        keys: Option<PathBuf>,
    ) -> Result<(), String> {
        {
            let mut st = self.state.lock().map_err(|_| "lock poisoned")?;
            if st.active {
                return Err(format!("Already busy with {}", st.app_name));
            }
            *st = InstallProgress {
                app_id: game.id.clone(),
                app_name: game.name.clone(),
                stage: "Linking game files...".into(),
                done_bytes: 0,
                total_bytes: 0,
                speed_bps: 0.0,
                active: true,
                finished: false,
                error: None,
                installed_version: None,
                completion_note: String::new(),
            };
        }
        self.cancel.store(false, Ordering::Release);
        let state = Arc::clone(&self.state);
        let cancel = Arc::clone(&self.cancel);
        let done_flag = Arc::clone(&self.completed_dirty);

        thread::spawn(move || {
            let started = Instant::now();
            let mut last_ui = Instant::now();
            let res = library::auto_link_game_inputs_with_progress(
                &mut game,
                Some(&copy),
                keys.as_deref(),
                |stage, done, total| {
                    if cancel.load(Ordering::Acquire) {
                        return false;
                    }
                    if last_ui.elapsed() >= Duration::from_millis(120) || done == total {
                        last_ui = Instant::now();
                        let elapsed = started.elapsed().as_secs_f64().max(0.05);
                        if let Ok(mut st) = state.lock() {
                            st.stage = stage.to_owned();
                            st.done_bytes = done;
                            st.total_bytes = total;
                            st.speed_bps = if done > 0 { done as f64 / elapsed } else { 0.0 };
                        }
                    }
                    true
                },
            );
            if let Ok(mut st) = state.lock() {
                st.active = false;
                st.finished = true;
                match res {
                    Ok(notes) => {
                        st.completion_note = notes.join(", ");
                        st.error = None;
                    }
                    Err(e) => {
                        st.stage = "Failed".into();
                        st.error = Some(e);
                    }
                }
            }
            done_flag.store(true, Ordering::Release);
        });
        Ok(())
    }
}

fn set_stage(state: &Arc<Mutex<InstallProgress>>, stage: impl Into<String>) {
    if let Ok(mut st) = state.lock() {
        st.stage = stage.into();
    }
}

fn run_install_pipeline(
    app: &CatalogApp,
    install_root: &Path,
    auto_backup: bool,
    autolink: Option<(PathBuf, Option<PathBuf>)>,
    state: &Arc<Mutex<InstallProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<(String, String), String> {
    set_stage(state, "Resolving latest Windows release...");
    let dl = catalog::resolve_windows_download(app)?;
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled by user".into());
    }

    fs::create_dir_all(install_root).map_err(|e| format!("Cannot create install root: {e}"))?;
    let slug = library::slugify(&app.id);
    let temp_dir = install_root.join(format!("_tmp_{slug}"));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).map_err(|e| format!("Cannot create staging folder: {e}"))?;

    let archive_path = temp_dir.join(&dl.filename);
    set_stage(state, format!("Downloading {}...", dl.filename));
    let actual_sha = match stream_download(&dl.url, &archive_path, dl.size, state, cancel) {
        Ok(sha) => sha,
        Err(primary_err) => {
            if let Some(api_url) = &dl.fallback_api_url {
                set_stage(state, "Retrying via GitHub API asset endpoint...");
                stream_download_api(api_url, &archive_path, dl.size, state, cancel)
                    .map_err(|e| format!("{primary_err}; fallback failed: {e}"))?
            } else {
                let _ = fs::remove_dir_all(&temp_dir);
                return Err(primary_err);
            }
        }
    };

    if let Some(expected) = &dl.expected_sha256 {
        if let Ok(mut st) = state.lock() {
            st.stage = "Verifying SHA-256...".into();
            st.done_bytes = 0;
            st.total_bytes = 0;
            st.speed_bps = 0.0;
        }
        if !actual_sha.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(format!(
                "SHA-256 mismatch (expected {}..., got {}...)",
                &expected[..12.min(expected.len())],
                &actual_sha[..12.min(actual_sha.len())]
            ));
        }
    }

    if cancel.load(Ordering::Acquire) {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("Cancelled by user".into());
    }

    let extract_dir = temp_dir.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|e| format!("Mkdir extract failed: {e}"))?;
    if let Ok(mut st) = state.lock() {
        st.stage = format!("Extracting {}...", dl.filename);
        st.done_bytes = 0;
        st.total_bytes = 0;
        st.speed_bps = 0.0;
    }
    if let Err(e) = extract_archive_with_progress(&archive_path, &extract_dir, Some(state), Some(cancel)) {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(e);
    }
    let _ = fs::remove_file(&archive_path);
    unwrap_single_root_dir(&extract_dir);

    let final_dir = install_root.join(&slug);
    // Pre-update save backup when updating an existing install
    if final_dir.is_dir() && auto_backup {
        set_stage(state, "Backing up existing saves...");
        if let Some(existing) = library::load_installed_db()
            .into_iter()
            .find(|g| g.id.eq_ignore_ascii_case(&app.id))
        {
            let _ = library::backup_game_saves(&existing);
        }
    }

    if let Ok(mut st) = state.lock() {
        st.stage = "Finalizing installation...".into();
        st.done_bytes = 0;
        st.total_bytes = 0;
        st.speed_bps = 0.0;
    }
    merge_or_move_dir(&extract_dir, &final_dir)?;
    let _ = fs::remove_dir_all(&temp_dir);

    library::save_catalog_manifest_if_missing(&final_dir, app.launcher.as_ref());
    let manifest = library::load_manifest_for_dir(&final_dir);
    let exes = library::find_windows_executables(&final_dir);
    let picked_exe = manifest
        .as_ref()
        .and_then(|m| m.start.as_ref())
        .and_then(|s| library::find_program_in(&final_dir, &s.program))
        .and_then(|p| p.strip_prefix(&final_dir).ok().map(|r| r.to_string_lossy().into_owned()))
        .or_else(|| exes.first().cloned())
        .unwrap_or_default();

    let mut installed = InstalledGame {
        id: app.id.clone(),
        name: app.display_name().to_owned(),
        origin: app.origin.clone(),
        repo: app.repo.clone(),
        version: dl.version.clone(),
        install_dir: final_dir.to_string_lossy().into_owned(),
        executable_rel: picked_exe,
        custom_args: String::new(),
        input_mode: PcInputMode::Auto,
        graphics_override: GraphicsOverride::Auto,
        favorite: false,
        cover_url: app.cover_url(),
        cover_file: String::new(),
        needs: app.needs.clone(),
        input_paths: Default::default(),
        arg_settings: Default::default(),
        prepare_completed: false,
        installed_at: library::unix_now(),
        discovered_local: false,
        pe_info: PeInfo::default(),
        available_exes: exes,
        manifest,
    };
    library::upsert_from_installer(installed.clone()).map_err(|e| format!("Save DB failed: {e}"))?;

    // If a matched local game copy was passed and this game isn't a PC compiler, link/copy it HERE
    // on the background worker thread (with live streaming progress) so the UI thread NEVER blocks!
    let mut linked_note = String::new();
    if let Some((cp, kp)) = autolink {
        if !installed.needs_pc_build() {
            let started = Instant::now();
            let mut last_ui = Instant::now();
            match library::auto_link_game_inputs_with_progress(
                &mut installed,
                Some(&cp),
                kp.as_deref(),
                |stage, done, total| {
                    if cancel.load(Ordering::Acquire) {
                        return false;
                    }
                    if last_ui.elapsed() >= Duration::from_millis(120) || done == total {
                        last_ui = Instant::now();
                        let elapsed = started.elapsed().as_secs_f64().max(0.05);
                        if let Ok(mut st) = state.lock() {
                            st.stage = stage.to_owned();
                            st.done_bytes = done;
                            st.total_bytes = total;
                            st.speed_bps = if done > 0 { done as f64 / elapsed } else { 0.0 };
                        }
                    }
                    true
                },
            ) {
                Ok(notes) => linked_note = notes.join(", "),
                Err(_) if cancel.load(Ordering::Acquire) => {
                    linked_note = "File copy cancelled".into();
                }
                Err(_) => {}
            }
        }
    }

    Ok((dl.version, linked_note))
}

fn stream_download(
    url: &str,
    dst: &Path,
    hint_size: u64,
    state: &Arc<Mutex<InstallProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, String> {
    let client = Client::builder()
        .user_agent(format!("RecompLauncher-PS5/{}", config::APP_VERSION))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("HTTP error: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Download request failed: {e}"))?;
    pump_response(resp, dst, hint_size, state, cancel)
}

fn stream_download_api(
    url: &str,
    dst: &Path,
    hint_size: u64,
    state: &Arc<Mutex<InstallProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, String> {
    let client = Client::builder()
        .user_agent(format!("RecompLauncher-PS5/{}", config::APP_VERSION))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("HTTP error: {e}"))?;
    let resp = client
        .get(url)
        .header("Accept", "application/octet-stream")
        .send()
        .map_err(|e| format!("API asset request failed: {e}"))?;
    pump_response(resp, dst, hint_size, state, cancel)
}

fn pump_response(
    mut resp: reqwest::blocking::Response,
    dst: &Path,
    hint_size: u64,
    state: &Arc<Mutex<InstallProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, String> {
    if !resp.status().is_success() {
        return Err(format!("Server returned HTTP {}", resp.status().as_u16()));
    }
    let total = resp.content_length().unwrap_or(hint_size);
    if let Ok(mut st) = state.lock() {
        st.total_bytes = total;
        st.done_bytes = 0;
    }
    let mut out = File::create(dst).map_err(|e| format!("Cannot create file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    let started = Instant::now();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled by user".into());
        }
        let n = resp.read(&mut buf).map_err(|e| format!("Network read error: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| format!("Disk write error: {e}"))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        let elapsed = started.elapsed().as_secs_f64().max(0.05);
        if let Ok(mut st) = state.lock() {
            st.done_bytes = done;
            st.speed_bps = done as f64 / elapsed;
        }
    }
    out.flush().map_err(|e| format!("Disk flush error: {e}"))?;
    Ok(hex::encode(hasher.finalize()))
}

/// Safe pure-Rust extraction supporting `.zip`, `.7z`, `.tar.gz`, `.tar.xz`, `.tar.zst`, and `.exe`.
pub fn extract_archive_in_process(archive: &Path, dest: &Path) -> Result<(), String> {
    extract_archive_with_progress(archive, dest, None, None)
}

fn copy_buffered<R: Read, W: Write>(reader: &mut R, writer: &mut W, buf: &mut [u8]) -> io::Result<u64> {
    let mut total = 0u64;
    loop {
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok(total)
}

/// Fast buffered pure-Rust extraction with live per-file progress reporting and cancellation support.
pub fn extract_archive_with_progress(
    archive: &Path,
    dest: &Path,
    state: Option<&Arc<Mutex<InstallProgress>>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    let name = archive
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let mut copy_buf = vec![0u8; 512 * 1024];

    if name.ends_with(".zip") {
        let file = File::open(archive).map_err(|e| format!("Open ZIP failed: {e}"))?;
        let reader = BufReader::with_capacity(256 * 1024, file);
        let mut zip = ZipArchive::new(reader).map_err(|e| format!("Invalid ZIP: {e}"))?;
        let total_entries = zip.len();
        if let Some(st_arc) = state {
            if let Ok(mut st) = st_arc.lock() {
                st.done_bytes = 0;
                st.total_bytes = total_entries as u64;
                st.speed_bps = 0.0;
            }
        }
        let mut last_ui = Instant::now();
        for i in 0..total_entries {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err("Cancelled by user".into());
            }
            let mut entry = zip.by_index(i).map_err(|e| format!("ZIP entry error: {e}"))?;
            let Some(rel) = entry.enclosed_name() else {
                continue;
            };
            let target = safe_join(dest, &rel)?;
            if entry.is_dir() {
                fs::create_dir_all(&target).map_err(|e| format!("Mkdir failed: {e}"))?;
            } else {
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p).map_err(|e| format!("Mkdir failed: {e}"))?;
                }
                let mut out = File::create(&target).map_err(|e| format!("Create file failed: {e}"))?;
                copy_buffered(&mut entry, &mut out, &mut copy_buf)
                    .map_err(|e| format!("Extract ZIP entry failed: {e}"))?;
            }
            if let Some(st_arc) = state {
                if i + 1 == total_entries || last_ui.elapsed() >= Duration::from_millis(120) {
                    last_ui = Instant::now();
                    if let Ok(mut st) = st_arc.lock() {
                        st.done_bytes = (i + 1) as u64;
                        st.total_bytes = total_entries as u64;
                        st.stage = format!("Extracting files ({}/{})", i + 1, total_entries);
                    }
                }
            }
        }
        Ok(())
    } else if name.ends_with(".7z") {
        sevenz_rust::decompress_file(archive, dest)
            .map_err(|e| format!("7z extraction failed: {e}"))
    } else if name.ends_with(".rar") {
        let mut ar = unrar::Archive::new(archive)
            .open_for_processing()
            .map_err(|e| format!("Open RAR failed: {e}"))?;
        let mut count = 0usize;
        let mut last_ui = Instant::now();
        while let Some(header) = ar.read_header().map_err(|e| format!("RAR header error: {e}"))? {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err("Cancelled by user".into());
            }
            let is_dir = header.entry().is_directory();
            let entry_path = header.entry().filename.clone();
            if is_dir {
                if let Ok(target) = safe_join(dest, &entry_path) {
                    let _ = fs::create_dir_all(&target);
                }
                ar = header.skip().map_err(|e| format!("RAR skip failed: {e}"))?;
            } else {
                let target = safe_join(dest, &entry_path)?;
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p).map_err(|e| format!("Mkdir failed: {e}"))?;
                }
                ar = header
                    .extract_to(&target)
                    .map_err(|e| format!("Extract RAR entry failed: {e}"))?;
                count += 1;
                if let Some(st_arc) = state {
                    if last_ui.elapsed() >= Duration::from_millis(120) {
                        last_ui = Instant::now();
                        if let Ok(mut st) = st_arc.lock() {
                            st.stage = format!("Extracting RAR ({count} files)...");
                        }
                    }
                }
            }
        }
        Ok(())
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let f = File::open(archive).map_err(|e| format!("Open tar.gz failed: {e}"))?;
        unpack_tar_safely(GzDecoder::new(BufReader::with_capacity(256 * 1024, f)), dest, state, cancel, &mut copy_buf)
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        let f = File::open(archive).map_err(|e| format!("Open tar.zst failed: {e}"))?;
        let dec = zstd::stream::read::Decoder::new(BufReader::with_capacity(256 * 1024, f))
            .map_err(|e| format!("Zstd init failed: {e}"))?;
        unpack_tar_safely(dec, dest, state, cancel, &mut copy_buf)
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        let f = File::open(archive).map_err(|e| format!("Open tar.xz failed: {e}"))?;
        let mut reader = BufReader::with_capacity(256 * 1024, f);
        let mut decoded = Vec::new();
        lzma_rs::xz_decompress(&mut reader, &mut decoded)
            .map_err(|e| format!("XZ decompress failed: {e}"))?;
        unpack_tar_safely(io::Cursor::new(decoded), dest, state, cancel, &mut copy_buf)
    } else if name.ends_with(".exe") {
        let fname = archive.file_name().ok_or("Missing exe filename")?;
        fs::copy(archive, dest.join(fname)).map_err(|e| format!("Copy exe failed: {e}"))?;
        Ok(())
    } else {
        Err(format!("Unsupported archive format: {name}"))
    }
}

fn unpack_tar_safely<R: Read>(
    reader: R,
    dest: &Path,
    state: Option<&Arc<Mutex<InstallProgress>>>,
    cancel: Option<&Arc<AtomicBool>>,
    copy_buf: &mut [u8],
) -> Result<(), String> {
    let mut ar = tar::Archive::new(reader);
    let entries = ar.entries().map_err(|e| format!("Read TAR failed: {e}"))?;
    let mut count = 0usize;
    let mut last_ui = Instant::now();
    for entry in entries {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err("Cancelled by user".into());
        }
        let mut entry = entry.map_err(|e| format!("TAR entry failed: {e}"))?;
        let rel = entry.path().map_err(|e| format!("TAR path failed: {e}"))?.into_owned();
        let target = safe_join(dest, &rel)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("Mkdir failed: {e}"))?;
        } else if kind.is_file() {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p).map_err(|e| format!("Mkdir failed: {e}"))?;
            }
            let mut out = File::create(&target).map_err(|e| format!("Create file failed: {e}"))?;
            copy_buffered(&mut entry, &mut out, copy_buf)
                .map_err(|e| format!("Extract TAR file failed: {e}"))?;
            count += 1;
            if let Some(st_arc) = state {
                if last_ui.elapsed() >= Duration::from_millis(120) {
                    last_ui = Instant::now();
                    if let Ok(mut st) = st_arc.lock() {
                        st.stage = format!("Extracting files ({count})...");
                    }
                }
            }
        }
    }
    Ok(())
}

fn safe_join(base: &Path, rel: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => clean.push(p),
            Component::CurDir => {}
            _ => return Err(format!("Blocked unsafe archive path: {}", rel.display())),
        }
    }
    Ok(base.join(clean))
}

fn unwrap_single_root_dir(dir: &Path) {
    let Ok(entries): Result<Vec<_>, _> = fs::read_dir(dir).map(|rd| rd.flatten().collect()) else {
        return;
    };
    if entries.len() != 1 || !entries[0].path().is_dir() {
        return;
    }
    let inner = entries[0].path();
    let Ok(children) = fs::read_dir(&inner) else {
        return;
    };
    for child in children.flatten() {
        let dst = dir.join(child.file_name());
        let _ = fs::rename(child.path(), dst);
    }
    let _ = fs::remove_dir(&inner);
}

fn merge_or_move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if !dst.exists() {
        if fs::rename(src, dst).is_ok() {
            return Ok(());
        }
    }
    fs::create_dir_all(dst).map_err(|e| format!("Mkdir dest failed: {e}"))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Read extracted dir failed: {e}"))? {
        let entry = entry.map_err(|e| format!("Dir entry failed: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            merge_or_move_dir(&from, &to)?;
        } else {
            if to.exists() {
                let _ = fs::remove_file(&to);
            }
            if fs::rename(&from, &to).is_err() {
                fs::copy(&from, &to).map_err(|e| format!("Install copy failed: {e}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extract_zip_unwraps_single_folder_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("rl_zip_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let zpath = dir.join("release.zip");
        {
            let f = File::create(&zpath).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("TopFolder/Game.exe", opts).unwrap();
            zw.write_all(b"MZTEST").unwrap();
            zw.finish().unwrap();
        }
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        extract_archive_in_process(&zpath, &out).unwrap();
        unwrap_single_root_dir(&out);
        assert_eq!(fs::read(out.join("Game.exe")).unwrap(), b"MZTEST");

        assert!(safe_join(&out, Path::new("../escape.txt")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

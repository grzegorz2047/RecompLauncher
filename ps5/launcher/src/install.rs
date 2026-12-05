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
        {
            let mut st = self.state.lock().map_err(|_| "lock poisoned")?;
            if st.active {
                return Err(format!("Already installing {}", st.app_name));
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
            };
        }
        self.cancel.store(false, Ordering::Release);

        let state = Arc::clone(&self.state);
        let cancel = Arc::clone(&self.cancel);
        let done_flag = Arc::clone(&self.completed_dirty);

        thread::spawn(move || {
            let outcome = run_install_pipeline(&app, &install_root, auto_backup, &state, &cancel);
            if let Ok(mut st) = state.lock() {
                st.active = false;
                st.finished = true;
                match outcome {
                    Ok(ver) => {
                        st.stage = format!("Installed {ver}");
                        st.installed_version = Some(ver);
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
    state: &Arc<Mutex<InstallProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, String> {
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
        set_stage(state, "Verifying SHA-256...");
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
    set_stage(state, format!("Extracting {}...", dl.filename));
    if let Err(e) = extract_archive_in_process(&archive_path, &extract_dir) {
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

    set_stage(state, "Finalizing installation...");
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

    let installed = InstalledGame {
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
    library::upsert_from_installer(installed).map_err(|e| format!("Save DB failed: {e}"))?;
    Ok(dl.version)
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
    let name = archive
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if name.ends_with(".zip") {
        let file = File::open(archive).map_err(|e| format!("Open ZIP failed: {e}"))?;
        let mut zip = ZipArchive::new(file).map_err(|e| format!("Invalid ZIP: {e}"))?;
        for i in 0..zip.len() {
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
                io::copy(&mut entry, &mut out).map_err(|e| format!("Extract ZIP entry failed: {e}"))?;
            }
        }
        Ok(())
    } else if name.ends_with(".7z") {
        sevenz_rust::decompress_file(archive, dest)
            .map_err(|e| format!("7z extraction failed: {e}"))
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let f = File::open(archive).map_err(|e| format!("Open tar.gz failed: {e}"))?;
        unpack_tar_safely(GzDecoder::new(BufReader::new(f)), dest)
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        let f = File::open(archive).map_err(|e| format!("Open tar.zst failed: {e}"))?;
        let dec = zstd::stream::read::Decoder::new(BufReader::new(f))
            .map_err(|e| format!("Zstd init failed: {e}"))?;
        unpack_tar_safely(dec, dest)
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        let f = File::open(archive).map_err(|e| format!("Open tar.xz failed: {e}"))?;
        let mut reader = BufReader::new(f);
        let mut decoded = Vec::new();
        lzma_rs::xz_decompress(&mut reader, &mut decoded)
            .map_err(|e| format!("XZ decompress failed: {e}"))?;
        unpack_tar_safely(io::Cursor::new(decoded), dest)
    } else if name.ends_with(".exe") {
        let fname = archive.file_name().ok_or("Missing exe filename")?;
        fs::copy(archive, dest.join(fname)).map_err(|e| format!("Copy exe failed: {e}"))?;
        Ok(())
    } else {
        Err(format!("Unsupported archive format: {name}"))
    }
}

fn unpack_tar_safely<R: Read>(reader: R, dest: &Path) -> Result<(), String> {
    let mut ar = tar::Archive::new(reader);
    let entries = ar.entries().map_err(|e| format!("Read TAR failed: {e}"))?;
    for entry in entries {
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
            io::copy(&mut entry, &mut out).map_err(|e| format!("Extract TAR file failed: {e}"))?;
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

//! Built-in LAN Web Companion for RecompLauncher PS5 (port 8362).
//!
//! Scan the QR code on a phone or PC on the same Wi-Fi to:
//! - Search the full `recomplauncher.com` catalog with a real keyboard and trigger 1-click PS5 installs
//! - Stream-upload ROMs, ISOs, or portable archives directly to PS5 storage (and optionally place
//!   them straight into a game's Easy Setup input slot)
//! - Edit scan folders (`game_paths.txt`), create/download save backups, and download diagnostic logs ZIP

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::catalog::CatalogApp;
use crate::config;
use crate::install::InstallManager;
use crate::library;

const PREFERRED_PORT: u16 = 8362;
const SESSION_COOKIE: &str = "rlps5_session";
const MAX_SMALL_BODY: usize = 256 * 1024;
const MAX_UPLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB streaming cap
const PIN_FREE_ATTEMPTS: u32 = 5;
const PIN_BASE_LOCKOUT: Duration = Duration::from_secs(30);
const PIN_MAX_LOCKOUT: Duration = Duration::from_secs(600);

pub struct WebCompanion {
    pub url: String,
    pub qr_url: String,
    pub pin: String,
    stop: Arc<AtomicBool>,
    pub dirty: Arc<AtomicBool>,
    pub restart_requested: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WebCompanion {
    pub fn start(
        catalog_ref: Arc<Mutex<Vec<CatalogApp>>>,
        installer: InstallManager,
    ) -> Option<Self> {
        let listener = TcpListener::bind(("0.0.0.0", PREFERRED_PORT))
            .or_else(|_| TcpListener::bind(("0.0.0.0", 0)))
            .ok()?;
        let port = listener.local_addr().ok()?.port();
        let _ = listener.set_nonblocking(true);

        let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".into());
        let pin = generate_pin();
        let url = format!("http://{ip}:{port}");
        let qr_url = format!("{url}/?pin={pin}");

        let stop = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(false));
        let restart_requested = Arc::new(AtomicBool::new(false));

        let stop_bg = Arc::clone(&stop);
        let dirty_bg = Arc::clone(&dirty);
        let restart_bg = Arc::clone(&restart_requested);
        let pin_bg = pin.clone();
        let session_bg = generate_session_token();

        let thread = thread::spawn(move || {
            let mut guard = PinGuard::default();
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                        handle_connection(
                            stream,
                            &pin_bg,
                            &session_bg,
                            &mut guard,
                            &catalog_ref,
                            &installer,
                            &dirty_bg,
                            &restart_bg,
                        );
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });

        Some(Self {
            url,
            qr_url,
            pin,
            stop,
            dirty,
            restart_requested,
            thread: Some(thread),
        })
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn take_restart_requested(&self) -> bool {
        self.restart_requested.swap(false, Ordering::AcqRel)
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WebCompanion {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Default)]
struct PinGuard {
    wrong_seen: HashSet<String>,
    failures: u32,
    locked_until: Option<Instant>,
}

impl PinGuard {
    fn check(&mut self, supplied: &str, expected: &str) -> Result<(), u64> {
        let now = Instant::now();
        if let Some(until) = self.locked_until {
            if now < until {
                return Err(until.duration_since(now).as_secs().max(1));
            }
            self.locked_until = None;
        }
        if constant_time_eq(supplied.as_bytes(), expected.as_bytes()) {
            self.failures = 0;
            self.wrong_seen.clear();
            return Ok(());
        }
        if self.wrong_seen.len() < 64 && self.wrong_seen.insert(supplied.to_owned()) {
            self.failures += 1;
            if self.failures >= PIN_FREE_ATTEMPTS {
                let shift = (self.failures - PIN_FREE_ATTEMPTS).min(5);
                let dur = (PIN_BASE_LOCKOUT * (1u32 << shift)).min(PIN_MAX_LOCKOUT);
                self.locked_until = Some(now + dur);
                return Err(dur.as_secs());
            }
        }
        Err(0)
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    for target in ["192.0.2.1:80", "10.255.255.255:80", "8.8.8.8:80"] {
        if sock.connect(target).is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return Some(v4.to_string());
                    }
                }
            }
        }
    }
    None
}

fn generate_pin() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1337);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(nanos);
    h.write_u32(std::process::id());
    format!("{:06}", h.finish() % 1_000_000)
}

fn generate_session_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut out = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(nanos);
        h.write_u64(i);
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: TcpStream,
    pin: &str,
    session_token: &str,
    guard: &mut PinGuard,
    catalog_ref: &Arc<Mutex<Vec<CatalogApp>>>,
    installer: &InstallManager,
    dirty: &Arc<AtomicBool>,
    restart_requested: &Arc<AtomicBool>,
) {
    // Read HTTP headers up to \r\n\r\n
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 2048];
    let header_end = loop {
        if raw.len() > 16 * 1024 {
            send_text(&mut stream, "431 Request Header Fields Too Large", "Headers too large");
            return;
        }
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = find_crlf2(&raw) {
                    break pos;
                }
            }
            Err(_) => return,
        }
    };

    let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let initial_body = raw[header_end + 4..].to_vec();
    let mut lines = header_text.lines();
    let Some(req_line) = lines.next() else {
        return;
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let mut content_length = 0u64;
    let mut cookie_header = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "content-length" {
                content_length = val.parse::<u64>().unwrap_or(0);
            } else if kl == "cookie" {
                cookie_header = val.to_owned();
            }
        }
    }

    let authed_cookie = extract_cookie(&cookie_header, SESSION_COOKIE)
        .is_some_and(|c| constant_time_eq(c.as_bytes(), session_token.as_bytes()));

    // One-scan QR login: /?pin=XXXXXX -> set HttpOnly cookie & redirect to /
    if method == "GET" && path == "/" {
        if let Some(qpin) = query_param(query, "pin") {
            match guard.check(&qpin, pin) {
                Ok(()) => {
                    let resp = format!(
                        "HTTP/1.1 303 See Other\r\n\
                         Location: /\r\n\
                         Set-Cookie: {SESSION_COOKIE}={session_token}; HttpOnly; SameSite=Strict; Path=/\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    return;
                }
                Err(wait) => {
                    send_html(&mut stream, "403 Forbidden", &login_page_html(wait));
                    return;
                }
            }
        }
    }

    if method == "POST" && path == "/login" {
        let body = read_small_body(&mut stream, &initial_body, content_length);
        let body_str = String::from_utf8_lossy(&body);
        let supplied = query_param(&body_str, "pin").unwrap_or_default();
        match guard.check(&supplied, pin) {
            Ok(()) => {
                let resp = format!(
                    "HTTP/1.1 303 See Other\r\n\
                     Location: /\r\n\
                     Set-Cookie: {SESSION_COOKIE}={session_token}; HttpOnly; SameSite=Strict; Path=/\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
            Err(wait) => send_html(&mut stream, "403 Forbidden", &login_page_html(wait)),
        }
        return;
    }

    if !authed_cookie {
        if path.starts_with("/api/") {
            send_json(&mut stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
        } else {
            send_html(&mut stream, "200 OK", &login_page_html(0));
        }
        return;
    }

    match (method, path) {
        ("GET", "/") => send_html(&mut stream, "200 OK", DASHBOARD_HTML),
        ("GET", "/api/status") => {
            let paths = config::load_or_init_paths(&config::paths_file());
            let installed = library::scan_library(&paths);
            let cat_count = catalog_ref.lock().map(|c| c.len()).unwrap_or(0);
            let prog = installer.snapshot();
            let payload = serde_json::json!({
                "title_id": config::TITLE_ID,
                "version": config::APP_VERSION,
                "storage": config::storage_summary_line(),
                "uploads_dir": config::uploads_dir().to_string_lossy(),
                "catalog_count": cat_count,
                "paths": paths,
                "installed": installed.iter().map(|g| serde_json::json!({
                    "id": g.id,
                    "name": g.name,
                    "origin": g.origin,
                    "version": g.version,
                    "install_dir": g.install_dir,
                    "exe": g.executable_rel,
                    "arch": g.pe_info.arch_badge(),
                    "api": g.pe_info.api_badge(),
                    "needs_setup": g.needs_setup(),
                    "needs_prepare": g.needs_prepare(),
                    "needs_pc_build": g.needs_pc_build(),
                    "settings_count": g.game_settings_count(),
                    "inputs": g.setup_inputs().iter().map(|i| serde_json::json!({
                        "id": i.id,
                        "label": i.label,
                        "optional": i.optional,
                        "ready": matches!(g.input_status(i), library::InputState::Ready(_)),
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "install_job": {
                    "active": prog.active,
                    "finished": prog.finished,
                    "app_id": prog.app_id,
                    "app_name": prog.app_name,
                    "stage": prog.stage,
                    "done_bytes": prog.done_bytes,
                    "total_bytes": prog.total_bytes,
                    "speed_bps": prog.speed_bps,
                    "error": prog.error,
                }
            });
            send_json(&mut stream, "200 OK", &payload.to_string());
        }
        ("GET", "/api/catalog") => {
            let q = query_param(query, "q").unwrap_or_default().to_ascii_lowercase();
            let origin = query_param(query, "origin").unwrap_or_default();
            let limit = query_param(query, "limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(60)
                .clamp(1, 200);
            let apps = catalog_ref.lock().map(|c| c.clone()).unwrap_or_default();
            let filtered: Vec<_> = apps
                .iter()
                .filter(|a| {
                    let origin_ok = origin.is_empty()
                        || origin.eq_ignore_ascii_case("all")
                        || a.origin_bucket().eq_ignore_ascii_case(&origin);
                    let q_ok = q.is_empty()
                        || a.display_name().to_ascii_lowercase().contains(&q)
                        || a.origin.to_ascii_lowercase().contains(&q)
                        || a.blurb.to_ascii_lowercase().contains(&q)
                        || a.id.to_ascii_lowercase().contains(&q);
                    origin_ok && q_ok
                })
                .take(limit)
                .map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "name": a.display_name(),
                        "origin": a.origin,
                        "version": a.version,
                        "size": a.size,
                        "blurb": a.blurb,
                        "needs": a.needs,
                        "downloads": a.downloads,
                        "ps5_ready": a.ps5_compat().is_verified_ps5(),
                        "ps5_compat": match a.ps5_compat() {
                            crate::catalog::Ps5Compat::VerifiedPs5 => "verified",
                            crate::catalog::Ps5Compat::Unverified => "unverified",
                            crate::catalog::Ps5Compat::NeedsPcSetup => "pc_only",
                        },
                        "requires_copy": a.requires_original_copy(),
                    })
                })
                .collect();
            let out = serde_json::json!({ "items": filtered });
            send_json(&mut stream, "200 OK", &out.to_string());
        }
        ("POST", "/api/install") => {
            let app_id = query_param(query, "id").unwrap_or_default();
            let maybe_app = catalog_ref
                .lock()
                .ok()
                .and_then(|c| c.iter().find(|a| a.id.eq_ignore_ascii_case(&app_id)).cloned());
            let Some(app) = maybe_app else {
                send_json(&mut stream, "404 Not Found", r#"{"error":"App ID not found in catalog"}"#);
                return;
            };
            let ui = config::load_ui_settings(&config::ui_settings_file());
            match installer.start_install(app, PathBuf::from(&ui.install_root), ui.auto_backup_saves) {
                Ok(()) => {
                    dirty.store(true, Ordering::Release);
                    send_json(&mut stream, "202 Accepted", r#"{"ok":true}"#);
                }
                Err(e) => {
                    let msg = serde_json::json!({ "error": e }).to_string();
                    send_json(&mut stream, "409 Conflict", &msg);
                }
            }
        }
        ("POST", "/api/upload") => {
            handle_streaming_upload(&mut stream, query, &initial_body, content_length, dirty);
        }
        ("POST", "/api/paths") => {
            let body = read_small_body(&mut stream, &initial_body, content_length);
            let text = String::from_utf8_lossy(&body);
            let paths: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_owned)
                .collect();
            if paths.is_empty() {
                send_json(&mut stream, "400 Bad Request", r#"{"error":"Provide at least one folder"}"#);
                return;
            }
            match config::save_paths(&config::paths_file(), &paths) {
                Ok(()) => {
                    dirty.store(true, Ordering::Release);
                    send_json(&mut stream, "200 OK", r#"{"ok":true}"#);
                }
                Err(e) => {
                    send_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "error": e.to_string() }).to_string(),
                    );
                }
            }
        }
        ("POST", "/api/backup") => {
            let id = query_param(query, "id").unwrap_or_default();
            let paths = config::load_or_init_paths(&config::paths_file());
            let games = library::scan_library(&paths);
            let Some(game) = games.iter().find(|g| g.id.eq_ignore_ascii_case(&id)) else {
                send_json(&mut stream, "404 Not Found", r#"{"error":"Game not found"}"#);
                return;
            };
            match library::backup_game_saves(game) {
                Ok(Some(p)) => {
                    send_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "ok": true, "file": p.to_string_lossy() }).to_string(),
                    );
                }
                Ok(None) => send_json(&mut stream, "200 OK", r#"{"ok":true,"note":"No save files found yet"}"#),
                Err(e) => send_json(
                    &mut stream,
                    "500 Internal Server Error",
                    &serde_json::json!({ "error": e }).to_string(),
                ),
            }
        }
        ("GET", "/api/logs.zip") => match build_logs_zip() {
            Ok(bytes) => {
                let header = format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: application/zip\r\n\
                     Content-Disposition: attachment; filename=\"recomplauncher-ps5-logs.zip\"\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&bytes);
            }
            Err(e) => send_text(&mut stream, "500 Internal Server Error", &e),
        },
        ("POST", "/api/restart") => {
            let _ = config::request_app_restart();
            restart_requested.store(true, Ordering::Release);
            send_json(&mut stream, "200 OK", r#"{"ok":true}"#);
        }
        _ => send_text(&mut stream, "404 Not Found", "Not found"),
    }
}

fn handle_streaming_upload(
    stream: &mut TcpStream,
    query: &str,
    initial_body: &[u8],
    content_length: u64,
    dirty: &Arc<AtomicBool>,
) {
    if content_length == 0 || content_length > MAX_UPLOAD_BYTES {
        send_json(
            stream,
            "400 Bad Request",
            r#"{"error":"Empty or oversized upload (max 16 GiB)"}"#,
        );
        return;
    }
    let raw_name = query_param(query, "filename").unwrap_or_else(|| "upload.bin".into());
    let safe_name = sanitize_upload_filename(&raw_name);
    let dest_dir = config::uploads_dir();
    if fs::create_dir_all(&dest_dir).is_err() {
        send_json(
            stream,
            "500 Internal Server Error",
            r#"{"error":"Cannot create uploads folder"}"#,
        );
        return;
    }
    let out_path = dest_dir.join(&safe_name);
    let tmp_path = dest_dir.join(format!("{safe_name}.part"));
    let Ok(mut out) = File::create(&tmp_path) else {
        send_json(
            stream,
            "500 Internal Server Error",
            r#"{"error":"Cannot create destination file"}"#,
        );
        return;
    };

    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let mut written = 0u64;
    let init_take = (initial_body.len() as u64).min(content_length) as usize;
    if init_take > 0 {
        if out.write_all(&initial_body[..init_take]).is_err() {
            let _ = fs::remove_file(&tmp_path);
            send_json(stream, "500 Internal Server Error", r#"{"error":"Disk write error"}"#);
            return;
        }
        written += init_take as u64;
    }

    let mut chunk = vec![0u8; 64 * 1024];
    while written < content_length {
        let want = ((content_length - written) as usize).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => {
                if out.write_all(&chunk[..n]).is_err() {
                    let _ = fs::remove_file(&tmp_path);
                    send_json(stream, "500 Internal Server Error", r#"{"error":"Disk write error"}"#);
                    return;
                }
                written += n as u64;
            }
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
                send_json(stream, "408 Request Timeout", r#"{"error":"Upload interrupted"}"#);
                return;
            }
        }
    }
    let _ = out.flush();
    drop(out);
    if written < content_length {
        let _ = fs::remove_file(&tmp_path);
        send_json(stream, "400 Bad Request", r#"{"error":"Truncated upload"}"#);
        return;
    }
    let _ = fs::remove_file(&out_path);
    if fs::rename(&tmp_path, &out_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        send_json(stream, "500 Internal Server Error", r#"{"error":"Finalize failed"}"#);
        return;
    }

    // Optional automatic placement into a game's Easy Setup input slot!
    let mut placed_note = String::new();
    if let (Some(game_id), Some(input_id)) = (query_param(query, "game_id"), query_param(query, "input_id")) {
        if !game_id.is_empty() && !input_id.is_empty() {
            let paths = config::load_or_init_paths(&config::paths_file());
            let mut games = library::scan_library(&paths);
            if let Some(game) = games.iter_mut().find(|g| g.id.eq_ignore_ascii_case(&game_id)) {
                if let Some(inp) = game.setup_inputs().into_iter().find(|i| i.id == input_id) {
                    if let Ok(outcome) = library::place_setup_input(game, &inp, &out_path) {
                        let _ = library::upsert_installed_game(game.clone());
                        placed_note = format!("Placed at {}", outcome.destination.display());
                    }
                }
            }
        }
    }

    dirty.store(true, Ordering::Release);
    let resp = serde_json::json!({
        "ok": true,
        "path": out_path.to_string_lossy(),
        "bytes": written,
        "note": placed_note,
    });
    send_json(stream, "200 OK", &resp.to_string());
}

fn sanitize_upload_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("upload.bin");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .take(120)
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        "upload.bin".into()
    } else {
        trimmed.to_owned()
    }
}

fn build_logs_zip() -> Result<Vec<u8>, String> {
    let cursor = io::Cursor::new(Vec::<u8>::new());
    let mut zip = ZipWriter::new(cursor);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let root = config::storage_root_dir();
    let app = config::app_dir();

    let single_files = [
        (root.join("startup.log"), "startup.log"),
        (root.join(config::STARTUP_PROBLEM_FILE), config::STARTUP_PROBLEM_FILE),
        (root.join("last_exit.txt"), "last_exit.txt"),
        (app.join("installed.json"), "installed.json"),
        (app.join("ui_settings.toml"), "ui_settings.toml"),
        (app.join("game_paths.txt"), "game_paths.txt"),
        (app.join("vkd3d-library.log"), "vkd3d-library.log"),
    ];
    for (src, name) in single_files {
        append_capped(&mut zip, &src, name, opts, 4 * 1024 * 1024);
    }
    for (dir, prefix) in [(root.join("logs"), "logs"), (root.join("profiles"), "profiles")] {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten().take(32) {
                let p = entry.path();
                if p.is_file() {
                    let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
                    append_capped(&mut zip, &p, &name, opts, 2 * 1024 * 1024);
                }
            }
        }
    }
    let finished = zip.finish().map_err(|e| format!("ZIP error: {e}"))?;
    Ok(finished.into_inner())
}

fn append_capped(
    zip: &mut ZipWriter<io::Cursor<Vec<u8>>>,
    path: &Path,
    name: &str,
    opts: SimpleFileOptions,
    max_bytes: usize,
) {
    let Ok(mut f) = File::open(path) else {
        return;
    };
    let mut data = Vec::new();
    if std::io::Read::by_ref(&mut f).take(max_bytes as u64).read_to_end(&mut data).is_err() {
        return;
    }
    if zip.start_file(name, opts).is_ok() {
        let _ = zip.write_all(&data);
    }
}

fn find_crlf2(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn read_small_body(stream: &mut TcpStream, initial: &[u8], content_length: u64) -> Vec<u8> {
    let want = (content_length as usize).min(MAX_SMALL_BODY);
    let mut out = initial[..initial.len().min(want)].to_vec();
    let mut buf = [0u8; 2048];
    while out.len() < want {
        let rem = (want - out.len()).min(buf.len());
        match stream.read(&mut buf[..rem]) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    out
}

fn extract_cookie(header: &str, name: &str) -> Option<String> {
    for part in header.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_owned());
            }
        }
    }
    None
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(percent_decode(v));
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn send_html(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn send_json(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\n\
         Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn send_text(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn login_page_html(wait_secs: u64) -> String {
    let err = if wait_secs > 0 {
        format!("<p style='color:#ff8080'>Too many attempts. Wait {wait_secs}s.</p>")
    } else {
        String::new()
    };
    format!(
        "<!doctype html><html><head><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'>\
        <title>RecompLauncher PS5</title>\
        <style>body{{background:#0e171d;color:#eef7f8;font-family:system-ui,sans-serif;display:flex;justify-content:center;padding:48px 16px}}\
        .card{{background:#18252c;border:1px solid #263b46;border-radius:14px;padding:28px;max-width:380px;width:100%}}\
        input,button{{width:100%;padding:12px;border-radius:8px;font-size:16px;box-sizing:border-box;margin-top:10px}}\
        input{{background:#0e171d;border:1px solid #355261;color:#eef7f8;text-align:center;letter-spacing:4px}}\
        button{{background:#85e6bd;color:#0e171d;font-weight:700;border:none;cursor:pointer}}</style></head>\
        <body><div class='card'><h2>RecompLauncher PS5</h2>\
        <p style='color:#9cb7c1'>Enter the 6-digit PIN shown in the Web Companion tab on your PS5.</p>{err}\
        <form method='POST' action='/login'><input name='pin' inputmode='numeric' maxlength='6' placeholder='000000' autofocus>\
        <button type='submit'>Connect</button></form></div></body></html>"
    )
}

const DASHBOARD_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>RecompLauncher PS5 · Web Companion</title>
<style>
:root{--bg:#0e171d;--card:#18252c;--line:#263b46;--mint:#85e6bd;--text:#eef7f8;--muted:#9cb7c1;--warn:#f6c177}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font-family:system-ui,-apple-system,sans-serif;padding:20px}
.wrap{max-width:980px;margin:0 auto}
header{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:12px;margin-bottom:20px}
h1{margin:0;font-size:24px;color:var(--mint)}
.pill{background:var(--card);border:1px solid var(--line);border-radius:999px;padding:6px 14px;font-size:13px;color:var(--muted)}
.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:18px;margin-bottom:16px}
h2{margin:0 0 12px;font-size:17px}
input,select,textarea{background:var(--bg);color:var(--text);border:1px solid var(--line);border-radius:8px;padding:10px;font-size:14px}
button,.btn{background:var(--mint);color:#0e171d;border:none;border-radius:8px;padding:9px 14px;font-weight:700;cursor:pointer;text-decoration:none;display:inline-block;font-size:13px}
.btn2{background:#233742;color:var(--text)}
.row{display:flex;flex-wrap:wrap;gap:10px;align-items:center}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(260px,1fr));gap:12px;margin-top:12px}
.item{background:#121e25;border:1px solid var(--line);border-radius:10px;padding:12px}
.muted{color:var(--muted);font-size:12px}
.badge{display:inline-block;padding:2px 7px;border-radius:5px;font-size:11px;font-weight:700;background:#233742;color:var(--mint);margin-right:5px}
.warn{color:var(--warn)}
progress{width:100%;height:14px;margin-top:8px}
</style></head>
<body><div class="wrap">
<header>
  <div><h1>RecompLauncher PS5</h1><div class="muted" id="storage">Loading...</div></div>
  <div class="row">
    <a class="btn btn2" href="/api/logs.zip">Download Logs ZIP</a>
    <button class="btn2" onclick="restartApp()">Restart PS5 App</button>
  </div>
</header>

<div class="card" id="jobCard" style="display:none">
  <h2 id="jobTitle">Installing...</h2>
  <div id="jobStage" class="muted"></div>
  <progress id="jobBar" value="0" max="100"></progress>
</div>

<div class="card">
  <h2>Installed Library (<span id="libCount">0</span>)</h2>
  <div class="grid" id="libGrid"></div>
</div>

<div class="card">
  <h2>Discover &amp; Install Catalog (<span id="catCount">0</span> Windows titles)</h2>
  <div class="row">
    <input id="q" placeholder="Search Zelda, Mario, Sonic, Banjo..." style="flex:1;min-width:200px" oninput="searchCatalog()">
    <select id="origin" onchange="searchCatalog()">
      <option value="all">All Origins</option><option>N64</option><option>GC / Wii</option>
      <option>Xbox</option><option>PS2</option><option>PS1 / PSP</option><option>Nintendo</option><option>PC</option><option>Other</option>
    </select>
    <button onclick="searchCatalog()">Search</button>
  </div>
  <div class="grid" id="catGrid"></div>
</div>

<div class="card">
  <h2>Upload ROM / ISO / Game File to PS5</h2>
  <div class="muted" style="margin-bottom:10px">Streams directly to PS5 storage (supports multi-GB files). Optionally assign directly to an installed game's Easy Setup slot:</div>
  <div class="row">
    <input type="file" id="upFile">
    <select id="upGame"><option value="">Save to uploads folder only</option></select>
    <button onclick="uploadFile()">Upload to PS5</button>
  </div>
  <progress id="upBar" value="0" max="100" style="display:none"></progress>
  <div id="upMsg" class="muted" style="margin-top:8px"></div>
</div>

<div class="card">
  <h2>Scan Folders (game_paths.txt)</h2>
  <textarea id="paths" rows="4" style="width:100%"></textarea>
  <div class="row" style="margin-top:10px">
    <button onclick="savePaths()">Save Folders</button>
    <span id="pathsMsg" class="muted"></span>
  </div>
</div>
</div>
<script>
let statusData = null;
async function loadStatus(){
  const r = await fetch('/api/status');
  if(!r.ok) return;
  statusData = await r.json();
  document.getElementById('storage').textContent = statusData.title_id + ' v' + statusData.version + ' · ' + statusData.storage;
  document.getElementById('catCount').textContent = statusData.catalog_count;
  document.getElementById('libCount').textContent = statusData.installed.length;
  if(document.activeElement !== document.getElementById('paths')){
    document.getElementById('paths').value = (statusData.paths||[]).join('\n');
  }
  const job = statusData.install_job;
  const jc = document.getElementById('jobCard');
  if(job && (job.active || job.error)){
    jc.style.display = 'block';
    document.getElementById('jobTitle').textContent = (job.active ? 'Installing ' : 'Last Install: ') + job.app_name;
    const pct = job.total_bytes > 0 ? Math.round(job.done_bytes * 100 / job.total_bytes) : 0;
    document.getElementById('jobBar').value = pct;
    const spd = job.speed_bps > 0 ? ' · ' + (job.speed_bps/1048576).toFixed(1) + ' MiB/s' : '';
    document.getElementById('jobStage').textContent = job.error ? ('Error: ' + job.error) : (job.stage + ' (' + pct + '%' + spd + ')');
  } else { jc.style.display = 'none'; }

  const lg = document.getElementById('libGrid');
  lg.innerHTML = '';
  const upSel = document.getElementById('upGame');
  const prevUp = upSel.value;
  upSel.innerHTML = '<option value="">Save to uploads folder (' + statusData.uploads_dir + ')</option>';
  for(const g of statusData.installed){
    const d = document.createElement('div'); d.className='item';
    d.innerHTML = `<div><strong>${esc(g.name)}</strong></div>
      <div style="margin:6px 0"><span class="badge">${esc(g.arch)}</span><span class="badge">${esc(g.api)}</span>
      <span class="badge">${esc(g.version)}</span>${g.needs_setup?'<span class="badge warn">NEEDS FILES</span>':''}</div>
      <div class="muted">${esc(g.install_dir)}</div>
      <div style="margin-top:8px"><button class="btn2" onclick="backupGame('${esc(g.id)}')">Backup Saves</button></div>`;
    lg.appendChild(d);
    for(const inp of (g.inputs||[])){
      const o = document.createElement('option');
      o.value = g.id + '|' + inp.id;
      o.textContent = g.name + ' → ' + inp.label + (inp.ready ? ' (ready)' : ' (needed)');
      upSel.appendChild(o);
    }
  }
  upSel.value = prevUp;
}
async function searchCatalog(){
  const q = encodeURIComponent(document.getElementById('q').value);
  const o = encodeURIComponent(document.getElementById('origin').value);
  const r = await fetch(`/api/catalog?q=${q}&origin=${o}&limit=48`);
  if(!r.ok) return;
  const data = await r.json();
  const cg = document.getElementById('catGrid'); cg.innerHTML = '';
  for(const a of data.items){
    const d = document.createElement('div'); d.className='item';
    d.innerHTML = `<div><strong>${esc(a.name)}</strong></div>
      <div style="margin:5px 0"><span class="badge">${esc(a.origin||'PC')}</span><span class="badge">${esc(a.version||'')}</span></div>
      <div class="muted" style="min-height:32px">${esc((a.blurb||'').slice(0,110))}</div>
      <div style="margin-top:8px"><button onclick="installApp('${esc(a.id)}')">Install on PS5</button></div>`;
    cg.appendChild(d);
  }
}
async function installApp(id){
  const r = await fetch('/api/install?id=' + encodeURIComponent(id), {method:'POST'});
  const j = await r.json();
  if(!r.ok) alert(j.error || 'Install failed');
  loadStatus();
}
async function backupGame(id){
  const r = await fetch('/api/backup?id=' + encodeURIComponent(id), {method:'POST'});
  const j = await r.json();
  alert(j.error || j.note || ('Backed up to ' + j.file));
}
function uploadFile(){
  const f = document.getElementById('upFile').files[0];
  if(!f) return alert('Pick a file first');
  const sel = document.getElementById('upGame').value;
  let qs = 'filename=' + encodeURIComponent(f.name);
  if(sel.includes('|')){
    const [gid, iid] = sel.split('|');
    qs += '&game_id=' + encodeURIComponent(gid) + '&input_id=' + encodeURIComponent(iid);
  }
  const xhr = new XMLHttpRequest();
  const bar = document.getElementById('upBar');
  const msg = document.getElementById('upMsg');
  bar.style.display='block'; bar.value=0; msg.textContent='Uploading...';
  xhr.upload.onprogress = e => { if(e.lengthComputable) bar.value = Math.round(e.loaded*100/e.total); };
  xhr.onload = () => {
    try{
      const j = JSON.parse(xhr.responseText);
      msg.textContent = j.ok ? ('Uploaded: ' + j.path + (j.note ? ' · ' + j.note : '')) : ('Error: ' + j.error);
    }catch(_){ msg.textContent = 'HTTP ' + xhr.status; }
    loadStatus();
  };
  xhr.onerror = () => { msg.textContent = 'Upload connection error'; };
  xhr.open('POST', '/api/upload?' + qs);
  xhr.send(f);
}
async function savePaths(){
  const r = await fetch('/api/paths', {method:'POST', body: document.getElementById('paths').value});
  document.getElementById('pathsMsg').textContent = r.ok ? 'Saved!' : 'Save failed';
  loadStatus();
}
async function restartApp(){
  if(!confirm('Restart RecompLauncher on PS5?')) return;
  await fetch('/api/restart', {method:'POST'});
  alert('Restart requested.');
}
function esc(s){ return String(s||'').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])); }
loadStatus(); searchCatalog(); setInterval(loadStatus, 2500);
</script></body></html>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_filename_is_sanitized() {
        assert_eq!(sanitize_upload_filename("../../evil/rom.z64"), "rom.z64");
        assert_eq!(sanitize_upload_filename("C:\\Users\\a\\game:1.iso"), "game1.iso");
        assert_eq!(sanitize_upload_filename("..."), "upload.bin");
    }

    #[test]
    fn pin_guard_locks_after_repeated_wrong_attempts() {
        let mut guard = PinGuard::default();
        assert!(guard.check("123456", "123456").is_ok());
        for i in 0..PIN_FREE_ATTEMPTS - 1 {
            assert_eq!(guard.check(&format!("00000{i}"), "123456"), Err(0));
        }
        let locked = guard.check("999999", "123456").unwrap_err();
        assert!(locked >= 30);
    }
}

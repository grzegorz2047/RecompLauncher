//! Cover art downloader, disk cache, PNG/JPEG/ICO/WebP -> Win32 bottom-up BGRA DIB decoder,
//! and pure-Rust QR code matrix encoder.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use qrcode::{Color, QrCode};
use sha2::{Digest, Sha256};

use crate::config;

/// Bottom-up 32-bit BGRA bitmap ready for Win32 `StretchDIBits`.
#[derive(Debug, Clone)]
pub struct DibImage {
    pub width: u32,
    pub height: u32,
    pub bgra_bottom_up: Vec<u8>,
}

/// Pure boolean QR matrix (true = dark module).
#[derive(Debug, Clone)]
pub struct QrMatrix {
    pub size: usize,
    pub dark: Vec<bool>,
}

impl QrMatrix {
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.dark.get(y * self.size + x).copied().unwrap_or(false)
    }
}

pub fn encode_qr(data: &str) -> Option<QrMatrix> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let size = code.width();
    let colors = code.to_colors();
    let dark = colors.into_iter().map(|c| c == Color::Dark).collect();
    Some(QrMatrix { size, dark })
}

/// Decode PNG / JPEG / ICO / WebP bytes into a bottom-up BGRA DIB pre-blended onto `bg_rgb`.
/// Downscales oversized images cleanly to <= 512px to keep PS5 GDI memory tight and crisp.
pub fn decode_image_to_dib(bytes: &[u8], bg_rgb: (u8, u8, u8)) -> Result<DibImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("decode error: {e}"))?;
    let resized = if img.width() > 512 || img.height() > 512 {
        img.thumbnail(512, 512)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return Err("empty image".into());
    }
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    let (bg_r, bg_g, bg_b) = bg_rgb;

    for y in 0..h as usize {
        let dst_y = (h as usize - 1) - y;
        let row_off = dst_y * (w as usize) * 4;
        for x in 0..w as usize {
            let px = rgba.get_pixel(x as u32, y as u32).0;
            let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
            let (or, og, ob) = if a == 255 {
                (r, g, b)
            } else if a == 0 {
                (bg_r, bg_g, bg_b)
            } else {
                let alpha = a as u32;
                let inv = 255 - alpha;
                (
                    ((r as u32 * alpha + bg_r as u32 * inv) / 255) as u8,
                    ((g as u32 * alpha + bg_g as u32 * inv) / 255) as u8,
                    ((b as u32 * alpha + bg_b as u32 * inv) / 255) as u8,
                )
            };
            let idx = row_off + x * 4;
            bgra[idx] = ob;
            bgra[idx + 1] = og;
            bgra[idx + 2] = or;
            bgra[idx + 3] = 255;
        }
    }
    Ok(DibImage {
        width: w,
        height: h,
        bgra_bottom_up: bgra,
    })
}

pub fn decode_file_to_dib(path: &Path, bg_rgb: (u8, u8, u8)) -> Option<DibImage> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    decode_image_to_dib(&bytes, bg_rgb).ok()
}

/// Non-blocking in-memory + disk cover art cache so scrolling through 2,000+ catalog titles stays 40 FPS.
pub struct ArtCache {
    bg_rgb: (u8, u8, u8),
    loaded: Arc<Mutex<HashMap<String, Option<Arc<DibImage>>>>>,
    inflight: Arc<Mutex<HashSet<String>>>,
    pub dirty: Arc<std::sync::atomic::AtomicBool>,
}

impl ArtCache {
    pub fn new(bg_rgb: (u8, u8, u8)) -> Self {
        Self {
            bg_rgb,
            loaded: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            dirty: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// Return cached DIB if already decoded, or trigger a background disk/HTTPS load.
    pub fn get_or_fetch(&self, key: &str) -> Option<Arc<DibImage>> {
        if key.is_empty() {
            return None;
        }
        {
            let map = self.loaded.lock().ok()?;
            if let Some(entry) = map.get(key) {
                return entry.clone();
            }
        }
        {
            let mut set = self.inflight.lock().ok()?;
            if set.contains(key) || set.len() >= 6 {
                return None;
            }
            set.insert(key.to_owned());
        }

        let key_owned = key.to_owned();
        let bg = self.bg_rgb;
        let loaded = Arc::clone(&self.loaded);
        let inflight = Arc::clone(&self.inflight);
        let dirty = Arc::clone(&self.dirty);

        thread::spawn(move || {
            let result = load_or_download_art(&key_owned, bg).map(Arc::new);
            if let Ok(mut map) = loaded.lock() {
                // Keep memory bounded on PS5 (~64 decoded covers max).
                if map.len() > 64 {
                    map.clear();
                }
                map.insert(key_owned.clone(), result);
            }
            if let Ok(mut set) = inflight.lock() {
                set.remove(&key_owned);
            }
            dirty.store(true, std::sync::atomic::Ordering::Release);
        });
        None
    }
}

fn cache_path_for_url(url: &str) -> PathBuf {
    let hash = hex::encode(Sha256::digest(url.as_bytes()));
    config::art_cache_dir().join(format!("{}.img", &hash[..24]))
}

fn load_or_download_art(key: &str, bg_rgb: (u8, u8, u8)) -> Option<DibImage> {
    // Local file path?
    if !key.starts_with("http://") && !key.starts_with("https://") {
        return decode_file_to_dib(Path::new(key), bg_rgb);
    }

    let cached = cache_path_for_url(key);
    if cached.is_file() {
        if let Some(dib) = decode_file_to_dib(&cached, bg_rgb) {
            return Some(dib);
        }
    }

    let client = reqwest::blocking::Client::builder()
        .user_agent(format!("RecompLauncher-PS5/{}", config::APP_VERSION))
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let resp = client.get(key).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    let dib = decode_image_to_dib(&bytes, bg_rgb).ok()?;
    let _ = fs::create_dir_all(config::art_cache_dir());
    let _ = fs::write(&cached, &bytes);
    Some(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_encoder_builds_valid_matrix() {
        let qr = encode_qr("http://192.168.1.170:8362/?pin=123456").unwrap();
        assert!(qr.size >= 21);
        assert_eq!(qr.dark.len(), qr.size * qr.size);
        // Top-left finder corner is always dark.
        assert!(qr.is_dark(0, 0));
    }
}

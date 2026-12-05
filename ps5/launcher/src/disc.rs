//! Pure-Rust Xbox/Xbox 360 (XDVDFS) and PS2/PSP/PC (ISO 9660) disc image reader & unpacker,
//! Switch/Switch 2 `.nup` build ID reader, ROM/disc header ID detector (N64, GC/Wii, GBA, PS1/PS2/PSP),
//! PS5 storage scanner (`E:\` USB, `D:\` external, `F:\` internal), and reverse catalog matcher
//! ("From My Files" — automatically detects which catalog recomps match the player's local copies).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::catalog::{CatalogApp, Ps5Compat};

const SECTOR: u64 = 2048;
const NSO_HEAD: usize = 0x60;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

struct DiscEntry {
    path: PathBuf,
    offset: u64,
    size: u64,
}

fn read_at(f: &mut File, at: u64, len: usize) -> io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut b = vec![0u8; len];
    f.read_exact(&mut b)?;
    Ok(b)
}

fn safe_name(name: &str) -> Option<String> {
    let n = name.trim_end_matches(['.', ' ']);
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.contains(['/', '\\', ':', '\0'])
        || n.chars().any(|c| (c as u32) < 32)
    {
        return None;
    }
    Some(n.to_owned())
}

fn u32le(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64
}

fn u64le(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes([
        b[i],
        b[i + 1],
        b[i + 2],
        b[i + 3],
        b[i + 4],
        b[i + 5],
        b[i + 6],
        b[i + 7],
    ])
}

fn xdvdfs_base(f: &mut File) -> Option<(u64, u64, u64)> {
    for part in [0u64, 0x2080000, 0xFD90000, 0x18300000] {
        let Ok(d) = read_at(f, part + 32 * SECTOR, 28) else {
            continue;
        };
        if &d[..20] == b"MICROSOFT*XBOX*MEDIA" {
            return Some((part, u32le(&d, 20), u32le(&d, 24)));
        }
    }
    None
}

fn xdvdfs_list(
    f: &mut File,
    base: u64,
    sector: u64,
    size: u64,
    dir: &Path,
    depth: u32,
    out: &mut Vec<DiscEntry>,
) -> io::Result<()> {
    if depth > 32 || size == 0 || size > 64 << 20 {
        return Ok(());
    }
    let t = read_at(f, base + sector * SECTOR, size as usize)?;
    let mut pos = 0usize;
    while pos + 14 <= t.len() {
        if t[pos] == 0xFF && t[pos + 1] == 0xFF {
            pos = (pos / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        let nl = t[pos + 13] as usize;
        if nl == 0 || pos + 14 + nl > t.len() {
            break;
        }
        let (start, len, attr) = (u32le(&t, pos + 4), u32le(&t, pos + 8), t[pos + 12]);
        let name = String::from_utf8_lossy(&t[pos + 14..pos + 14 + nl]).into_owned();
        if let Some(n) = safe_name(&name) {
            let p = dir.join(&n);
            if attr & 0x10 != 0 {
                xdvdfs_list(f, base, start, len, &p, depth + 1, out)?;
                out.push(DiscEntry {
                    path: p,
                    offset: u64::MAX,
                    size: 0,
                });
            } else {
                out.push(DiscEntry {
                    path: p,
                    offset: base + start * SECTOR,
                    size: len,
                });
            }
        }
        pos = (pos + 14 + nl + 3) & !3;
    }
    Ok(())
}

fn iso_list(
    f: &mut File,
    lba: u64,
    size: u64,
    dir: &Path,
    depth: u32,
    out: &mut Vec<DiscEntry>,
) -> io::Result<()> {
    if depth > 32 || size == 0 || size > 64 << 20 {
        return Ok(());
    }
    let d = read_at(f, lba * SECTOR, size as usize)?;
    let mut i = 0usize;
    while i < d.len() {
        let len = d[i] as usize;
        if len == 0 {
            i = (i / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        if i + 33 > d.len() || i + len > d.len() {
            break;
        }
        let nl = d[i + 32] as usize;
        let raw = &d[i + 33..(i + 33 + nl).min(d.len())];
        let (start, sz, flags) = (u32le(&d, i + 2), u32le(&d, i + 10), d[i + 25]);
        if !(nl == 1 && (raw[0] == 0 || raw[0] == 1)) {
            let name = String::from_utf8_lossy(raw)
                .split(';')
                .next()
                .unwrap_or("")
                .to_owned();
            if let Some(n) = safe_name(&name) {
                let p = dir.join(&n);
                if flags & 0x02 != 0 {
                    iso_list(f, start, sz, &p, depth + 1, out)?;
                    out.push(DiscEntry {
                        path: p,
                        offset: u64::MAX,
                        size: 0,
                    });
                } else {
                    out.push(DiscEntry {
                        path: p,
                        offset: start * SECTOR,
                        size: sz,
                    });
                }
            }
        }
        i += len;
    }
    Ok(())
}

fn list_disc(image: &Path, kind: &str) -> io::Result<Vec<DiscEntry>> {
    let mut f = File::open(image)?;
    let mut out = Vec::new();
    match kind {
        "xdvdfs" => {
            let (base, sector, size) =
                xdvdfs_base(&mut f).ok_or_else(|| io::Error::other("Not a valid Xbox / XDVDFS disc image"))?;
            xdvdfs_list(&mut f, base, sector, size, Path::new(""), 0, &mut out)?;
        }
        "iso9660" => {
            let pvd = read_at(&mut f, 16 * SECTOR, 2048)?;
            if &pvd[1..6] != b"CD001" {
                return Err(io::Error::other("Not a valid ISO 9660 disc image"));
            }
            let root = &pvd[156..190];
            iso_list(&mut f, u32le(root, 2), u32le(root, 10), Path::new(""), 0, &mut out)?;
        }
        _ => return Err(io::Error::other(format!("Unsupported disc format: {kind}"))),
    }
    Ok(out)
}

/// Detect whether `image` is an Xbox/Xbox 360 (`"xdvdfs"`) or PS2/PSP/PC (`"iso9660"`) disc image.
pub fn detect_disc_image_kind(image: &Path) -> Option<&'static str> {
    let mut f = File::open(image).ok()?;
    if xdvdfs_base(&mut f).is_some() {
        return Some("xdvdfs");
    }
    if let Ok(pvd) = read_at(&mut f, 16 * SECTOR, 2048) {
        if pvd.len() >= 6 && &pvd[1..6] == b"CD001" {
            return Some("iso9660");
        }
    }
    None
}

/// Pure-Rust in-process extraction of Xbox (`xdvdfs`) or PS2/PSP/PC (`iso9660`) disc images.
pub fn unpack_disc_image(image: &Path, kind: &str, dest: &Path) -> Result<u64, String> {
    unpack_disc_image_with_progress(image, kind, dest, |_, _| true)
}

/// Pure-Rust disc image extraction with live byte progress callback (`on_progress(done, total) -> keep_going`).
pub fn unpack_disc_image_with_progress<F>(
    image: &Path,
    kind: &str,
    dest: &Path,
    mut on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u64, u64) -> bool,
{
    let entries = list_disc(image, kind).map_err(|e| format!("Disc read error: {e}"))?;
    let total_size: u64 = entries
        .iter()
        .filter(|e| e.offset != u64::MAX)
        .map(|e| e.size)
        .sum();
    let mut f = File::open(image).map_err(|e| format!("Cannot open disc image: {e}"))?;
    fs::create_dir_all(dest).map_err(|e| format!("Cannot create extract dir: {e}"))?;
    let mut buf = vec![0u8; 512 * 1024];
    let mut total = 0u64;

    for e in entries.iter().filter(|e| e.offset == u64::MAX) {
        let _ = fs::create_dir_all(dest.join(&e.path));
    }
    for e in entries.iter().filter(|e| e.offset != u64::MAX) {
        if !on_progress(total, total_size) {
            return Err("Cancelled by user".into());
        }
        let to = dest.join(&e.path);
        if let Some(p) = to.parent() {
            fs::create_dir_all(p).map_err(|err| format!("Mkdir failed: {err}"))?;
        }
        if fs::metadata(&to).map(|m| m.len() == e.size).unwrap_or(false) {
            total += e.size;
            continue;
        }
        let mut out = io::BufWriter::with_capacity(512 * 1024, File::create(&to).map_err(|err| format!("Create failed: {err}"))?);
        f.seek(SeekFrom::Start(e.offset))
            .map_err(|err| format!("Seek failed: {err}"))?;
        let mut left = e.size;
        while left > 0 {
            if !on_progress(total, total_size) {
                return Err("Cancelled by user".into());
            }
            let n = (left as usize).min(buf.len());
            f.read_exact(&mut buf[..n])
                .map_err(|err| format!("Disc read error: {err}"))?;
            out.write_all(&buf[..n])
                .map_err(|err| format!("Disk write error: {err}"))?;
            left -= n as u64;
            total += n as u64;
        }
        out.flush().map_err(|err| format!("Flush error: {err}"))?;
    }
    let _ = on_progress(total, total_size.max(total));
    Ok(total)
}

/// Read lowercase top-level entry names from an ISO 9660 disc image (fast single-sector read).
pub fn iso9660_root_names(image: &Path) -> Option<Vec<String>> {
    let mut f = File::open(image).ok()?;
    let pvd = read_at(&mut f, 16 * SECTOR, 2048).ok()?;
    if &pvd[1..6] != b"CD001" {
        return None;
    }
    let root = &pvd[156..190];
    let lba = u32le(root, 2);
    let size = u32le(root, 10).min(128 * 1024);
    let d = read_at(&mut f, lba * SECTOR, size as usize).ok()?;
    let mut names = Vec::new();
    let mut i = 0usize;
    while i + 33 <= d.len() && names.len() < 128 {
        let len = d[i] as usize;
        if len == 0 {
            i = (i / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        if i + len > d.len() {
            break;
        }
        let nl = d[i + 32] as usize;
        let raw = &d[i + 33..(i + 33 + nl).min(d.len())];
        if !(nl == 1 && (raw[0] == 0 || raw[0] == 1)) {
            let name = String::from_utf8_lossy(raw)
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !name.is_empty() {
                names.push(name);
            }
        }
        i += len;
    }
    Some(names)
}

/// Fast root-only check: does this ISO9660 image contain a file matching `needle` (case-insensitive)?
pub fn iso9660_has_root_entry(image: &Path, needle: &str) -> bool {
    let want = needle.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
    if want.is_empty() {
        return iso9660_root_names(image).is_some();
    }
    iso9660_root_names(image).is_some_and(|list| list.iter().any(|n| n == &want))
}

/// Read lowercase top-level entry names from an Xbox / Xbox 360 XDVDFS disc image.
pub fn xdvdfs_root_names(image: &Path) -> Option<Vec<String>> {
    let mut f = File::open(image).ok()?;
    let (base, sector, size) = xdvdfs_base(&mut f)?;
    let t = read_at(&mut f, base + sector * SECTOR, size.min(256 * 1024) as usize).ok()?;
    let mut names = Vec::new();
    let mut pos = 0usize;
    while pos + 14 <= t.len() && names.len() < 128 {
        if t[pos] == 0xFF && t[pos + 1] == 0xFF {
            pos = (pos / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        let nl = t[pos + 13] as usize;
        if nl == 0 || pos + 14 + nl > t.len() {
            break;
        }
        let name = String::from_utf8_lossy(&t[pos + 14..pos + 14 + nl])
            .trim()
            .to_ascii_lowercase();
        if !name.is_empty() {
            names.push(name);
        }
        pos = (pos + 14 + nl + 3) & !3;
    }
    Some(names)
}

/// Fast root-only check: is this an Xbox/X360 XDVDFS image (and optionally contains `needle`)?
pub fn xdvdfs_has_root_entry(image: &Path, needle: &str) -> bool {
    let want = needle.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
    if want.is_empty() {
        return xdvdfs_root_names(image).is_some();
    }
    xdvdfs_root_names(image).is_some_and(|list| list.iter().any(|n| n == &want))
}

/// Pure-Rust Nintendo Switch / Switch 2 `.nup` package build ID reader (reads only TOC + first 0x60 bytes of `exefs/main`).
pub fn probe_nup_build_id(path: &Path) -> Option<String> {
    if path.is_dir() {
        let main = path.join("exefs").join("main");
        let mut f = File::open(&main).ok()?;
        let h = read_at(&mut f, 0, NSO_HEAD).ok()?;
        if &h[..4] == b"NSO0" {
            return Some(hex::encode(&h[0x40..0x60]));
        }
        return None;
    }
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let head = read_at(&mut f, 0, 0x80).ok()?;
    if &head[..4] != b"NUP\x01" {
        return None;
    }
    let toc = read_at(&mut f, 0x80, 0x30).ok()?;
    if &toc[..4] != b"TOC\x01" {
        return None;
    }
    let nt = u32le(&toc, 4);
    let (nd, nf, soff, ssz) = (u64le(&toc, 8), u64le(&toc, 16), u64le(&toc, 24), u64le(&toc, 32));
    if nt == 0 || nt > 64 || nd == 0 || nd > (1 << 24) || nf > (1 << 24) || soff > len || ssz > len {
        return None;
    }
    let titles = read_at(&mut f, 0xb0, (nt * 0x40) as usize).ok()?;
    let mut newest: Option<(u32, u32)> = None;
    for i in 0..nt as usize {
        let exefs = u32le(&titles, i * 0x40 + 12) as u32;
        let version = u32le(&titles, i * 0x40 + 20) as u32;
        if newest.is_none_or(|(_, v)| version > v) {
            newest = Some((exefs, version));
        }
    }
    let exefs = newest?.0;
    if exefs == u32::MAX || exefs as u64 >= nd {
        return None;
    }
    let dirs_at = 0xb0 + 0x40 * nt;
    let files_at = dirs_at + 24 * nd;
    let kids_at = files_at + 80 * nf;
    let strings_at = 0x80 + soff;
    let dir = read_at(&mut f, dirs_at + 24 * exefs as u64, 24).ok()?;
    let (first, count) = (u32le(&dir, 8), u32le(&dir, 12));
    if count > 4096 || kids_at > strings_at || first + count > (strings_at - kids_at) / 4 {
        return None;
    }
    let kids = read_at(&mut f, kids_at + 4 * first, (count * 4) as usize).ok()?;
    for k in 0..count as usize {
        let node = u32le(&kids, k * 4);
        if node < nd || node >= nd + nf {
            continue;
        }
        let rec = read_at(&mut f, files_at + 80 * (node - nd), 80).ok()?;
        let (name_off, name_len) = (u32le(&rec, 0), u32le(&rec, 4));
        if name_len != 4 || name_off + name_len > ssz {
            continue;
        }
        if read_at(&mut f, strings_at + name_off, 4).ok().as_deref() != Some(b"main") {
            continue;
        }
        let (size, off, stored, codec) = (u64le(&rec, 8), u64le(&rec, 16), u64le(&rec, 24), rec[64]);
        if off >= len {
            return None;
        }
        let first4 = read_at(&mut f, off, 4).ok()?;
        if codec == 0 && &first4[..4] == b"NSO0" {
            let h = read_at(&mut f, off, NSO_HEAD).ok()?;
            return Some(hex::encode(&h[0x40..0x60]));
        }
        if codec == 1 || first4[..4] == ZSTD_MAGIC {
            let limit = if codec == 1 { stored } else { size.saturating_add(1 << 16) }.min(len - off);
            f.seek(SeekFrom::Start(off)).ok()?;
            let mut dec = zstd::stream::read::Decoder::new(std::io::Read::by_ref(&mut f).take(limit)).ok()?;
            let mut h = [0u8; NSO_HEAD];
            dec.read_exact(&mut h).ok()?;
            if &h[..4] == b"NSO0" {
                return Some(hex::encode(&h[0x40..0x60]));
            }
        }
        return None;
    }
    None
}

/// Fast header probe returning a game/cartridge/disc ID string if recognized (N64, GC/Wii, GBA, PS1/PS2/PSP ISO9660).
pub fn probe_rom_or_disc_id(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hdr = [0u8; 512];
    let n = f.read(&mut hdr).ok()?;
    if n < 64 {
        return None;
    }

    // N64 ROM (.z64 big-endian, .v64 byte-swapped, .n64 little-endian)
    let mut n64_norm = [0u8; 64];
    let is_n64 = match &hdr[0..4] {
        [0x80, 0x37, 0x12, 0x40] => {
            n64_norm.copy_from_slice(&hdr[0..64]);
            true
        }
        [0x37, 0x80, 0x40, 0x12] => {
            for i in (0..64).step_by(2) {
                n64_norm[i] = hdr[i + 1];
                n64_norm[i + 1] = hdr[i];
            }
            true
        }
        [0x40, 0x12, 0x37, 0x80] => {
            for i in (0..64).step_by(4) {
                n64_norm[i] = hdr[i + 3];
                n64_norm[i + 1] = hdr[i + 2];
                n64_norm[i + 2] = hdr[i + 1];
                n64_norm[i + 3] = hdr[i];
            }
            true
        }
        _ => false,
    };
    if is_n64 {
        let code = &n64_norm[0x3B..0x3F];
        if code.iter().all(|b| b.is_ascii_alphanumeric()) {
            return Some(String::from_utf8_lossy(code).into_owned());
        }
    }

    // GameCube (0xC2339F3D at 0x1C) or Wii (0x5D1C9EA3 at 0x18)
    let wii_magic = &hdr[0x18..0x1C] == [0x5D, 0x1C, 0x9E, 0xA3];
    let gc_magic = &hdr[0x1C..0x20] == [0xC2, 0x33, 0x9F, 0x3D];
    if (wii_magic || gc_magic) && hdr[0..6].iter().all(|b| b.is_ascii_alphanumeric()) {
        return Some(String::from_utf8_lossy(&hdr[0..6]).into_owned());
    }

    // GBA ROM (fixed byte 0x96 at 0xB2, 4-char code at 0xAC)
    if n >= 0xC0 && hdr[0xB2] == 0x96 && hdr[0xAC..0xB0].iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return Some(String::from_utf8_lossy(&hdr[0xAC..0xB0]).into_owned());
    }

    // ISO 9660 volume / root serial (SLUS_..., SLES_..., SCUS_..., etc.)
    if let Some(names) = iso9660_root_names(path) {
        for raw in names {
            let up = raw.to_ascii_uppercase();
            if up.len() >= 10
                && (up.starts_with("SLUS_")
                    || up.starts_with("SLES_")
                    || up.starts_with("SCUS_")
                    || up.starts_with("SCES_")
                    || up.starts_with("SLPM_")
                    || up.starts_with("SLPS_"))
            {
                return Some(up);
            }
        }
    }

    None
}

// ---- Local Storage Fingerprinter & Reverse Catalog Matcher -----------------

#[derive(Debug, Clone)]
pub struct LocalGameCopy {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub ext: String,
    pub platform_hint: String,
    pub rom_id: Option<String>,
    pub nup_build_id: Option<String>,
    pub iso9660_roots: Vec<String>,
    pub xdvdfs_roots: Vec<String>,
    pub dir_entries: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LocalStorageIndex {
    pub copies: Vec<LocalGameCopy>,
    pub prod_keys: Option<PathBuf>,
    pub title_keys: Option<PathBuf>,
}

impl Default for LocalStorageIndex {
    fn default() -> Self {
        Self {
            copies: Vec::new(),
            prod_keys: None,
            title_keys: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetectedCatalogMatch {
    pub app_idx: usize,
    pub matched_copy: PathBuf,
    pub matched_copy_name: String,
    pub matched_keys: Option<PathBuf>,
    pub score: i32,
    pub reason: String,
    pub compat: Ps5Compat,
}

fn default_copy_scan_roots(extra_roots: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen = HashSet::new();
    let defaults = [
        r"D:\recompgames",
        r"D:\roms",
        r"D:\games",
        r"D:\xbox360",
        r"D:\recomps-uploads",
        r"E:\",
        r"E:\roms",
        r"E:\recompgames",
        r"E:\xbox360",
        r"F:\roms",
        r"F:\recompgames",
        r"C:\RecompLauncher\uploads",
    ];
    for s in defaults.iter().copied().chain(extra_roots.iter().map(String::as_str)) {
        let p = PathBuf::from(s);
        let key = s.trim().trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if p.is_dir() && seen.insert(key) {
            out.push(p);
        }
    }
    out
}

fn is_ignored_storage_dir(name_low: &str) -> bool {
    name_low.starts_with('.')
        || name_low.starts_with('$')
        || name_low.starts_with("ppsa")
        || name_low.starts_with("firmware")
        || matches!(
            name_low,
            "system volume information"
                | "system_data"
                | "user"
                | "prosperostore"
                | "windows"
                | "logs"
                | "cache"
                | "homebrew"
                | "recomps"
                | "saves-backups"
        )
}

/// Scan PS5 USB (`E:\`), external drive (`D:\recompgames`, etc.), internal storage (`F:\`), and uploads
/// to build a fingerprinted index of all local ROMs, ISOs, `.nup`, `.xci`/`.nsp`, Xbox folders, and Switch keys.
pub fn scan_local_storage(extra_roots: &[String]) -> LocalStorageIndex {
    let mut index = LocalStorageIndex::default();
    let mut visited = HashSet::new();

    for root in default_copy_scan_roots(extra_roots) {
        walk_local_storage(&root, 0, &mut visited, &mut index);
    }

    // Deduplicate identical filenames across D:\recompgames and E:\ (prefer D:\ fast NVMe/ext1 over E:\ USB)
    index.copies.sort_by(|a, b| {
        let rank = |p: &Path| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            if s.starts_with("d:") { 0 } else if s.starts_with("c:") || s.starts_with("f:") { 1 } else { 2 }
        };
        rank(&a.path)
            .cmp(&rank(&b.path))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    index
}

fn walk_local_storage(
    dir: &Path,
    depth: usize,
    visited: &mut HashSet<String>,
    index: &mut LocalStorageIndex,
) {
    if depth > 2 || index.copies.len() >= 180 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten().take(200) {
        let p = entry.path();
        let key = p.to_string_lossy().to_ascii_lowercase();
        if !visited.insert(key) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let fname = entry.file_name().to_string_lossy().into_owned();
        let fname_low = fname.to_ascii_lowercase();

        if meta.is_dir() {
            if is_ignored_storage_dir(&fname_low) {
                continue;
            }
            // Inspect immediate directory contents to recognize extracted Xbox/Switch/PC game folders
            let mut dir_entries = Vec::new();
            if let Ok(sub_rd) = fs::read_dir(&p) {
                for sub in sub_rd.flatten().take(64) {
                    dir_entries.push(sub.file_name().to_string_lossy().to_ascii_lowercase());
                }
            }
            let has_exefs = p.join("exefs").join("main").is_file();
            let has_xex = dir_entries.iter().any(|n| n.ends_with(".xex") || n == "default.xbe");
            let has_ps_boot = dir_entries.iter().any(|n| n == "system.cnf" || n == "psp_game");
            let parent_is_console = dir
                .file_name()
                .map(|n| {
                    let s = n.to_string_lossy().to_ascii_lowercase();
                    matches!(s.as_str(), "xbox360" | "xbox" | "ps2" | "psp" | "switch" | "wiiu" | "gc" | "wii" | "recompgames")
                })
                .unwrap_or(false);

            if has_exefs || has_xex || has_ps_boot || (parent_is_console && !dir_entries.is_empty() && !fname_low.contains("prodkeys")) {
                let nup_build_id = if has_exefs { probe_nup_build_id(&p) } else { None };
                let platform_hint = if has_exefs {
                    "switch".into()
                } else if dir_entries.iter().any(|n| n == "default.xbe") {
                    "xbox".into()
                } else if has_xex || dir.to_string_lossy().to_ascii_lowercase().contains("xbox") {
                    "xbox".into()
                } else if has_ps_boot {
                    "ps2".into()
                } else {
                    String::new()
                };
                index.copies.push(LocalGameCopy {
                    path: p.clone(),
                    name: fname.clone(),
                    is_dir: true,
                    size: 0,
                    ext: String::new(),
                    platform_hint,
                    rom_id: None,
                    nup_build_id,
                    iso9660_roots: Vec::new(),
                    xdvdfs_roots: Vec::new(),
                    dir_entries,
                });
            }
            walk_local_storage(&p, depth + 1, visited, index);
            continue;
        }

        // Detect Switch prod.keys / title.keys anywhere under scan roots!
        if fname_low == "prod.keys" {
            if index.prod_keys.is_none() {
                index.prod_keys = Some(p.clone());
            }
            continue;
        }
        if fname_low == "title.keys" {
            if index.title_keys.is_none() {
                index.title_keys = Some(p.clone());
            }
            continue;
        }

        // Skip tiny helper files and PS5 PPSA game dumps
        if meta.len() < 16 * 1024 || fname_low.starts_with("ppsa") {
            continue;
        }
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let is_media = matches!(
            ext.as_str(),
            "iso" | "xiso" | "nup" | "xci" | "nsp" | "z64" | "n64" | "v64"
                | "gcm" | "rvz" | "wbfs" | "gcz" | "chd" | "cue" | "bin" | "img"
                | "gba" | "nds" | "sfc" | "smc" | "nes" | "md" | "gen" | "wad"
                | "pk3" | "cso" | "zso" | "xex" | "xbe"
        );
        if !is_media {
            continue;
        }

        let mut iso9660_roots = Vec::new();
        let mut xdvdfs_roots = Vec::new();
        let mut nup_build_id = None;
        let mut rom_id = None;

        match ext.as_str() {
            "nup" => {
                nup_build_id = probe_nup_build_id(&p);
            }
            "iso" | "xiso" => {
                if let Some(xr) = xdvdfs_root_names(&p) {
                    xdvdfs_roots = xr;
                } else if let Some(ir) = iso9660_root_names(&p) {
                    for r in &ir {
                        let up = r.to_ascii_uppercase();
                        if up.len() >= 10
                            && (up.starts_with("SLUS_")
                                || up.starts_with("SLES_")
                                || up.starts_with("SCUS_")
                                || up.starts_with("SCES_")
                                || up.starts_with("SLPM_")
                                || up.starts_with("SLPS_"))
                        {
                            rom_id = Some(up);
                            break;
                        }
                    }
                    iso9660_roots = ir;
                } else {
                    rom_id = probe_rom_or_disc_id(&p);
                }
            }
            "z64" | "v64" | "n64" | "gcm" | "gba" => {
                rom_id = probe_rom_or_disc_id(&p);
            }
            _ => {}
        }

        let platform_hint = infer_platform_hint(&ext, &iso9660_roots, &xdvdfs_roots, rom_id.as_deref(), nup_build_id.is_some());

        index.copies.push(LocalGameCopy {
            path: p,
            name: fname,
            is_dir: false,
            size: meta.len(),
            ext,
            platform_hint,
            rom_id,
            nup_build_id,
            iso9660_roots,
            xdvdfs_roots,
            dir_entries: Vec::new(),
        });
    }
}

fn infer_platform_hint(
    ext: &str,
    iso_roots: &[String],
    xdvdfs_roots: &[String],
    rom_id: Option<&str>,
    has_nup: bool,
) -> String {
    if has_nup || ext == "nup" {
        return "switch2".into();
    }
    if matches!(ext, "xci" | "nsp") {
        return "switch".into();
    }
    if matches!(ext, "z64" | "v64" | "n64") {
        return "n64".into();
    }
    if matches!(ext, "gcm" | "rvz" | "wbfs" | "gcz") {
        return "gc".into();
    }
    if matches!(ext, "cso" | "zso") {
        return "psp".into();
    }
    if !xdvdfs_roots.is_empty() || matches!(ext, "xiso" | "xex" | "xbe") {
        return "xbox".into();
    }
    if iso_roots.iter().any(|n| n == "psp_game") {
        return "psp".into();
    }
    if iso_roots.iter().any(|n| n == "system.cnf") || rom_id.is_some_and(|id| id.starts_with("SL") || id.starts_with("SC")) {
        return "ps2".into();
    }
    if matches!(ext, "gba" | "nds" | "sfc" | "smc" | "nes") {
        return ext.to_owned();
    }
    String::new()
}

/// Strip ROM/Redump/Switch bracket tags like `[0400486024DEC000]`, `[v131072]`, `(USA)`, `(Rev 1)`
/// from filenames so pure title words remain.
fn strip_rom_filename_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if paren_depth == 0 && bracket_depth == 0 => out.push(ch),
            _ => out.push(' '),
        }
    }
    out
}

fn is_sequel_token(w: &str) -> bool {
    !w.is_empty()
        && (w.bytes().all(|b| b.is_ascii_digit())
            || matches!(w, "ii" | "iii" | "iv" | "v" | "vi" | "vii" | "viii" | "ix" | "x"))
}

fn significant_words(text: &str) -> Vec<String> {
    let cleaned = strip_rom_filename_tags(text);
    let mut out = Vec::new();
    for raw in cleaned.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()) {
        // Keep single digits ("2", "3", "4", "5") and Roman numerals ("v", "x") so "GTA V" != "GTA Vice City Stories"!
        let keep_short = raw.len() == 1 && (raw.bytes().all(|b| b.is_ascii_digit()) || matches!(raw, "v" | "x"));
        if raw.len() < 2 && !keep_short {
            continue;
        }
        if matches!(
            raw,
            "the" | "of" | "and" | "for" | "in" | "to" | "on" | "by" | "with"
                | "usa" | "eur" | "jpn" | "europe" | "japan" | "world" | "ntsc" | "pal"
                | "rev" | "ver" | "version" | "redump" | "trimmed" | "decrypted" | "clean"
                | "recomp" | "recompiled" | "decomp" | "decompiled" | "port" | "pc" | "native"
                | "edition" | "launcher" | "hd" | "remastered" | "your" | "own" | "copy"
                | "iso" | "xiso" | "xci" | "nsp" | "nup" | "z64" | "v64" | "n64" | "rom" | "disc"
                | "base" | "update" | "dlc"
        ) {
            continue;
        }
        // Ignore pure hex title IDs like 0400486024dec000 or v131072
        if raw.len() >= 8 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if raw.starts_with('v') && raw.len() >= 3 && raw[1..].bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if !out.iter().any(|w| w == raw) {
            out.push(raw.to_owned());
        }
    }
    out
}

/// Strict title word matcher that prevents franchise-prefix collisions such as
/// "Grand Theft Auto V" or "Grand Theft Auto: Vice City" matching "Grand Theft Auto - Vice City Stories".
fn titles_strictly_match(app_words: &[String], copy_words: &[String]) -> Option<usize> {
    if app_words.is_empty() || copy_words.is_empty() {
        return None;
    }
    // Sequel numbers & Roman numerals MUST agree in both directions!
    for w in app_words.iter().filter(|w| is_sequel_token(w)) {
        if !copy_words.iter().any(|c| c == w) {
            return None;
        }
    }
    for w in copy_words.iter().filter(|w| is_sequel_token(w)) {
        if !app_words.iter().any(|a| a == w) {
            return None;
        }
    }
    let overlap = count_word_overlap(app_words, copy_words);
    if overlap == 0 {
        return None;
    }
    // Exact title word set equality
    if overlap == app_words.len() && overlap == copy_words.len() {
        if overlap >= 2 || app_words[0].len() >= 4 {
            return Some(overlap);
        }
        return None;
    }
    // Allow slightly shortened user filenames (e.g. "Zelda Ocarina of Time" -> "The Legend of Zelda: Ocarina of Time")
    // ONLY when the user's filename introduces zero unexplained extra words and covers >= 67% of the catalog title.
    if overlap >= 2 && overlap == copy_words.len() && overlap * 3 >= app_words.len() * 2 {
        return Some(overlap);
    }
    None
}

fn platform_compatible(copy_hint: &str, app_origin: &str) -> bool {
    if copy_hint.is_empty() || app_origin.trim().is_empty() {
        return true;
    }
    let orig = app_origin.trim().to_ascii_lowercase();
    match copy_hint {
        "switch2" => orig.contains("switch2") || orig.contains("switch"),
        "switch" => orig.contains("switch"),
        "ps2" => orig.contains("ps2") || orig.contains("playstation 2") || orig.contains("ps1") || orig.contains("psx"),
        "psp" => orig.contains("psp"),
        "xbox" => orig.contains("xbox") || orig.contains("360"),
        "n64" => orig.contains("n64") || orig.contains("nintendo 64"),
        "gc" => orig.contains("gamecube") || orig.contains("wii") || orig == "gc",
        other => orig.contains(other),
    }
}

/// Reverse-match ALL catalog entries against the player's local game copies detected on USB/PS5 storage!
/// Ranked: exact header/NUP/ISO9660/XDVDFS matches first, then PS5-Ready titles before PC-build titles.
pub fn match_catalog_to_local_copies(
    catalog: &[CatalogApp],
    index: &LocalStorageIndex,
) -> Vec<DetectedCatalogMatch> {
    if index.copies.is_empty() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for (app_idx, app) in catalog.iter().enumerate() {
        let mut best: Option<(i32, &LocalGameCopy, String)> = None;
        let checks = extract_catalog_checks(app);
        let app_title_src = if !app.game.trim().is_empty() {
            app.game.as_str()
        } else {
            app.display_name()
        };
        let app_words = significant_words(app_title_src);

        for copy in &index.copies {
            let mut score = 0i32;
            let mut reason = String::new();

            // 1. Exact Switch/Switch 2 NUP build ID check
            if !checks.nup_build_id.is_empty() {
                if let Some(bid) = &copy.nup_build_id {
                    if bid.to_ascii_lowercase().starts_with(&checks.nup_build_id.to_ascii_lowercase()) {
                        score = 220;
                        reason = format!("NUP BUILD ID ({})", &checks.nup_build_id[..8.min(checks.nup_build_id.len())]);
                    }
                }
            }

            // 2. Exact ISO9660 root entry check (e.g. SLUS_215.90)
            if score < 200 && !checks.iso9660.is_empty() && !copy.iso9660_roots.is_empty() {
                let want = checks.iso9660.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
                if copy.iso9660_roots.iter().any(|r| r == &want) {
                    score = 210;
                    reason = format!("ISO9660 OK ({})", checks.iso9660);
                }
            }

            // 3. Exact XDVDFS root entry check
            if score < 200 && !checks.xdvdfs.is_empty() && !copy.xdvdfs_roots.is_empty() {
                let want = checks.xdvdfs.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
                if copy.xdvdfs_roots.iter().any(|r| r == &want) {
                    let is_generic = matches!(want.as_str(), "default.xex" | "default.xbe");
                    if !is_generic {
                        score = 205;
                        reason = format!("Xbox ISO OK ({})", checks.xdvdfs);
                    } else if title_overlap_ratio(&app_words, &copy.name) >= 0.5 {
                        score = 190;
                        reason = format!("Xbox ISO + Title ({})", checks.xdvdfs);
                    }
                }
            }

            // 4. Exact header Game ID / N64 ID match
            if score < 200 && (!checks.ids.is_empty() || !checks.n64_id.is_empty()) {
                if let Some(id) = &copy.rom_id {
                    let id_up = id.to_ascii_uppercase();
                    let n64_hit = !checks.n64_id.is_empty()
                        && id_up.is_ascii()
                        && id_up.len() >= 3
                        && id_up[1..3].eq_ignore_ascii_case(&checks.n64_id);
                    let id_hit = checks
                        .ids
                        .iter()
                        .any(|w| id_up.starts_with(&w.to_ascii_uppercase()));
                    if n64_hit || id_hit {
                        score = 200;
                        reason = format!("ID MATCH ({id_up})");
                    }
                }
            }

            // 5. Extracted folder + title match (e.g. E:\xbox360\halo 2, halo ce)
            if score < 150 && copy.is_dir && platform_compatible(&copy.platform_hint, &app.origin) {
                let copy_words = significant_words(&copy.name);
                let chk_low = checks.file.trim().to_ascii_lowercase();
                let has_check_file = !chk_low.is_empty()
                    && (copy.dir_entries.iter().any(|e| e == &chk_low)
                        || copy.path.join(&checks.file).exists());
                if let Some(overlap) = titles_strictly_match(&app_words, &copy_words) {
                    if has_check_file {
                        score = 175;
                        reason = format!("Folder OK ({})", checks.file);
                    } else {
                        score = 145 + (overlap as i32 * 5);
                        reason = format!(
                            "Folder Match ({})",
                            if copy.platform_hint.is_empty() { "DIR" } else { &copy.platform_hint }
                        );
                    }
                } else if has_check_file && title_overlap_score(&app_words, &copy.name) >= 1 {
                    score = 175;
                    reason = format!("Folder OK ({})", checks.file);
                }
            }

            // 6. Platform-aware file title match (e.g. Pokemon Legends Arceus.xci -> Arceuszada, Ocarina of Time.nup -> ocarina-recomp)
            if score < 140 && !copy.is_dir && platform_compatible(&copy.platform_hint, &app.origin) {
                let copy_words = significant_words(&copy.name);
                if let Some(overlap) = titles_strictly_match(&app_words, &copy_words) {
                    // Bonus if Switch 2 .nup matches explicit switch2 origin
                    let exact_plat_bonus = if !copy.platform_hint.is_empty()
                        && app.origin.eq_ignore_ascii_case(&copy.platform_hint)
                    {
                        20
                    } else {
                        0
                    };
                    score = 120 + exact_plat_bonus + (overlap as i32 * 6);
                    let plat_tag = if copy.platform_hint.is_empty() {
                        "File".to_owned()
                    } else {
                        copy.platform_hint.to_ascii_uppercase()
                    };
                    reason = format!("{plat_tag} Match (.{})", copy.ext);
                }
            }

            if score >= 120 {
                let better = best.as_ref().is_none_or(|(bs, _, _)| score > *bs);
                if better {
                    best = Some((score, copy, reason));
                }
            }
        }

        if let Some((score, copy, reason)) = best {
            let compat = app.ps5_compat();
            let matched_keys = if copy.platform_hint == "switch" || app.origin.to_ascii_lowercase().contains("switch") {
                index.prod_keys.clone()
            } else {
                None
            };
            matches.push(DetectedCatalogMatch {
                app_idx,
                matched_copy: copy.path.clone(),
                matched_copy_name: copy.name.clone(),
                matched_keys,
                score,
                reason,
                compat,
            });
        }
    }

    matches.sort_by(|a, b| {
        let rank = |c: Ps5Compat| match c {
            Ps5Compat::VerifiedPs5 => 0,
            Ps5Compat::Unverified => 1,
            Ps5Compat::NeedsPcSetup => 2,
        };
        rank(a.compat)
            .cmp(&rank(b.compat))
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| catalog[b.app_idx].downloads.cmp(&catalog[a.app_idx].downloads))
    });
    matches
}

#[derive(Default)]
struct CatalogCheckHints {
    file: String,
    iso9660: String,
    xdvdfs: String,
    nup_build_id: String,
    n64_id: String,
    ids: Vec<String>,
}

fn extract_catalog_checks(app: &CatalogApp) -> CatalogCheckHints {
    let mut out = CatalogCheckHints::default();
    let Some(launcher) = &app.launcher else {
        return out;
    };
    let mut merge_check = |chk: &Value| {
        if out.file.is_empty() {
            if let Some(s) = chk.get("file").and_then(Value::as_str) {
                out.file = s.to_owned();
            }
        }
        if out.iso9660.is_empty() {
            if let Some(s) = chk.get("iso9660").and_then(Value::as_str) {
                out.iso9660 = s.to_owned();
            }
        }
        if out.xdvdfs.is_empty() {
            if let Some(s) = chk.get("xdvdfs").and_then(Value::as_str) {
                out.xdvdfs = s.to_owned();
            }
        }
        if out.nup_build_id.is_empty() {
            if let Some(s) = chk.get("nup_build_id").and_then(Value::as_str) {
                out.nup_build_id = s.to_owned();
            }
        }
        if out.n64_id.is_empty() {
            if let Some(s) = chk.get("n64_id").and_then(Value::as_str) {
                out.n64_id = s.to_owned();
            }
        }
        if let Some(arr) = chk.get("ids").and_then(Value::as_array) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() && !out.ids.iter().any(|e| e.eq_ignore_ascii_case(s)) {
                        out.ids.push(s.to_owned());
                    }
                }
            }
        }
    };

    if let Some(chk) = launcher.get("game").and_then(|g| g.get("check")) {
        merge_check(chk);
    }
    if let Some(arr) = launcher.get("inputs").and_then(Value::as_array) {
        for inp in arr {
            if let Some(chk) = inp.get("check") {
                merge_check(chk);
            }
        }
    }
    out
}

fn count_word_overlap(a: &[String], b: &[String]) -> usize {
    a.iter()
        .filter(|wa| {
            b.iter().any(|wb| {
                wa == &wb
                    || (wa.len() >= 4 && wb.len() >= 4 && (wb.starts_with(wa.as_str()) || wa.starts_with(wb.as_str())))
            })
        })
        .count()
}

fn title_overlap_score(app_words: &[String], filename: &str) -> usize {
    let fname_words = significant_words(filename);
    count_word_overlap(app_words, &fname_words)
}

fn title_overlap_ratio(app_words: &[String], filename: &str) -> f64 {
    if app_words.is_empty() {
        return 0.0;
    }
    title_overlap_score(app_words, filename) as f64 / app_words.len() as f64
}

// ---- Per-slot Auto-Scan used by Setup Wizard -------------------------------

#[derive(Debug, Clone)]
pub struct AutoMatchCandidate {
    pub path: PathBuf,
    pub score: i32,
    pub reason: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct MatchSpec {
    pub game_name: String,
    pub extensions: Vec<String>,
    pub accepts_folder: bool,
    pub is_key_slot: bool,
    pub check_file: String,
    pub check_iso9660: String,
    pub check_xdvdfs: String,
    pub check_nup_build_id: String,
    pub check_ids: Vec<String>,
    pub check_n64_id: String,
}

/// Automatically scan PS5 USB (`E:\`), external NVMe (`D:\`), and internal storage (`F:\`, uploads)
/// for ROMs/ISOs/NUPs/keys/folders matching `spec`. Ranked best match first!
pub fn auto_scan_storage(spec: &MatchSpec) -> Vec<AutoMatchCandidate> {
    let index = scan_local_storage(&[]);
    let mut found = Vec::new();

    if spec.is_key_slot {
        if let Some(pk) = &index.prod_keys {
            found.push(AutoMatchCandidate {
                path: pk.clone(),
                score: 200,
                reason: "Auto-detected prod.keys".into(),
                size: fs::metadata(pk).map(|m| m.len()).unwrap_or(0),
            });
        }
        if let Some(tk) = &index.title_keys {
            found.push(AutoMatchCandidate {
                path: tk.clone(),
                score: 180,
                reason: "Auto-detected title.keys".into(),
                size: fs::metadata(tk).map(|m| m.len()).unwrap_or(0),
            });
        }
        return found;
    }

    let game_words = significant_words(&spec.game_name);

    for copy in &index.copies {
        if copy.is_dir && !spec.accepts_folder {
            continue;
        }
        if !copy.is_dir && !spec.extensions.is_empty() {
            if !spec.extensions.iter().any(|e| e.eq_ignore_ascii_case(&copy.ext)) {
                continue;
            }
        }

        let mut score = 10i32;
        let mut reason = if copy.is_dir { "Folder".into() } else { format!(".{}", copy.ext) };

        if !spec.check_nup_build_id.is_empty() {
            if let Some(bid) = &copy.nup_build_id {
                if bid.to_ascii_lowercase().starts_with(&spec.check_nup_build_id.to_ascii_lowercase()) {
                    score = 220;
                    reason = format!("NUP BUILD ID ({})", &spec.check_nup_build_id[..8.min(spec.check_nup_build_id.len())]);
                }
            }
        }
        if score < 150 && !spec.check_iso9660.is_empty() && !copy.iso9660_roots.is_empty() {
            let want = spec.check_iso9660.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
            if copy.iso9660_roots.iter().any(|r| r == &want) {
                score = 180;
                reason = format!("ISO9660 OK ({})", spec.check_iso9660);
            }
        }
        if score < 150 && !spec.check_xdvdfs.is_empty() && !copy.xdvdfs_roots.is_empty() {
            let want = spec.check_xdvdfs.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
            if copy.xdvdfs_roots.iter().any(|r| r == &want) {
                score = 180;
                reason = format!("Xbox ISO OK ({})", spec.check_xdvdfs);
            }
        }
        if score < 150 && (!spec.check_ids.is_empty() || !spec.check_n64_id.is_empty()) {
            if let Some(id) = &copy.rom_id {
                let id_up = id.to_ascii_uppercase();
                let n64_hit = !spec.check_n64_id.is_empty()
                    && id_up.is_ascii()
                    && id_up.len() >= 3
                    && id_up[1..3].eq_ignore_ascii_case(&spec.check_n64_id);
                let id_hit = spec
                    .check_ids
                    .iter()
                    .any(|want| id_up.starts_with(&want.to_ascii_uppercase()));
                if n64_hit || id_hit {
                    score = 175;
                    reason = format!("ID MATCH ({id_up})");
                }
            }
        }
        if score < 150 && copy.is_dir && !spec.check_file.is_empty() && copy.path.join(&spec.check_file).exists() {
            score = 160;
            reason = format!("Folder contains {}", spec.check_file);
        }

        let hits = title_overlap_score(&game_words, &copy.name);
        if hits > 0 {
            score += (hits as i32) * 20;
            if score < 120 {
                reason = format!("Name match ({})", if copy.is_dir { "DIR" } else { &copy.ext });
            }
        }

        if score >= 25 || !spec.extensions.is_empty() {
            found.push(AutoMatchCandidate {
                path: copy.path.clone(),
                score,
                reason,
                size: copy.size,
            });
        }
    }

    found.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    found.truncate(24);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_n64_z64_header() {
        let dir = std::env::temp_dir().join(format!("rl_disc_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let z64 = dir.join("mm.z64");
        let mut buf = vec![0u8; 128];
        buf[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        buf[0x3B..0x3F].copy_from_slice(b"NZSE");
        fs::write(&z64, &buf).unwrap();
        assert_eq!(probe_rom_or_disc_id(&z64).as_deref(), Some("NZSE"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reverse_matcher_matches_switch_xci_and_nup_and_xbox_folders() {
        let mut arceus = CatalogApp::default();
        arceus.id = "arceuszada".into();
        arceus.name = "Arceuszada".into();
        arceus.game = "Pokemon Legends: Arceus".into();
        arceus.origin = "switch".into();

        let mut oot_sw2 = CatalogApp::default();
        oot_sw2.id = "ocarina-recomp".into();
        oot_sw2.name = "ocarina-recomp".into();
        oot_sw2.game = "The Legend of Zelda: Ocarina of Time".into();
        oot_sw2.origin = "switch2".into();

        let mut oot_n64 = CatalogApp::default();
        oot_n64.id = "shipwright".into();
        oot_n64.name = "Ship of Harkinian".into();
        oot_n64.game = "The Legend of Zelda: Ocarina of Time".into();
        oot_n64.origin = "n64".into();

        let mut halo2 = CatalogApp::default();
        halo2.id = "halo2-recomp".into();
        halo2.name = "Halo 2 Recomp".into();
        halo2.game = "Halo 2".into();
        halo2.origin = "xbox".into();

        let mut gtav = CatalogApp::default();
        gtav.id = "gtav-recomp".into();
        gtav.name = "Grand Theft Auto V".into();
        gtav.game = "Grand Theft Auto V".into();
        gtav.origin = String::new(); // Even with empty origin, GTA V must NOT match GTA Vice City Stories!

        let mut gta_vc = CatalogApp::default();
        gta_vc.id = "gta-vc-recomp".into();
        gta_vc.name = "Grand Theft Auto Vice City".into();
        gta_vc.game = "Grand Theft Auto: Vice City".into();
        gta_vc.origin = "ps2".into();

        let mut vcs = CatalogApp::default();
        vcs.id = "gta-vcs-recomp".into();
        vcs.name = "Grand Theft Auto Vice City Stories".into();
        vcs.game = "Grand Theft Auto: Vice City Stories".into();
        vcs.origin = "ps2".into();

        let mut halo_ce = CatalogApp::default();
        halo_ce.id = "halo-ce".into();
        halo_ce.name = "Halo Combat Evolved".into();
        halo_ce.game = "Halo: Combat Evolved".into();
        halo_ce.origin = "xbox".into();

        let catalog = vec![arceus, oot_sw2, oot_n64, halo2, halo_ce, gtav, gta_vc, vcs];
        let index = LocalStorageIndex {
            copies: vec![
                LocalGameCopy {
                    path: PathBuf::from(r"D:\recompgames\Grand Theft Auto - Vice City Stories (USA).iso"),
                    name: "Grand Theft Auto - Vice City Stories (USA).iso".into(),
                    is_dir: false,
                    size: 4_149_182_464,
                    ext: "iso".into(),
                    platform_hint: "ps2".into(),
                    rom_id: Some("SLUS_215.90".into()),
                    nup_build_id: None,
                    iso9660_roots: vec!["slus_215.90".into(), "system.cnf".into()],
                    xdvdfs_roots: Vec::new(),
                    dir_entries: Vec::new(),
                },
                LocalGameCopy {
                    path: PathBuf::from(r"D:\recompgames\Pokemon Legends Arceus.xci"),
                    name: "Pokemon Legends Arceus.xci".into(),
                    is_dir: false,
                    size: 8_000_000_000,
                    ext: "xci".into(),
                    platform_hint: "switch".into(),
                    rom_id: None,
                    nup_build_id: None,
                    iso9660_roots: Vec::new(),
                    xdvdfs_roots: Vec::new(),
                    dir_entries: Vec::new(),
                },
                LocalGameCopy {
                    path: PathBuf::from(r"D:\recompgames\The Legend of Zelda Ocarina of Time [0400486024DEC000][v131072].nup"),
                    name: "The Legend of Zelda Ocarina of Time [0400486024DEC000][v131072].nup".into(),
                    is_dir: false,
                    size: 25_000_000_000,
                    ext: "nup".into(),
                    platform_hint: "switch2".into(),
                    rom_id: None,
                    nup_build_id: Some("e0f3ccfaf50065ae4ea01eb5aeb13b1a".into()),
                    iso9660_roots: Vec::new(),
                    xdvdfs_roots: Vec::new(),
                    dir_entries: Vec::new(),
                },
                LocalGameCopy {
                    path: PathBuf::from(r"E:\xbox360\halo 2"),
                    name: "halo 2".into(),
                    is_dir: true,
                    size: 0,
                    ext: String::new(),
                    platform_hint: "xbox".into(),
                    rom_id: None,
                    nup_build_id: None,
                    iso9660_roots: Vec::new(),
                    xdvdfs_roots: Vec::new(),
                    dir_entries: vec!["default.xbe".into()],
                },
            ],
            prod_keys: Some(PathBuf::from(r"E:\ProdKeys.-v22.5.0\prod.keys")),
            title_keys: None,
        };

        let found = match_catalog_to_local_copies(&catalog, &index);
        let ids: Vec<&str> = found.iter().map(|m| catalog[m.app_idx].id.as_str()).collect();
        assert!(ids.contains(&"arceuszada"), "expected arceuszada in {ids:?}");
        assert!(ids.contains(&"ocarina-recomp"), "expected ocarina-recomp in {ids:?}");
        assert!(ids.contains(&"halo2-recomp"), "expected halo2-recomp in {ids:?}");
        assert!(ids.contains(&"gta-vcs-recomp"), "expected gta-vcs-recomp in {ids:?}");
        assert!(!ids.contains(&"gtav-recomp"), "GTA V must not match PS2 Vice City Stories ISO: {ids:?}");
        assert!(!ids.contains(&"gta-vc-recomp"), "GTA Vice City must not match Vice City Stories ISO: {ids:?}");
        assert!(!ids.contains(&"halo-ce"), "Halo CE must not match Halo 2 folder: {ids:?}");
        // N64 Ocarina of Time must NOT falsely match a Switch 2 .nup!
        assert!(!ids.contains(&"shipwright"), "N64 shipwright must not match Switch 2 .nup: {ids:?}");
        // Switch match must auto-attach prod.keys!
        let arc_match = found.iter().find(|m| catalog[m.app_idx].id == "arceuszada").unwrap();
        assert!(arc_match.matched_keys.is_some());
    }
}

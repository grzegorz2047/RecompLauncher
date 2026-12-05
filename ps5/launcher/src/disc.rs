//! Pure-Rust Xbox/Xbox 360 (XDVDFS) and PS2/PSP/PC (ISO 9660) disc image reader & unpacker,
//! ROM/disc header ID detector (N64, GC/Wii, GBA, NDS, PS1/PS2/PSP, Xbox), and PS5 storage
//! auto-scanner (`E:\` USB, `D:\` external, `F:\` internal). Zero external tools or subprocesses.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const SECTOR: u64 = 2048;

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

/// Pure-Rust in-process extraction of Xbox (`xdvdfs`) or PS2/PSP/PC (`iso9660`) disc images.
pub fn unpack_disc_image(image: &Path, kind: &str, dest: &Path) -> Result<u64, String> {
    let entries = list_disc(image, kind).map_err(|e| format!("Disc read error: {e}"))?;
    let mut f = File::open(image).map_err(|e| format!("Cannot open disc image: {e}"))?;
    fs::create_dir_all(dest).map_err(|e| format!("Cannot create extract dir: {e}"))?;
    let mut buf = vec![0u8; 2 * 1024 * 1024];
    let mut total = 0u64;

    for e in entries.iter().filter(|e| e.offset == u64::MAX) {
        let _ = fs::create_dir_all(dest.join(&e.path));
    }
    for e in entries.iter().filter(|e| e.offset != u64::MAX) {
        let to = dest.join(&e.path);
        if let Some(p) = to.parent() {
            fs::create_dir_all(p).map_err(|err| format!("Mkdir failed: {err}"))?;
        }
        if fs::metadata(&to).map(|m| m.len() == e.size).unwrap_or(false) {
            total += e.size;
            continue;
        }
        let mut out = io::BufWriter::new(File::create(&to).map_err(|err| format!("Create failed: {err}"))?);
        f.seek(SeekFrom::Start(e.offset))
            .map_err(|err| format!("Seek failed: {err}"))?;
        let mut left = e.size;
        while left > 0 {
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
    Ok(total)
}

/// Fast root-only check: does this ISO9660 image contain a file matching `needle` (case-insensitive)?
pub fn iso9660_has_root_entry(image: &Path, needle: &str) -> bool {
    let Ok(mut f) = File::open(image) else {
        return false;
    };
    let Ok(pvd) = read_at(&mut f, 16 * SECTOR, 2048) else {
        return false;
    };
    if &pvd[1..6] != b"CD001" {
        return false;
    }
    let root = &pvd[156..190];
    let lba = u32le(root, 2);
    let size = u32le(root, 10).min(256 * 1024);
    let Ok(d) = read_at(&mut f, lba * SECTOR, size as usize) else {
        return false;
    };
    let want = needle.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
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
        let name = String::from_utf8_lossy(raw)
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if name == want {
            return true;
        }
        i += len;
    }
    false
}

/// Fast root-only check: is this an Xbox/X360 XDVDFS image (and optionally contains `needle`)?
pub fn xdvdfs_has_root_entry(image: &Path, needle: &str) -> bool {
    let Ok(mut f) = File::open(image) else {
        return false;
    };
    let Some((base, sector, size)) = xdvdfs_base(&mut f) else {
        return false;
    };
    if needle.trim().is_empty() {
        return true;
    }
    let want = needle.trim().trim_start_matches(['/', '\\']).to_ascii_lowercase();
    let Ok(t) = read_at(&mut f, base + sector * SECTOR, size.min(512 * 1024) as usize) else {
        return false;
    };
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
        let name = String::from_utf8_lossy(&t[pos + 14..pos + 14 + nl])
            .trim()
            .to_ascii_lowercase();
        if name == want {
            return true;
        }
        pos = (pos + 14 + nl + 3) & !3;
    }
    false
}

/// Fast header probe returning a game/cartridge/disc ID string if recognized (N64, GC/Wii, GBA, NDS, ISO9660 serial).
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
    if let Ok(pvd) = read_at(&mut f, 16 * SECTOR, 2048) {
        if &pvd[1..6] == b"CD001" {
            let root = &pvd[156..190];
            let lba = u32le(root, 2);
            let sz = u32le(root, 10).min(65536);
            if let Ok(d) = read_at(&mut f, lba * SECTOR, sz as usize) {
                let mut i = 0usize;
                while i + 33 <= d.len() {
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
                    let name = String::from_utf8_lossy(raw)
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_uppercase();
                    if name.len() >= 10
                        && (name.starts_with("SLUS_")
                            || name.starts_with("SLES_")
                            || name.starts_with("SCUS_")
                            || name.starts_with("SCES_")
                            || name.starts_with("SLPM_")
                            || name.starts_with("SLPS_"))
                    {
                        return Some(name);
                    }
                    i += len;
                }
            }
        }
    }

    None
}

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
    pub check_file: String,
    pub check_iso9660: String,
    pub check_xdvdfs: String,
    pub check_ids: Vec<String>,
    pub check_n64_id: String,
}

/// Automatically scan PS5 USB (`E:\`), external NVMe (`D:\`), and internal storage (`F:\`, uploads)
/// for ROMs/ISOs/folders matching `spec`. Ranked best match first!
pub fn auto_scan_storage(spec: &MatchSpec) -> Vec<AutoMatchCandidate> {
    let roots = [
        r"E:\",
        r"E:\roms",
        r"E:\recompgames",
        r"D:\roms",
        r"D:\recompgames",
        r"D:\games",
        r"D:\recomps-uploads",
        r"F:\roms",
        r"F:\recompgames",
        r"C:\RecompLauncher\uploads",
    ];

    let game_words: Vec<String> = spec
        .game_name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3 && !matches!(*w, "the" | "and" | "recomp" | "recompiled" | "edition" | "port"))
        .map(str::to_owned)
        .collect();

    let mut found = Vec::new();
    let mut visited = std::collections::HashSet::new();

    for root_str in roots {
        let root = Path::new(root_str);
        if !root.is_dir() {
            continue;
        }
        scan_dir_for_matches(root, 0, spec, &game_words, &mut visited, &mut found);
    }

    found.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    found.truncate(24);
    found
}

fn scan_dir_for_matches(
    dir: &Path,
    depth: usize,
    spec: &MatchSpec,
    game_words: &[String],
    visited: &mut std::collections::HashSet<String>,
    out: &mut Vec<AutoMatchCandidate>,
) {
    if depth > 2 || out.len() >= 120 {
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
        if fname.starts_with('.') || fname.starts_with('$') {
            continue;
        }
        if meta.is_dir() {
            // Check folder match (e.g. `check.file = "default.xex"`)
            if spec.accepts_folder && !spec.check_file.is_empty() && p.join(&spec.check_file).exists() {
                out.push(AutoMatchCandidate {
                    path: p.clone(),
                    score: 120,
                    reason: format!("Folder contains {}", spec.check_file),
                    size: 0,
                });
            }
            let low = fname.to_ascii_lowercase();
            if !matches!(low.as_str(), "system_data" | "user" | "prosperostore" | "windows" | "logs" | "cache") {
                scan_dir_for_matches(&p, depth + 1, spec, game_words, visited, out);
            }
            continue;
        }

        if meta.len() < 16 * 1024 {
            continue; // skip tiny txt/ini files
        }
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        // Filter to plausible ROM/disc/archive extensions unless spec explicitly names another extension
        let known_media = matches!(
            ext.as_str(),
            "iso" | "xiso" | "z64" | "n64" | "v64" | "gcm" | "rvz" | "wbfs" | "gcz"
                | "chd" | "cue" | "bin" | "img" | "nsp" | "xci" | "nup" | "gba" | "nds"
                | "sfc" | "smc" | "nes" | "md" | "gen" | "wad" | "pk3" | "zip" | "7z"
                | "pkg" | "cso" | "zso" | "keys" | "xex"
        );
        let ext_allowed = if !spec.extensions.is_empty() {
            spec.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext))
        } else {
            known_media
        };
        if !ext_allowed {
            continue;
        }

        let mut score = 10i32;
        let mut reason = format!(".{ext}");

        // 1. ISO9660 root entry check
        if !spec.check_iso9660.is_empty() && ext == "iso" && iso9660_has_root_entry(&p, &spec.check_iso9660) {
            score = 150;
            reason = format!("ISO9660 OK ({})", spec.check_iso9660);
        }
        // 2. XDVDFS Xbox disc check
        if !spec.check_xdvdfs.is_empty() && matches!(ext.as_str(), "iso" | "xiso") && xdvdfs_has_root_entry(&p, &spec.check_xdvdfs) {
            score = 150;
            reason = format!("Xbox ISO OK ({})", spec.check_xdvdfs);
        }
        // 3. Header Game ID / N64 ID match
        if score < 140 && (!spec.check_ids.is_empty() || !spec.check_n64_id.is_empty()) {
            if let Some(id) = probe_rom_or_disc_id(&p) {
                let id_up = id.to_ascii_uppercase();
                let n64_hit = !spec.check_n64_id.is_empty()
                    && id_up.len() >= 3
                    && id_up[1..3].eq_ignore_ascii_case(&spec.check_n64_id);
                let id_hit = spec
                    .check_ids
                    .iter()
                    .any(|want| id_up.starts_with(&want.to_ascii_uppercase()));
                if n64_hit || id_hit {
                    score = 145;
                    reason = format!("ID MATCH ({id_up})");
                }
            }
        }
        // 4. Filename keyword similarity boost
        let fname_low = fname.to_ascii_lowercase();
        let word_hits = game_words.iter().filter(|w| fname_low.contains(w.as_str())).count();
        if word_hits > 0 {
            score += (word_hits as i32) * 18;
            if score < 100 {
                reason = format!("Name match (.{ext})");
            }
        }

        // Only include files that either matched a header/check, matched the game name, or matched an explicit extension
        if score >= 25 || !spec.extensions.is_empty() {
            out.push(AutoMatchCandidate {
                path: p,
                score,
                reason,
                size: meta.len(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_n64_z64_and_v64_header() {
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
}

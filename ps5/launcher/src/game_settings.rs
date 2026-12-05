//! Native PS5 per-game settings engine for `recomplauncher.json` manifests (406+ titles).
//!
//! Reads and writes INI, JSON, and TOML game config files directly on PS5 so casual players
//! can toggle Resolution, 60 FPS, Aspect Ratio, VSync, Language, Fullscreen, etc. using only
//! the DualSense controller — with zero PC or manual text editing.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::{self, InstalledGame};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestPlace {
    #[serde(default)]
    pub path: String,
    #[serde(default, rename = "if")]
    pub when: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestConfig {
    #[serde(default = "default_main")]
    pub id: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub file: Vec<ManifestPlace>,
    #[serde(default)]
    pub game_path: String,
    #[serde(default)]
    pub ensure: BTreeMap<String, String>,
    #[serde(default)]
    pub always: BTreeMap<String, String>,
    #[serde(default)]
    pub new: BTreeMap<String, String>,
}

fn default_main() -> String {
    "main".into()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestChoice {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestSlider {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub min: f64,
    #[serde(default)]
    pub max: f64,
    #[serde(default)]
    pub step: f64,
    #[serde(default)]
    pub default: f64,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestSetting {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub help: String,
    #[serde(default = "default_main", rename = "in")]
    pub target: String,
    #[serde(default)]
    pub choices: Vec<ManifestChoice>,
    #[serde(default)]
    pub defaults: BTreeMap<String, String>,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub advanced: bool,
    #[serde(default)]
    pub slider: Option<ManifestSlider>,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Resolve the concrete filesystem path for a `ManifestConfig`.
pub fn resolve_config_path(game: &InstalledGame, cfg: &ManifestConfig) -> Option<PathBuf> {
    let install = Path::new(&game.install_dir);
    for place in &cfg.file {
        if place.path.trim().is_empty() {
            continue;
        }
        if !place.when.trim().is_empty() {
            let cond = library::expand_tokens_pub(&place.when, install, &game.input_paths);
            if !Path::new(&cond).exists() {
                continue;
            }
        }
        let resolved = library::expand_tokens_pub(&place.path, install, &game.input_paths);
        return Some(PathBuf::from(resolved));
    }
    None
}

/// Apply `new`, `ensure`, `always`, and `game_path` config rules before starting a game.
pub fn apply_prelaunch_configs(game: &InstalledGame) {
    let Some(manifest) = &game.manifest else {
        return;
    };
    let install = Path::new(&game.install_dir);
    let game_copy = game
        .input_paths
        .get("game")
        .or_else(|| game.input_paths.values().next())
        .cloned();

    for cfg in &manifest.config {
        let Some(path) = resolve_config_path(game, cfg) else {
            continue;
        };
        let existed = path.is_file();
        let mut kv = read_config_map(&path, &cfg.format);
        let mut changed = !existed && (!cfg.new.is_empty() || !cfg.ensure.is_empty() || !cfg.always.is_empty());

        if !existed {
            for (k, v) in &cfg.new {
                kv.insert(k.clone(), library::expand_tokens_pub(v, install, &game.input_paths));
                changed = true;
            }
        }
        for (k, v) in &cfg.ensure {
            if !kv.contains_key(k) {
                kv.insert(k.clone(), library::expand_tokens_pub(v, install, &game.input_paths));
                changed = true;
            }
        }
        for (k, v) in &cfg.always {
            let filled = library::expand_tokens_pub(v, install, &game.input_paths);
            if kv.get(k).map(String::as_str) != Some(filled.as_str()) {
                kv.insert(k.clone(), filled);
                changed = true;
            }
        }
        if !cfg.game_path.trim().is_empty() {
            if let Some(ref cp) = game_copy {
                if kv.get(&cfg.game_path).map(String::as_str) != Some(cp.as_str()) {
                    kv.insert(cfg.game_path.clone(), cp.clone());
                    changed = true;
                }
            }
        }
        if changed {
            let _ = write_config_keys(&path, &cfg.format, &kv);
        }
    }
}

/// Editable game setting row ready for the PS5 DualSense UI.
#[derive(Debug, Clone)]
pub struct GameSettingRow {
    pub setting: ManifestSetting,
    pub current_label: String,
    pub current_choice_idx: Option<usize>,
    pub current_slider_val: Option<f64>,
}

pub fn load_game_setting_rows(game: &InstalledGame) -> Vec<GameSettingRow> {
    let Some(manifest) = &game.manifest else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for s in &manifest.settings {
        if s.label.trim().is_empty() || (s.choices.is_empty() && s.slider.is_none()) {
            continue;
        }
        let kv = if s.target.eq_ignore_ascii_case("args") {
            game.arg_settings.clone()
        } else if let Some(cfg) = manifest.config.iter().find(|c| c.id == s.target) {
            resolve_config_path(game, cfg)
                .map(|p| read_config_map(&p, &cfg.format))
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        if !s.choices.is_empty() {
            let idx = match_choice_idx(s, &kv);
            let lbl = s
                .choices
                .get(idx)
                .map(|c| c.label.clone())
                .unwrap_or_else(|| "Default".into());
            rows.push(GameSettingRow {
                setting: s.clone(),
                current_label: lbl,
                current_choice_idx: Some(idx),
                current_slider_val: None,
            });
        } else if let Some(sl) = &s.slider {
            let fallback_default = s
                .defaults
                .get(&sl.key)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or_else(|| if sl.default != 0.0 { sl.default } else { sl.min });
            let val = kv
                .get(&sl.key)
                .or_else(|| kv.get(&s.id))
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(fallback_default);
            let unit = if sl.unit.is_empty() { "" } else { sl.unit.as_str() };
            let lbl = if (val - val.round()).abs() < 0.001 {
                format!("{}{unit}", val.round() as i64)
            } else {
                format!("{val:.1}{unit}")
            };
            rows.push(GameSettingRow {
                setting: s.clone(),
                current_label: lbl,
                current_choice_idx: None,
                current_slider_val: Some(val),
            });
        }
    }
    rows
}

fn match_choice_idx(s: &ManifestSetting, kv: &BTreeMap<String, String>) -> usize {
    if s.target.eq_ignore_ascii_case("args") {
        if let Some(saved) = kv.get(&s.id) {
            if let Ok(idx) = saved.parse::<usize>() {
                if idx < s.choices.len() {
                    return idx;
                }
            }
        }
        return 0;
    }
    for (idx, choice) in s.choices.iter().enumerate() {
        if choice.set.is_empty() {
            continue;
        }
        let all_match = choice.set.iter().all(|(k, want)| {
            let cur = kv
                .get(k)
                .or_else(|| s.defaults.get(k))
                .map(|v| v.trim().trim_matches('"'));
            cur.is_some_and(|c| c.eq_ignore_ascii_case(want.trim().trim_matches('"')))
        });
        if all_match {
            return idx;
        }
    }
    0
}

/// Step a setting forward (`delta > 0`) or backward (`delta < 0`) and persist directly to the game's
/// INI / JSON / TOML config file (or `arg_settings` for CLI settings).
pub fn step_game_setting(game: &mut InstalledGame, row: &GameSettingRow, delta: i32) -> Result<String, String> {
    let s = &row.setting;
    if !s.choices.is_empty() {
        let cur = row.current_choice_idx.unwrap_or(0);
        let len = s.choices.len();
        let next = if delta > 0 {
            (cur + 1) % len
        } else if cur == 0 {
            len - 1
        } else {
            cur - 1
        };
        let chosen = &s.choices[next];
        if s.target.eq_ignore_ascii_case("args") {
            game.arg_settings.insert(s.id.clone(), next.to_string());
            let _ = library::upsert_installed_game(game.clone());
            return Ok(chosen.label.clone());
        }
        let cfg = game
            .manifest
            .as_ref()
            .and_then(|m| m.config.iter().find(|c| c.id == s.target))
            .ok_or_else(|| format!("Config target '{}' missing in manifest", s.target))?;
        let path = resolve_config_path(game, cfg).ok_or("Config path unresolved")?;
        let mut updates = BTreeMap::new();
        if !path.is_file() {
            for (k, v) in &cfg.new {
                updates.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in &chosen.set {
            updates.insert(k.clone(), v.clone());
        }
        write_config_keys(&path, &cfg.format, &updates).map_err(|e| format!("Save config failed: {e}"))?;
        return Ok(chosen.label.clone());
    }

    if let Some(sl) = &s.slider {
        let step = if sl.step > 0.0 { sl.step } else { 1.0 };
        let cur = row.current_slider_val.unwrap_or(sl.default);
        let next = (cur + step * delta as f64).clamp(sl.min, sl.max);
        let formatted = if (next - next.round()).abs() < 0.001 {
            format!("{}", next.round() as i64)
        } else {
            format!("{next:.2}")
        };
        if s.target.eq_ignore_ascii_case("args") {
            game.arg_settings.insert(s.id.clone(), formatted.clone());
            let _ = library::upsert_installed_game(game.clone());
            return Ok(formatted);
        }
        let cfg = game
            .manifest
            .as_ref()
            .and_then(|m| m.config.iter().find(|c| c.id == s.target))
            .ok_or_else(|| format!("Config target '{}' missing", s.target))?;
        let path = resolve_config_path(game, cfg).ok_or("Config path unresolved")?;
        let mut updates = BTreeMap::new();
        updates.insert(sl.key.clone(), formatted.clone());
        write_config_keys(&path, &cfg.format, &updates).map_err(|e| format!("Save config failed: {e}"))?;
        return Ok(formatted);
    }

    Err("Unsupported setting type".into())
}

/// Collect extra CLI arguments produced by `"in": "args"` settings (both choices and sliders).
pub fn collect_arg_setting_flags(game: &InstalledGame) -> Vec<String> {
    let Some(manifest) = &game.manifest else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for s in &manifest.settings {
        if !s.target.eq_ignore_ascii_case("args") {
            continue;
        }
        if !s.choices.is_empty() {
            let idx = game
                .arg_settings
                .get(&s.id)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            if let Some(c) = s.choices.get(idx) {
                out.extend(c.args.iter().cloned());
            }
        } else if let Some(sl) = &s.slider {
            if let Some(val) = game.arg_settings.get(&s.id) {
                let tpl = if !sl.args.is_empty() { &sl.args } else { &s.args };
                for a in tpl {
                    out.push(a.replace("{value}", val));
                }
            }
        }
    }
    out
}

// ---- INI / JSON / TOML lightweight readers & writers -----------------------

pub fn read_config_map(path: &Path, format: &str) -> BTreeMap<String, String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    match format.to_ascii_lowercase().as_str() {
        "json" => read_json_map(&raw),
        "toml" => read_ini_or_toml_map(&raw, true),
        _ => read_ini_or_toml_map(&raw, false),
    }
}

fn read_json_map(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        flatten_json("", &val, &mut out);
    }
    out
}

fn flatten_json(prefix: &str, val: &Value, out: &mut BTreeMap<String, String>) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let slash_key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}/{k}")
                };
                flatten_json(&slash_key, v, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_owned(), s.clone());
            if prefix.contains('/') {
                out.insert(prefix.replace('/', "."), s.clone());
            }
        }
        Value::Number(n) => {
            let s = n.to_string();
            out.insert(prefix.to_owned(), s.clone());
            if prefix.contains('/') {
                out.insert(prefix.replace('/', "."), s);
            }
        }
        Value::Bool(b) => {
            let s = if *b { "true" } else { "false" }.to_owned();
            out.insert(prefix.to_owned(), s.clone());
            if prefix.contains('/') {
                out.insert(prefix.replace('/', "."), s);
            }
        }
        _ => {}
    }
}

fn read_ini_or_toml_map(raw: &str, strip_quotes: bool) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut section = String::new();
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let mut val = v.trim();
            if strip_quotes {
                val = val.trim_matches('"');
            }
            if section.is_empty() {
                out.insert(key.to_owned(), val.to_owned());
            } else {
                // Support both `Section/Key` (upstream RecompLauncher format) and `Section.Key`
                out.insert(format!("{section}/{key}"), val.to_owned());
                out.insert(format!("{section}.{key}"), val.to_owned());
                out.entry(key.to_owned()).or_insert_with(|| val.to_owned());
            }
        }
    }
    out
}

pub fn write_config_keys(path: &Path, format: &str, updates: &BTreeMap<String, String>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match format.to_ascii_lowercase().as_str() {
        "json" => write_json_keys(path, updates),
        "toml" => write_ini_or_toml_keys(path, updates, true),
        _ => write_ini_or_toml_keys(path, updates, false),
    }
}

fn write_json_keys(path: &Path, updates: &BTreeMap<String, String>) -> std::io::Result<()> {
    let mut root: Value = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    for (dot_key, raw_val) in updates {
        let parsed = parse_json_scalar(raw_val);
        set_json_path(&mut root, dot_key, parsed);
    }
    let pretty = serde_json::to_string_pretty(&root)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(path, format!("{pretty}\n"))
}

fn parse_json_scalar(raw: &str) -> Value {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("true") {
        Value::Bool(true)
    } else if t.eq_ignore_ascii_case("false") {
        Value::Bool(false)
    } else if let Ok(i) = t.parse::<i64>() {
        Value::Number(i.into())
    } else if let Ok(f) = t.parse::<f64>() {
        serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(t.to_owned()))
    } else {
        Value::String(t.trim_matches('"').to_owned())
    }
}

fn set_json_path(root: &mut Value, path: &str, val: Value) {
    let parts: Vec<&str> = if path.contains('/') {
        path.split('/').collect()
    } else {
        path.split('.').collect()
    };
    let mut cur = root;
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            if let Value::Object(map) = cur {
                map.insert((*part).to_owned(), val);
            }
            return;
        }
        if !cur.is_object() {
            *cur = Value::Object(serde_json::Map::new());
        }
        if let Value::Object(map) = cur {
            cur = map
                .entry((*part).to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
        }
    }
}

fn format_toml_val(raw: &str) -> String {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        return t.to_ascii_lowercase();
    }
    if t.parse::<i64>().is_ok() || t.parse::<f64>().is_ok() {
        return t.to_owned();
    }
    if t.starts_with('"') && t.ends_with('"') {
        return t.to_owned();
    }
    format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
}

fn write_ini_or_toml_keys(path: &Path, updates: &BTreeMap<String, String>, is_toml: bool) -> std::io::Result<()> {
    let raw = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = raw.trim_start_matches('\u{feff}').lines().map(str::to_owned).collect();

    for (full_key, raw_val) in updates {
        let (target_sec, key) = match full_key.rsplit_once('/').or_else(|| full_key.rsplit_once('.')) {
            Some((sec, k)) => (sec, k),
            None => ("", full_key.as_str()),
        };
        let formatted_val = if is_toml {
            format_toml_val(raw_val)
        } else {
            raw_val.clone()
        };
        let new_line = format!("{key} = {formatted_val}");

        let mut cur_sec = String::new();
        let mut sec_found = target_sec.is_empty();
        let mut insert_at = lines.len();
        let mut replaced = false;
        let mut drop_indices = Vec::new();

        for (i, line) in lines.iter_mut().enumerate() {
            let trimmed = line.trim().trim_start_matches('\u{feff}');
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                if !replaced && cur_sec.eq_ignore_ascii_case(target_sec) && !target_sec.is_empty() {
                    insert_at = i;
                }
                cur_sec = trimmed[1..trimmed.len() - 1].trim().to_owned();
                if cur_sec.eq_ignore_ascii_case(target_sec) {
                    sec_found = true;
                    insert_at = i + 1;
                }
                continue;
            }
            if cur_sec.eq_ignore_ascii_case(target_sec) && !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with(';') {
                if let Some((k, _)) = trimmed.split_once('=') {
                    if k.trim().eq_ignore_ascii_case(key) {
                        if !replaced {
                            *line = new_line.clone();
                            replaced = true;
                        } else {
                            drop_indices.push(i);
                        }
                        continue;
                    }
                }
                insert_at = i + 1;
            }
        }
        for idx in drop_indices.into_iter().rev() {
            lines.remove(idx);
        }

        if !replaced {
            if sec_found {
                lines.insert(insert_at.min(lines.len()), new_line);
            } else {
                if !lines.is_empty() && !lines.last().unwrap().is_empty() {
                    lines.push(String::new());
                }
                lines.push(format!("[{target_sec}]"));
                lines.push(new_line);
            }
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_json_toml_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rl_gset_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        let ini = dir.join("settings.ini");
        let mut u = BTreeMap::new();
        u.insert("video/fps60".into(), "1".into());
        u.insert("vsync".into(), "0".into());
        write_config_keys(&ini, "ini", &u).unwrap();
        let read_ini = read_config_map(&ini, "ini");
        assert_eq!(read_ini.get("video/fps60").map(String::as_str), Some("1"));
        assert_eq!(read_ini.get("video.fps60").map(String::as_str), Some("1"));
        assert_eq!(read_ini.get("vsync").map(String::as_str), Some("0"));

        let js = dir.join("config.json");
        let mut ju = BTreeMap::new();
        ju.insert("graphics/widescreen".into(), "true".into());
        ju.insert("graphics.scale".into(), "2".into());
        write_config_keys(&js, "json", &ju).unwrap();
        let read_js = read_config_map(&js, "json");
        assert_eq!(read_js.get("graphics/widescreen").map(String::as_str), Some("true"));
        assert_eq!(read_js.get("graphics.widescreen").map(String::as_str), Some("true"));
        assert_eq!(read_js.get("graphics/scale").map(String::as_str), Some("2"));

        let tm = dir.join("config.toml");
        let mut tu = BTreeMap::new();
        tu.insert("Video/Resolution".into(), "1920x1080".into());
        tu.insert("Video/VSync".into(), "true".into());
        write_config_keys(&tm, "toml", &tu).unwrap();
        let read_tm = read_config_map(&tm, "toml");
        assert_eq!(read_tm.get("Video/Resolution").map(String::as_str), Some("1920x1080"));
        assert_eq!(read_tm.get("Video/VSync").map(String::as_str), Some("true"));

        let _ = fs::remove_dir_all(&dir);
    }
}

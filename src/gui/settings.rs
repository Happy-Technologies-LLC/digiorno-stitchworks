//! Persisted Studio preferences (`gui.toml`) and recent workspace paths.

use super::{CanvasBackdrop, Designer1App, PlaybackSpeed, embroidery};
use crate::color::Rgb;
use crate::gui_theme::Density;
use crate::threads::ThreadBrand;
use embroidery::{FabricMaterial, ThreadFinish};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const SETTINGS_DIR: &str = "designer1-rs";
pub(super) const SETTINGS_FILE: &str = "gui.toml";
pub(super) const MAX_RECENT_PATHS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GuiSettings {
    pub(super) last_open_dir: Option<PathBuf>,
    pub(super) density: Density,
    pub(super) dark_mode: bool,
    pub(super) canvas_backdrop: CanvasBackdrop,
    pub(super) cloth_color: Rgb,
    pub(super) fabric_material: FabricMaterial,
    pub(super) thread_finish: ThreadFinish,
    pub(super) thread_brand: ThreadBrand,
    pub(super) auto_reload_folder: bool,
    pub(super) live_watch: bool,
    pub(super) playback_speed: PlaybackSpeed,
    pub(super) pause_on_stop: bool,
    pub(super) recent_paths: Vec<PathBuf>,
}

impl Default for GuiSettings {
    fn default() -> Self {
        Self {
            last_open_dir: None,
            density: Density::default(),
            dark_mode: true,
            canvas_backdrop: CanvasBackdrop::LinenLight,
            cloth_color: embroidery::LINEN,
            fabric_material: FabricMaterial::default(),
            thread_finish: ThreadFinish::default(),
            thread_brand: ThreadBrand::default(),
            auto_reload_folder: false,
            live_watch: true,
            playback_speed: PlaybackSpeed::Normal,
            pause_on_stop: false,
            recent_paths: Vec::new(),
        }
    }
}

impl Designer1App {

    pub(super) fn save_settings(&self) {
        if !self.persist_settings {
            return;
        }
        let settings = GuiSettings {
            last_open_dir: self
                .last_open_dir
                .is_dir()
                .then(|| self.last_open_dir.clone()),
            density: self.density,
            dark_mode: self.dark_mode,
            canvas_backdrop: self.path_view.backdrop,
            cloth_color: self.embroidery.cloth,
            fabric_material: self.embroidery.fabric,
            thread_finish: self.embroidery.finish,
            thread_brand: self.thread_brand,
            auto_reload_folder: self.auto_reload_folder,
            live_watch: self.live_watch,
            playback_speed: self.playback_speed,
            pause_on_stop: self.pause_on_stop,
            recent_paths: self.recent_paths.clone(),
        };
        let _ = settings.save();
    }

    pub(super) fn record_recent_path(&mut self, path: &Path) {
        let path_buf = path.to_path_buf();
        self.recent_paths.retain(|existing| existing != &path_buf);
        self.recent_paths.insert(0, path_buf);
        self.recent_paths.truncate(MAX_RECENT_PATHS);
        self.save_settings();
    }

    pub(super) fn remember_open_dir(&mut self, path: &Path) {
        if path.is_dir() {
            self.last_open_dir = path.to_path_buf();
            if self.persist_settings {
                self.save_settings();
            }
        }
    }
}

pub(super) fn initial_open_dir() -> PathBuf {
    #[cfg(not(test))]
    {
        if let Some(dir) = GuiSettings::load()
            .last_open_dir
            .filter(|path| path.is_dir())
        {
            return dir;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(target_os = "windows")]
pub(super) fn settings_path() -> Option<PathBuf> {
    windows_settings_path(std::env::var_os("LOCALAPPDATA"))
}

#[cfg(target_os = "windows")]
pub(super) fn windows_settings_path(local_app_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    local_app_data
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| path.join(SETTINGS_DIR).join(SETTINGS_FILE))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn settings_path() -> Option<PathBuf> {
    let cache_home = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local").join("cache"))
        })?;
    Some(cache_home.join(SETTINGS_DIR).join(SETTINGS_FILE))
}

impl GuiSettings {
    pub(super) fn load() -> Self {
        settings_path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    pub(super) fn load_from(settings_path: &Path) -> Self {
        let mut settings = Self::default();
        let mut saw_density = false;
        if fs::read_to_string(settings_path).ok().is_none() {
            if let Ok(legacy) = fs::read_to_string(settings_path.with_file_name("density"))
                && let Some(d) = Density::parse(&legacy)
            {
                settings.density = d;
            }
            return settings;
        }
        let Ok(contents) = fs::read_to_string(settings_path) else {
            return settings;
        };

        let mut in_recent_array = false;
        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if in_recent_array {
                if let Some(before_end) = line.strip_suffix(']') {
                    push_parsed_toml_paths(before_end, &mut settings.recent_paths);
                    in_recent_array = false;
                } else {
                    push_parsed_toml_paths(line, &mut settings.recent_paths);
                }
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            match key {
                "last_open_dir" => {
                    if let Some(parsed) = parse_toml_string(val) {
                        settings.last_open_dir = Some(PathBuf::from(parsed));
                    }
                }
                "density" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(d) = Density::parse(&parsed)
                    {
                        settings.density = d;
                        saw_density = true;
                    }
                }
                "dark_mode" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.dark_mode = b;
                    }
                }
                "canvas_backdrop" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(backdrop) = CanvasBackdrop::parse(&parsed)
                    {
                        settings.canvas_backdrop = backdrop;
                    }
                }
                "cloth_color" => {
                    if let Some(rgb) = parse_toml_string(val).and_then(|s| Rgb::parse(&s)) {
                        settings.cloth_color = rgb;
                    }
                }
                "fabric_material" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(mat) = parsed.parse::<FabricMaterial>()
                    {
                        settings.fabric_material = mat;
                    }
                }
                "thread_finish" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(fin) = parsed.parse::<ThreadFinish>()
                    {
                        settings.thread_finish = fin;
                    }
                }
                "thread_brand" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(brand) = parsed.parse::<ThreadBrand>()
                    {
                        settings.thread_brand = brand;
                    }
                }
                "auto_reload_folder" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.auto_reload_folder = b;
                    }
                }
                "live_watch" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.live_watch = b;
                    }
                }
                "playback_speed" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(speed) = PlaybackSpeed::parse(&parsed)
                    {
                        settings.playback_speed = speed;
                    }
                }
                "pause_on_stop" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.pause_on_stop = b;
                    }
                }
                "recent_paths" => {
                    if let Some(after_open) = val.strip_prefix('[') {
                        if let Some(inner) = after_open.strip_suffix(']') {
                            push_parsed_toml_paths(inner, &mut settings.recent_paths);
                        } else {
                            push_parsed_toml_paths(after_open, &mut settings.recent_paths);
                            in_recent_array = true;
                        }
                    }
                }
                _ => {}
            }
        }

        if !saw_density
            && let Ok(legacy) = fs::read_to_string(settings_path.with_file_name("density"))
            && let Some(d) = Density::parse(&legacy)
        {
            settings.density = d;
        }
        settings.recent_paths.truncate(MAX_RECENT_PATHS);
        settings
    }

    pub(super) fn save(&self) -> std::io::Result<()> {
        let Some(path) = settings_path() else {
            return Ok(());
        };
        self.save_to(&path)
    }

    pub(super) fn save_to(&self, settings_path: &Path) -> std::io::Result<()> {
        if let Some(parent) = settings_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::new();
        if let Some(dir) = &self.last_open_dir {
            out.push_str(&format!(
                "last_open_dir = \"{}\"\n",
                escape_toml_string(&dir.display().to_string())
            ));
        }
        out.push_str(&format!("density = \"{}\"\n", self.density.label()));
        out.push_str(&format!("dark_mode = {}\n", self.dark_mode));
        out.push_str(&format!(
            "canvas_backdrop = \"{}\"\n",
            self.canvas_backdrop.toml_key()
        ));
        out.push_str(&format!("cloth_color = \"{}\"\n", self.cloth_color));
        out.push_str(&format!(
            "fabric_material = \"{}\"\n",
            fabric_material_key(self.fabric_material)
        ));
        out.push_str(&format!(
            "thread_finish = \"{}\"\n",
            thread_finish_key(self.thread_finish)
        ));
        out.push_str(&format!(
            "thread_brand = \"{}\"\n",
            self.thread_brand.slug()
        ));
        out.push_str(&format!(
            "auto_reload_folder = {}\n",
            self.auto_reload_folder
        ));
        out.push_str(&format!("live_watch = {}\n", self.live_watch));
        out.push_str(&format!(
            "playback_speed = \"{}\"\n",
            self.playback_speed.label()
        ));
        out.push_str(&format!("pause_on_stop = {}\n", self.pause_on_stop));
        out.push_str("recent_paths = [\n");
        for recent in self.recent_paths.iter().take(MAX_RECENT_PATHS) {
            out.push_str(&format!(
                "  \"{}\",\n",
                escape_toml_string(&recent.display().to_string())
            ));
        }
        out.push_str("]\n");
        fs::write(settings_path, out)
    }
}

#[cfg(test)]
pub(super) fn load_last_open_dir_from(settings_path: &Path) -> Option<PathBuf> {
    GuiSettings::load_from(settings_path).last_open_dir
}

#[cfg(test)]
pub(super) fn save_last_open_dir_to(settings_path: &Path, path: &Path) -> std::io::Result<()> {
    let mut settings = GuiSettings::load_from(settings_path);
    settings.last_open_dir = Some(path.to_path_buf());
    settings.save_to(settings_path)
}

pub(super) fn push_parsed_toml_paths(slice: &str, out: &mut Vec<PathBuf>) {
    let trimmed = slice.trim().trim_end_matches(',').trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(parsed) = parse_toml_string(trimmed) {
        let pb = PathBuf::from(parsed);
        if !out.contains(&pb) {
            out.push(pb);
        }
        return;
    }
    // Support comma-separated quoted entries on one line
    let mut rest = trimmed;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if !rest.starts_with('"') {
            break;
        }
        let Some(parsed) = parse_toml_string_prefix(rest) else {
            break;
        };
        let (value, consumed) = parsed;
        let pb = PathBuf::from(value);
        if !out.contains(&pb) {
            out.push(pb);
        }
        rest = &rest[consumed..];
    }
}

pub(super) fn parse_toml_bool(value: &str) -> Option<bool> {
    match value.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub(super) fn parse_toml_string_prefix(value: &str) -> Option<(String, usize)> {
    let mut chars = value.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in chars {
        if escaped {
            out.push(match ch {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some((out, idx + ch.len_utf8()));
        } else {
            out.push(ch);
        }
    }
    None
}

pub(super) fn parse_toml_string(value: &str) -> Option<String> {
    parse_toml_string_prefix(value.trim()).map(|(out, _)| out)
}

pub(super) fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(super) fn fabric_material_key(material: FabricMaterial) -> &'static str {
    match material {
        FabricMaterial::Linen => "linen",
        FabricMaterial::Denim => "denim",
        FabricMaterial::Terry => "terry",
        FabricMaterial::Velvet => "velvet",
        FabricMaterial::Canvas => "canvas",
    }
}

pub(super) fn thread_finish_key(finish: ThreadFinish) -> &'static str {
    match finish {
        ThreadFinish::Rayon => "rayon",
        ThreadFinish::Polyester => "polyester",
        ThreadFinish::Cotton => "cotton",
        ThreadFinish::Metallic => "metallic",
    }
}

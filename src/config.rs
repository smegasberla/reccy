//! config.rs — ~/.reccy/config.toml load/save/validate (hand-rolled flat TOML).

use crate::util::{
    combo_to_string, expand_path, fmt_duration, home_dir, MAX_BUFFER_SECS, MAX_FPS,
    MIN_BUFFER_SECS, MIN_FPS,
};
use std::path::PathBuf;

pub const CONFIG_DIR_NAME: &str = ".reccy";
pub const CONFIG_FILE_NAME: &str = "config.toml";

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: u32,
    pub out_dir: PathBuf,
    pub audio: bool,
    pub resolution: String, // "native" | "144p".."2160p"/"4k" | "WxH"
    pub buffer_secs: u64,
    pub start_key: String, // canonical combo strings
    pub stop_key: String,
    pub pause_key: String,
    pub save_key: String,
    pub encoder: String, // auto|nvenc|qsv|vaapi|amf|x264
    pub format: String,  // mp4|mkv|mov|webm|avi|flv|ts
}

pub fn config_dir() -> PathBuf {
    home_dir().join(CONFIG_DIR_NAME)
}

pub fn config_path() -> PathBuf {
    config_dir().join(CONFIG_FILE_NAME)
}

fn default_config() -> Config {
    Config {
        fps: 60,
        out_dir: home_dir().join("Videos").join("Reccy"),
        audio: true,
        resolution: "native".to_string(),
        buffer_secs: 60,
        start_key: "ctrl+shift+f9".into(),
        stop_key: "ctrl+shift+f10".into(),
        pause_key: "ctrl+shift+f11".into(),
        save_key: "ctrl+shift+f12".into(),
        encoder: "auto".into(),
        format: "mp4".into(),
    }
}

// ---------------------------------------------------------------- resolution

pub const RES_PRESETS: [(&str, u32, u32); 9] = [
    ("144p", 256, 144),
    ("240p", 426, 240),
    ("360p", 640, 360),
    ("480p", 854, 480),
    ("576p", 1024, 576),
    ("720p", 1280, 720),
    ("1080p", 1920, 1080),
    ("1440p", 2560, 1440),
    ("2160p", 3840, 2160),
];

/// Validate a resolution spec; returns canonical form.
pub fn check_resolution(v: &str) -> Result<String, String> {
    let l = v.trim().to_lowercase();
    if l == "native" || l == "original" {
        return Ok("native".to_string());
    }
    if let Some((_, w, h)) = RES_PRESETS.iter().find(|(n, _, _)| *n == l) {
        let _ = (*w, *h);
        return Ok(l);
    }
    if l == "4k" || l == "2160" {
        return Ok("2160p".to_string());
    }
    if let Some((w, h)) = parse_wxh(&l) {
        if w >= 16 && h >= 16 && w <= 16384 && h <= 16384 && w % 2 == 0 && h % 2 == 0 {
            return Ok(format!("{w}x{h}"));
        }
        return Err("resolution must be even numbers, e.g. 2560x1440".into());
    }
    Err(format!(
        "unknown resolution `{v}` (use native, {} or WxH)",
        RES_PRESETS
            .iter()
            .map(|(n, _, _)| *n)
            .collect::<Vec<_>>()
            .join(" ")
    ))
}

pub fn parse_wxh(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once(['x', 'X'])?;
    let w: u32 = a.trim().parse().ok()?;
    let h: u32 = b.trim().parse().ok()?;
    Some((w, h))
}

/// (width, height) for a resolution spec, None when native.
pub fn resolution_size(spec: &str) -> Option<(u32, u32)> {
    let l = spec.to_lowercase();
    if let Some((_, w, h)) = RES_PRESETS.iter().find(|(n, _, _)| l == *n) {
        return Some((*w, *h));
    }
    parse_wxh(&l)
}

// ---------------------------------------------------------------- TOML io

fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

impl Config {
    pub fn to_toml(&self) -> String {
        format!(
            "# Reccy configuration (~/.reccy/config.toml)\n\
             # Managed by `reccy --set-*`; safe to edit by hand.\n\n\
             fps = {}\n\
             out-dir = \"{}\"\n\
             record-audio = {}\n\
             resolution = \"{}\"\n\
             buffer = \"{}\"\n\
             start-key = \"{}\"\n\
             stop-key = \"{}\"\n\
             pause-key = \"{}\"\n\
             save-key = \"{}\"\n\
             encoder = \"{}\"\n\
             format = \"{}\"\n",
            self.fps,
            toml_escape(&self.out_dir.to_string_lossy()),
            self.audio,
            toml_escape(&self.resolution),
            fmt_duration(self.buffer_secs),
            toml_escape(&self.start_key),
            toml_escape(&self.stop_key),
            toml_escape(&self.pause_key),
            toml_escape(&self.save_key),
            self.encoder,
            self.format,
        )
    }

    fn set_field(&mut self, key: &str, value: &str, warns: &mut Vec<String>) {
        let mut bad = |k: &str, v: &str, why: &str| {
            warns.push(format!(
                "warning: ignoring invalid {k} value `{v}` in config ({why})"
            ));
        };
        match key {
            "fps" => match value.parse::<u32>() {
                Ok(n) => self.fps = n.clamp(MIN_FPS, MAX_FPS),
                Err(_) => bad("fps", value, "expected number"),
            },
            "out-dir" | "out_dir" => self.out_dir = expand_path(value),
            "record-audio" | "audio" => self.audio = matches!(value.trim(), "true" | "yes" | "1"),
            "resolution" | "res" => match check_resolution(value) {
                Ok(c) => self.resolution = c,
                Err(e) => bad("resolution", value, &e),
            },
            "buffer" => match crate::util::parse_duration(value) {
                Some(d) => self.buffer_secs = d.clamp(MIN_BUFFER_SECS, MAX_BUFFER_SECS),
                None => bad("buffer", value, "expected e.g. 45s / 10m / 2h"),
            },
            "start-key" => self.key_field(value, warns, |s, c| s.start_key = c),
            "stop-key" => self.key_field(value, warns, |s, c| s.stop_key = c),
            "pause-key" => self.key_field(value, warns, |s, c| s.pause_key = c),
            "save-key" => self.key_field(value, warns, |s, c| s.save_key = c),
            "encoder" => self.encoder = value.to_lowercase(),
            "format" => self.format = value.to_lowercase(),
            _ => {}
        }
    }

    fn key_field<F>(&mut self, value: &str, warns: &mut Vec<String>, set: F)
    where
        F: FnOnce(&mut Config, String),
    {
        match crate::util::parse_combo(value) {
            Ok(c) => set(self, combo_to_string(c)),
            Err(e) => warns.push(format!(
                "warning: ignoring invalid key combo `{value}` ({e})"
            )),
        }
    }
}

// ---------------------------------------------------------------- loader

/// Parse config text; unknown keys ignored, bad values fall back with warnings.
pub fn from_str(text: &str) -> (Config, Vec<String>) {
    let mut cfg = default_config();
    let mut warns: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = strip_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_lowercase();
        let mut val = v.trim().to_string();
        if val.starts_with('"') && val.len() >= 2 {
            if let Some(end) = val[1..].find('"') {
                val = val[1..1 + end].replace("\\\"", "\"").replace("\\\\", "\\");
            }
        }
        cfg.set_field(&key, &val, &mut warns);
    }
    (cfg, warns)
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'"' => in_str = !in_str,
            b'#' if !in_str => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Load config from disk (defaults when missing); prints fallback warnings.
pub fn load() -> Config {
    match std::fs::read_to_string(config_path()) {
        Ok(text) => {
            let (cfg, warns) = from_str(&text);
            for w in warns {
                eprintln!("reccy: {w}");
            }
            cfg
        }
        Err(_) => default_config(),
    }
}

pub fn save(cfg: &Config) -> Result<(), String> {
    ensure_dir(&config_dir())?;
    // atomic write: tmp + rename
    let tmp = config_path().with_extension("toml.tmp");
    std::fs::write(&tmp, cfg.to_toml())
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, config_path())
        .map_err(|e| format!("cannot write {}: {e}", config_path().display()))
}

// ---------------------------------------------------------------- validate

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_FPS..=MAX_FPS).contains(&self.fps) {
            return Err(format!(
                "fps must be {MIN_FPS}-{MAX_FPS} (got {})",
                self.fps
            ));
        }
        if !(MIN_BUFFER_SECS..=MAX_BUFFER_SECS).contains(&self.buffer_secs) {
            return Err(format!(
                "buffer must be {}-{} (got {})",
                fmt_duration(MIN_BUFFER_SECS),
                fmt_duration(MAX_BUFFER_SECS),
                fmt_duration(self.buffer_secs)
            ));
        }
        check_resolution(&self.resolution)?;
        if !matches!(
            self.encoder.as_str(),
            "auto" | "nvenc" | "qsv" | "vaapi" | "amf" | "x264"
        ) {
            return Err(format!("unknown encoder `{}`", self.encoder));
        }
        if !matches!(
            self.format.as_str(),
            "mp4" | "mkv" | "mov" | "webm" | "avi" | "flv" | "ts"
        ) {
            return Err(format!("unknown format `{}`", self.format));
        }
        for (name, k) in [
            ("start", &self.start_key),
            ("stop", &self.stop_key),
            ("pause", &self.pause_key),
            ("save", &self.save_key),
        ] {
            parse_combo(k).map_err(|e| format!("invalid {name} key: {e}"))?;
        }
        // combos must not collide
        let mut seen: Vec<(String, &str)> = Vec::new();
        for (name, k) in [
            ("start", &self.start_key),
            ("stop", &self.stop_key),
            ("pause", &self.pause_key),
            ("save", &self.save_key),
        ] {
            if let Some((other, _)) = seen.iter().find(|(_, v)| *v == k) {
                return Err(format!(
                    "{name} key `{k}` is already used by the {other} key"
                ));
            }
            seen.push((name.to_string(), k));
        }
        Ok(())
    }
}

pub use crate::util::{ensure_dir, parse_combo};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut cfg = default_config();
        cfg.fps = 120;
        cfg.buffer_secs = 300;
        cfg.format = "mkv".into();
        cfg.out_dir = PathBuf::from("/tmp/clips");
        let text = cfg.to_toml();
        let (back, warns) = from_str(&text);
        assert!(warns.is_empty());
        assert_eq!(back.fps, 120);
        assert_eq!(back.buffer_secs, 300);
        assert_eq!(back.format, "mkv");
        assert_eq!(back.out_dir, PathBuf::from("/tmp/clips"));
        assert_eq!(back.save_key, "Ctrl+Shift+F12"); // canonicalized on load
        assert!(back.validate().is_ok());
    }

    #[test]
    fn validation() {
        let mut cfg = default_config();
        cfg.fps = 999;
        assert!(cfg.validate().is_err());
        let mut cfg = default_config();
        cfg.stop_key = cfg.save_key.clone();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn resolutions() {
        assert_eq!(check_resolution("1080P").unwrap(), "1080p");
        assert_eq!(check_resolution("4k").unwrap(), "2160p");
        assert_eq!(check_resolution("native").unwrap(), "native");
        assert_eq!(check_resolution("2560x1440").unwrap(), "2560x1440");
        assert!(check_resolution("100000p").is_err());
        assert_eq!(resolution_size("720p"), Some((1280, 720)));
        assert_eq!(resolution_size("native"), None);
    }
}

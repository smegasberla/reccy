//! util.rs — paths, durations, key combos, timestamps. No external deps.

use std::path::{Path, PathBuf};

pub const MIN_BUFFER_SECS: u64 = 10;
pub const MAX_BUFFER_SECS: u64 = 24 * 3600; // 24h
pub const MIN_FPS: u32 = 30;
pub const MAX_FPS: u32 = 240;

// ---------------------------------------------------------------- paths

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
}

/// Expand a leading `~` to $HOME.
pub fn expand_path(p: &str) -> PathBuf {
    let p = p.trim();
    if p == "~" {
        return home_dir();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(p)
}

/// Collapse $HOME back to `~` for display.
pub fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => {
            if let Some(rest) = s.strip_prefix(&h) {
                format!("~{}", rest)
            } else {
                s
            }
        }
        _ => s,
    }
}

pub fn ensure_dir(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("cannot create {}: {e}", p.display()))
}

/// Return `base`, or `base_1`, `base_2` … if it already exists.
pub fn unique_path(base: &Path) -> PathBuf {
    if !base.exists() {
        return base.to_path_buf();
    }
    let stem = base
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "reccy".into());
    let ext = base
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for i in 1..10000u32 {
        let cand = base.with_file_name(format!("{stem}_{i}.{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    base.with_file_name(format!("{stem}_{}.{}", base.display(), "dup"))
}

// ---------------------------------------------------------------- durations

/// Parse `90`, `90s`, `5m`, `2h`, `1h30m`, `24h`, … into seconds.
pub fn parse_duration(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    let mut num = String::new();
    let mut any_unit = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else if matches!(ch, 's' | 'm' | 'h' | 'd') {
            let n: u64 = num.parse().ok()?;
            num.clear();
            let secs = match ch {
                's' => n,
                'm' => n.checked_mul(60)?,
                'h' => n.checked_mul(3600)?,
                'd' => n.checked_mul(86400)?,
                _ => unreachable!(),
            };
            total = total.checked_add(secs)?;
            any_unit = true;
        } else {
            return None;
        }
    }
    // trailing bare number (or whole string) counts as seconds
    if !num.is_empty() {
        total = total.checked_add(num.parse().ok()?)?;
        any_unit = true;
    }
    if any_unit {
        Some(total)
    } else {
        None
    }
}

/// Canonical human form: 45 → "45s", 300 → "5m", 5400 → "1h30m".
pub fn fmt_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 || out.is_empty() {
        out.push_str(&format!("{s}s"));
    }
    out
}

// ---------------------------------------------------------------- timestamps

#[allow(clippy::many_single_char_names)]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Local-ish (UTC-based) stamp like `20250821_143052` for filenames.
pub fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, mo, d) = civil_from_days(days);
    format!(
        "{y:04}{mo:02}{d:02}_{:02}{:02}{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

// ---------------------------------------------------------------- key combos

pub const MOD_CTRL: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_ALT: u8 = 4;
pub const MOD_SUPER: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Combo {
    pub mods: u8,
    pub code: u16,
}

fn modifier_bit(name: &str) -> Option<u8> {
    Some(match name {
        "ctrl" | "control" | "leftctrl" | "rightctrl" => MOD_CTRL,
        "shift" | "leftshift" | "rightshift" => MOD_SHIFT,
        "alt" | "leftalt" | "rightalt" | "option" => MOD_ALT,
        "super" | "meta" | "win" | "windows" | "cmd" | "command" | "leftmeta" | "rightmeta" => {
            MOD_SUPER
        }
        _ => return None,
    })
}

/// evdev KEY_* codes for the names we accept.
pub fn key_code(name: &str) -> Option<u16> {
    Some(match name {
        "esc" | "escape" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "minus" => 12,
        "equal" | "=" => 13,
        "backspace" => 14,
        "tab" => 15,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "[" | "leftbrace" | "bracketleft" => 26,
        "]" | "rightbrace" | "bracketright" => 27,
        "enter" | "return" => 28,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        ";" | "semicolon" => 39,
        "'" | "apostrophe" | "quote" => 40,
        "`" | "grave" | "backtick" | "tilde" => 41,
        "\\" | "backslash" => 43,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "," | "comma" => 51,
        "." | "period" | "dot" => 52,
        "/" | "slash" => 53,
        "kpasterisk" | "kp*" => 55,
        "space" => 57,
        "capslock" => 58,
        "numlock" => 69,
        "scrolllock" => 70,
        "kp7" => 71,
        "kp8" => 72,
        "kp9" => 73,
        "kpminus" => 74,
        "kp4" => 75,
        "kp5" => 76,
        "kp6" => 77,
        "kpplus" => 78,
        "kp1" => 79,
        "kp2" => 80,
        "kp3" => 81,
        "kp0" => 82,
        "kpdot" => 83,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "f13" => 183,
        "f14" => 184,
        "f15" => 185,
        "f16" => 186,
        "f17" => 187,
        "f18" => 188,
        "f19" => 189,
        "f20" => 190,
        "f21" => 191,
        "f22" => 192,
        "f23" => 193,
        "f24" => 194,
        "kpenter" => 96,
        "kpslash" => 98,
        "print" | "sysrq" | "prtsc" | "printscreen" => 99,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "insert" => 110,
        "delete" | "del" => 111,
        "pause" | "break" => 119,
        _ => return None,
    })
}

/// Parse `"ctrl+shift+s"` into a Combo. Requires at least one of ctrl/alt/super
/// so plain typing can never trigger reccy by accident.
pub fn parse_combo(s: &str) -> Result<Combo, String> {
    let mut mods = 0u8;
    let mut key: Option<u16> = None;
    let mut saw_key_token = false;
    for tok in s.split('+') {
        let t = tok.trim().to_lowercase();
        if t.is_empty() {
            continue;
        }
        if let Some(bit) = modifier_bit(&t) {
            mods |= bit;
            saw_key_token = true;
            continue;
        }
        match key_code(&t) {
            Some(c) => {
                if key.is_some() {
                    return Err(format!("combo `{s}` has more than one non-modifier key"));
                }
                key = Some(c);
                saw_key_token = true;
            }
            None => return Err(format!("unknown key `{t}` in combo `{s}`")),
        }
    }
    if !saw_key_token {
        return Err("empty key combo".into());
    }
    let key =
        key.ok_or_else(|| format!("combo `{s}` needs a non-modifier key (e.g. ctrl+shift+s)"))?;
    if mods & (MOD_CTRL | MOD_ALT | MOD_SUPER) == 0 {
        return Err(format!(
            "combo `{s}` must include at least one of ctrl/alt/super (so normal typing never triggers it)"
        ));
    }
    Ok(Combo { mods, code: key })
}

fn code_display(code: u16) -> String {
    let name: &str = match code {
        1 => "esc",
        2..=11 => match code {
            11 => "0",
            n => &(n - 1).to_string(),
        },
        12 => "minus",
        13 => "equal",
        14 => "backspace",
        15 => "tab",
        16 => "q",
        17 => "w",
        18 => "e",
        19 => "r",
        20 => "t",
        21 => "y",
        22 => "u",
        23 => "i",
        24 => "o",
        25 => "p",
        26 => "[",
        27 => "]",
        28 => "enter",
        30 => "a",
        31 => "s",
        32 => "d",
        33 => "f",
        34 => "g",
        35 => "h",
        36 => "j",
        37 => "k",
        38 => "l",
        39 => ";",
        40 => "'",
        41 => "`",
        43 => "\\",
        44 => "z",
        45 => "x",
        46 => "c",
        47 => "v",
        48 => "b",
        49 => "n",
        50 => "m",
        51 => ",",
        52 => ".",
        53 => "/",
        55 => "kp*",
        57 => "space",
        58 => "capslock",
        59..=68 => return format!("F{}", code - 58),
        69 => "numlock",
        70 => "scrolllock",
        71 => "kp7",
        72 => "kp8",
        73 => "kp9",
        74 => "kp-",
        75 => "kp4",
        76 => "kp5",
        77 => "kp6",
        78 => "kp+",
        79 => "kp1",
        80 => "kp2",
        81 => "kp3",
        82 => "kp0",
        83 => "kp.",
        87 => return "F11".into(),
        88 => return "F12".into(),
        96 => "kpenter",
        98 => "kp/",
        99 => "print",
        102 => "home",
        103 => "up",
        104 => "pgup",
        105 => "left",
        106 => "right",
        107 => "end",
        108 => "down",
        109 => "pgdn",
        110 => "insert",
        111 => "delete",
        119 => "pause",
        183..=194 => return format!("F{}", code - 170),
        _ => return format!("key{code}"),
    };
    let mut c = name.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => name.to_string(),
    }
}

/// Pretty display form: `Ctrl+Shift+F12`.
pub fn combo_to_string(c: Combo) -> String {
    let mut parts: Vec<String> = Vec::new();
    if c.mods & MOD_CTRL != 0 {
        parts.push("Ctrl".into());
    }
    if c.mods & MOD_SHIFT != 0 {
        parts.push("Shift".into());
    }
    if c.mods & MOD_ALT != 0 {
        parts.push("Alt".into());
    }
    if c.mods & MOD_SUPER != 0 {
        parts.push("Super".into());
    }
    parts.push(code_display(c.code));
    parts.join("+")
}

// ---------------------------------------------------------------- misc

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    for dir in path.split(':') {
        if dir.is_empty() {
            continue;
        }
        let cand = Path::new(dir).join(bin);
        if let Ok(md) = std::fs::metadata(&cand) {
            use std::os::unix::fs::PermissionsExt;
            if md.is_file() && md.permissions().mode() & 0o111 != 0 {
                return Some(cand);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Some(90));
        assert_eq!(parse_duration("45s"), Some(45));
        assert_eq!(parse_duration("5m"), Some(300));
        assert_eq!(parse_duration("2h"), Some(7200));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("24h"), Some(86_400));
        assert_eq!(parse_duration("bogus"), None);
        assert_eq!(parse_duration(""), None);
        assert_eq!(fmt_duration(60), "1m");
        assert_eq!(fmt_duration(300), "5m");
        assert_eq!(fmt_duration(5400), "1h30m");
        assert_eq!(parse_duration(&fmt_duration(3723)), Some(3723));
    }

    #[test]
    fn combos() {
        let c = parse_combo("ctrl+shift+s").unwrap();
        assert_eq!(c.mods, MOD_CTRL | MOD_SHIFT);
        assert_eq!(c.code, key_code("s").unwrap());
        assert_eq!(combo_to_string(c), "Ctrl+Shift+S");

        assert_eq!(combo_to_string(parse_combo("alt+f9").unwrap()), "Alt+F9");
        assert_eq!(combo_to_string(parse_combo("super+p").unwrap()), "Super+P");
        // shift alone rejected
        assert!(parse_combo("shift+s").is_err());
        // bare letter rejected
        assert!(parse_combo("s").is_err());
        assert!(parse_combo("ctrl+nope").is_err());
        assert!(parse_combo("ctrl").is_err());
    }

    #[test]
    fn resolution_stamp_paths() {
        let s = now_stamp();
        assert_eq!(s.len(), 15);
        assert!(s.chars().nth(8) == Some('_'));
    }
}

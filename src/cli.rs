//! cli.rs — argument parsing + help text.

use crate::util::{
    parse_combo, parse_duration, Combo, MAX_BUFFER_SECS, MAX_FPS, MIN_BUFFER_SECS, MIN_FPS,
};

pub enum KeySlot {
    Start,
    Stop,
    Pause,
    Save,
}

pub enum Setting {
    Fps(u32),
    OutDir(String),
    Audio(bool),
    Res(String),
    Buffer(u64),
    Key(KeySlot, Combo),
    Encoder(String),
    Format(String),
}

pub enum Cmd {
    Help,
    Version,
    StartDaemon { foreground: bool },
    JustRecord { window: bool },
    Status,
    Save,
    Quit,
    Stop,
    Pause,
    Set(Vec<Setting>),
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
Reccy — ShadowPlay-style rolling screen recorder (POSIX/Linux)

USAGE:
  reccy                       start recording in the background (Instant Replay)
  reccy --status              show status of the running recorder
  reccy --quit                stop the background recorder
  reccy --just-record         open the system screenshare picker, then record
                              normally until you press the stop key
                              (start/stop/pause keys work in this mode)
  reccy --just-record --window
                              same, but pick one window from a list and record
                              only it

SETTINGS (persisted to ~/.reccy/config.toml):
  --set-fps <fps>             framerate, 30-240                    [default 60]
  --set-out-dir <dir>         where clips are written      [default ~/Videos/Reccy]
  --record-audio <true|false> capture system audio               [default true]
  --set-res <resolution>      144p 240p 360p 480p 720p 1080p 1440p 4k | WxH |
                              native                             [default native]
  --set-buffer <time>         replay window, 10s - 24h (e.g. 45s, 10m, 2h)
                              ignored by --just-record           [default 60s]
  --set-start-key <combo>     start hotkey        (manual mode)  [default ctrl+shift+f9]
  --set-stop-key <combo>      stop hotkey         (manual mode)  [default ctrl+shift+f10]
  --set-pause-key <combo>     pause/resume hotkey (manual mode)  [default ctrl+shift+f11]
  --set-save-key <combo>      save replay clip    (replay mode)  [default ctrl+shift+f12]
  --encoder <encoder>         auto nvenc qsv vaapi amf x264      [default auto]
  --format <video-format>     mp4 mkv mov webm avi flv ts        [default mp4]

EXTRAS:
  --save                      dump the replay buffer to a clip now
  --stop                      stop whatever is running: a --just-record
                              recording and/or the background daemon
  --pause                     pause/resume a manual recording
  --fg                        run the background daemon in the foreground (debug)

COMBO SYNTAX:
  modifier(+modifier)+key — e.g. ctrl+shift+s, alt+f9, super+p, ctrl+alt+kp1.
  At least one of ctrl/alt/super is required so normal typing never triggers
  reccy. Hotkeys are read directly from /dev/input so they work globally;
  your user must be in the `input` group.

EXAMPLES:
  reccy --set-fps 120 --set-buffer 5m --encoder nvenc
  reccy --format mkv --set-res 1440p
  reccy                        # start instant replay in the background
  reccy --just-record          # pick a window/screen via portal, record manually
  reccy --just-record --window # pick a window only via portal, record manually
";

const VALID_ENCODERS: [&str; 6] = ["auto", "nvenc", "qsv", "vaapi", "amf", "x264"];
const VALID_FORMATS: [&str; 7] = ["mp4", "mkv", "mov", "webm", "avi", "flv", "ts"];

fn err_usage(msg: &str) -> String {
    format!("{msg}\nRun `reccy --help` for usage.")
}

struct Iter {
    args: Vec<String>,
    pos: usize,
}

impl Iter {
    fn next(&mut self) -> Option<String> {
        self.pos += 1;
        self.args.get(self.pos - 1).cloned()
    }
    /// value either as `--flag=value` remainder or the following argv item
    fn value(&mut self, inline: Option<String>, flag: &str) -> Result<String, String> {
        if let Some(v) = inline {
            return Ok(v);
        }
        match self.next() {
            Some(v) => Ok(v),
            None => Err(err_usage(&format!("missing value for {flag}"))),
        }
    }
}

/// Split `--flag=value` into (`--flag`, Some(value)).
fn split_inline(a: &str) -> (&str, Option<String>) {
    match a.split_once('=') {
        Some((f, v)) => (f, Some(v.to_string())),
        None => (a, None),
    }
}

fn parse_bool(v: &str) -> Result<bool, String> {
    match v.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        _ => Err(err_usage(&format!(
            "`{v}` is not true|false (for --record-audio)"
        ))),
    }
}

fn check_fps(v: u32) -> Result<u32, String> {
    if (MIN_FPS..=MAX_FPS).contains(&v) {
        Ok(v)
    } else {
        Err(format!("fps must be between {MIN_FPS} and {MAX_FPS}"))
    }
}

fn check_buffer(v: u64) -> Result<u64, String> {
    if (MIN_BUFFER_SECS..=MAX_BUFFER_SECS).contains(&v) {
        Ok(v)
    } else {
        Err(format!(
            "buffer must be between {} and {}",
            crate::util::fmt_duration(MIN_BUFFER_SECS),
            crate::util::fmt_duration(MAX_BUFFER_SECS)
        ))
    }
}

pub fn validate_encoder(e: &str) -> Result<String, String> {
    let l = e.to_lowercase();
    let alias = match l.as_str() {
        "software" | "cpu" | "libx264" => "x264".to_string(),
        other => other.to_string(),
    };
    if VALID_ENCODERS.contains(&alias.as_str()) {
        Ok(alias)
    } else {
        Err(err_usage(&format!(
            "unknown encoder `{e}` (valid: {})",
            VALID_ENCODERS.join(" ")
        )))
    }
}

pub fn validate_format(f: &str) -> Result<String, String> {
    let l = f.to_lowercase();
    let alias = match l.as_str() {
        "mpegts" => "ts".to_string(),
        other => other.to_string(),
    };
    if VALID_FORMATS.contains(&alias.as_str()) {
        Ok(alias)
    } else {
        Err(err_usage(&format!(
            "unknown format `{f}` (valid: {})",
            VALID_FORMATS.join(" ")
        )))
    }
}

pub fn parse(args: &[String]) -> Result<Cmd, String> {
    let mut it = Iter {
        args: args.to_vec(),
        pos: 0,
    };
    // skip argv[0]
    it.next();
    let mut settings: Vec<Setting> = Vec::new();
    let mut fg = false;
    let mut just_record = false;
    let mut window = false;
    let mut action: Option<Cmd> = None;

    while let Some(raw) = it.next() {
        let (flag, inline) = split_inline(&raw);
        match flag {
            "-h" | "--help" => return Ok(Cmd::Help),
            "-V" | "--version" => return Ok(Cmd::Version),
            "--status" => action = Some(Cmd::Status),
            "--save" => action = Some(Cmd::Save),
            "--quit" => action = Some(Cmd::Quit),
            "--stop" => action = Some(Cmd::Stop),
            "--pause" => action = Some(Cmd::Pause),
            "--fg" | "--foreground" => fg = true,
            "--just-record" => just_record = true,
            "--window" => window = true,
            "--set-fps" | "--fps" => {
                let v = it.value(inline, flag)?;
                let n: u32 = v
                    .trim()
                    .parse()
                    .map_err(|_| err_usage(&format!("`{v}` is not a number (for {flag})")))?;
                settings.push(Setting::Fps(check_fps(n)?));
            }
            "--set-out-dir" | "--out-dir" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::OutDir(v));
            }
            "--record-audio" | "--audio" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Audio(parse_bool(&v)?));
            }
            "--set-res" | "--res" | "--set-resolution" => {
                let v = it.value(inline, flag)?;
                crate::config::check_resolution(&v)?;
                settings.push(Setting::Res(v));
            }
            "--set-buffer" | "--buffer" => {
                let v = it.value(inline, flag)?;
                let d = parse_duration(&v).ok_or_else(|| {
                    err_usage(&format!("cannot parse time `{v}` (try 45s, 10m, 2h)"))
                })?;
                settings.push(Setting::Buffer(check_buffer(d)?));
            }
            "--set-start-key" | "--start-key" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Key(KeySlot::Start, parse_combo(&v)?));
            }
            "--set-stop-key" | "--stop-key" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Key(KeySlot::Stop, parse_combo(&v)?));
            }
            "--set-pause-key" | "--pause-key" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Key(KeySlot::Pause, parse_combo(&v)?));
            }
            "--set-save-key" | "--save-key" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Key(KeySlot::Save, parse_combo(&v)?));
            }
            "--encoder" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Encoder(validate_encoder(&v)?));
            }
            "--format" => {
                let v = it.value(inline, flag)?;
                settings.push(Setting::Format(validate_format(&v)?));
            }
            _ => return Err(err_usage(&format!("unknown option `{raw}`"))),
        }
    }

    if just_record {
        if !settings.is_empty() || action.is_some() || fg {
            return Err(err_usage(
                "--just-record cannot be combined with other flags on the same invocation",
            ));
        }
        return Ok(Cmd::JustRecord { window });
    }
    if let Some(a) = action {
        if !settings.is_empty() {
            return Err(err_usage(
                "control flags (--status/--save/--quit/--pause) take no settings",
            ));
        }
        return Ok(a);
    }
    if settings.is_empty() {
        return Ok(Cmd::StartDaemon { foreground: fg });
    }
    Ok(Cmd::Set(settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    fn args<const N: usize>(list: [&str; N]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn setup() {
        static INIT: OnceLock<()> = OnceLock::new();
        INIT.get_or_init(|| {
            // config::check_resolution touches nothing external; safe.
        });
    }

    #[test]
    fn bare_starts_daemon() {
        setup();
        assert!(matches!(
            parse(&args(["reccy"])),
            Ok(Cmd::StartDaemon { foreground: false })
        ));
    }

    #[test]
    fn flags_with_and_without_equals() {
        setup();
        match parse(&args(["reccy", "--set-fps=120"])) {
            Ok(Cmd::Set(s)) => assert!(matches!(s[0], Setting::Fps(120))),
            _ => panic!(),
        }
        match parse(&args(["reccy", "--set-buffer", "5m"])) {
            Ok(Cmd::Set(s)) => assert!(matches!(s[0], Setting::Buffer(300))),
            _ => panic!(),
        }
    }

    #[test]
    fn range_checks() {
        setup();
        assert!(parse(&args(["reccy", "--set-fps", "999"])).is_err());
        assert!(parse(&args(["reccy", "--set-buffer", "5s"])).is_err());
        assert!(parse(&args(["reccy", "--record-audio", "maybe"])).is_err());
        assert!(parse(&args(["reccy", "--encoder", "tensor"])).is_err());
        assert!(parse(&args(["reccy", "--format", "wmv"])).is_err());
    }

    #[test]
    fn keys() {
        setup();
        match parse(&args(["reccy", "--set-stop-key=ctrl+alt+k"])) {
            Ok(Cmd::Set(s)) => match &s[0] {
                Setting::Key(slot, c) => {
                    assert!(matches!(slot, KeySlot::Stop));
                    assert_eq!(c.code, 37); // KEY_K
                }
                _ => panic!(),
            },
            _ => panic!(),
        }
        assert!(parse(&args(["reccy", "--set-stop-key=x"])).is_err());
    }

    #[test]
    fn control_flags() {
        setup();
        assert!(matches!(
            parse(&args(["reccy", "--status"])),
            Ok(Cmd::Status)
        ));
        assert!(matches!(parse(&args(["reccy", "--quit"])), Ok(Cmd::Quit)));
        assert!(matches!(parse(&args(["reccy", "--stop"])), Ok(Cmd::Stop)));
        assert!(matches!(
            parse(&args(["reccy", "--just-record"])),
            Ok(Cmd::JustRecord { window: false })
        ));
        assert!(matches!(
            parse(&args(["reccy", "--just-record", "--window"])),
            Ok(Cmd::JustRecord { window: true })
        ));
        assert!(parse(&args(["reccy", "--status", "--set-fps", "60"])).is_err());
        assert!(parse(&args(["reccy", "--wat"])).is_err());
    }
}

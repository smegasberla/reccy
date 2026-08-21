//! probe.rs — runtime capability detection (backends, ffmpeg devices/encoders).

use crate::util::which;
use std::collections::HashSet;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    /// gpu-screen-recorder on Wayland — native replay buffer + portal picker
    Gsr,
    /// wf-recorder (wlroots) — manual recordings only
    Wf,
    /// ffmpeg x11grab — our own segment-based rolling buffer
    FfmpegX11,
    /// ffmpeg with pipewire input device (Wayland, experimental)
    FfmpegPipeWire,
}

impl Backend {
    pub fn display(&self) -> &'static str {
        match self {
            Backend::Gsr => "gpu-screen-recorder",
            Backend::Wf => "wf-recorder",
            Backend::FfmpegX11 => "ffmpeg/x11grab",
            Backend::FfmpegPipeWire => "ffmpeg/pipewire",
        }
    }
}

/// Decide which capture engine to use for this session.
pub fn detect_backend() -> Result<Backend, String> {
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let wayland = std::env::var("WAYLAND_DISPLAY").is_ok();
    let has_display = std::env::var("DISPLAY")
        .map(|d| !d.trim().is_empty())
        .unwrap_or(false);

    let session_is_wayland = session == "wayland" || (session.is_empty() && wayland);

    if session_is_wayland {
        if which("gpu-screen-recorder").is_some() {
            Ok(Backend::Gsr)
        } else if which("wf-recorder").is_some() {
            Ok(Backend::Wf)
        } else if ffmpeg_has_device("pipewire") {
            Ok(Backend::FfmpegPipeWire)
        } else {
            Err(
                "no Wayland capture backend found. Install gpu-screen-recorder \
                 (recommended: supports instant replay + portal picker) or wf-recorder.\n\
                 e.g.  pacman -S gpu-screen-recorder"
                    .into(),
            )
        }
    } else if has_display {
        if ffmpeg_has_device("x11grab") {
            Ok(Backend::FfmpegX11)
        } else {
            Err("ffmpeg has no x11grab device; install a full ffmpeg build".into())
        }
    } else {
        Err(
            "no graphical session detected (DISPLAY / WAYLAND_DISPLAY are unset). \
             Start reccy from inside your desktop session."
                .into(),
        )
    }
}

fn run_capture(cmd: &mut Command) -> Option<String> {
    cmd.stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    let out = cmd.output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn ffmpeg_has_device(name: &str) -> bool {
    run_capture(Command::new("ffmpeg").args(["-hide_banner", "-devices"]))
        .map(|o| o.split_whitespace().any(|w| w == name))
        .unwrap_or(false)
}

pub fn ffmpeg_present() -> bool {
    which("ffmpeg").is_some()
}

// ---------------------------------------------------------------- encoders

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EncKind {
    Nvenc,
    Qsv,
    Vaapi,
    Amf,
    X264,
    Vp9Sw,
}

impl EncKind {
    pub fn display(&self) -> &'static str {
        match self {
            EncKind::Nvenc => "NVENC",
            EncKind::Qsv => "QuickSync",
            EncKind::Vaapi => "VAAPI",
            EncKind::Amf => "AMF/VCE",
            EncKind::X264 => "x264 (CPU)",
            EncKind::Vp9Sw => "VP9 (CPU)",
        }
    }
}

fn ffmpeg_encoder_list() -> &'static HashSet<&'static str> {
    use std::sync::OnceLock;
    static LIST: OnceLock<HashSet<&'static str>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut set = HashSet::new();
        if let Some(out) = run_capture(Command::new("ffmpeg").args(["-hide_banner", "-encoders"])) {
            let want = [
                "h264_nvenc",
                "h264_qsv",
                "h264_vaapi",
                "h264_amf",
                "libx264",
                "libvpx-vp9",
                "hevc_nvenc",
                "av1_nvenc",
            ];
            for name in want {
                if out.split_whitespace().any(|tok| tok == name) {
                    set.insert(name);
                }
            }
        }
        set
    })
}

pub fn ffmpeg_has_encoder(name: &str) -> bool {
    ffmpeg_encoder_list().contains(name)
}

/// Resolve the requested encoder preference into a concrete encoder for the
/// ffmpeg backend. Flags come from `ffmpeg_video_flags`. Returns (kind, warning-if-any).
pub fn resolve_ffmpeg_encoder(pref: &str, format: &str) -> (EncKind, Option<String>) {
    // webm containers need VP8/VP9/AV1 — force software VP9 for reliability
    if format == "webm" {
        return (EncKind::Vp9Sw, None);
    }

    let fallback_x264 = || -> (EncKind, Option<String>) {
        (
            EncKind::X264,
            Some("requested GPU encoder not available in this ffmpeg build — falling back to x264 (CPU)".into()),
        )
    };

    let auto_order: [(&str, EncKind); 4] = [
        ("h264_nvenc", EncKind::Nvenc),
        ("h264_qsv", EncKind::Qsv),
        ("h264_vaapi", EncKind::Vaapi),
        ("h264_amf", EncKind::Amf),
    ];

    match pref {
        "nvenc" => {
            if ffmpeg_has_encoder("h264_nvenc") { (EncKind::Nvenc, None) } else { fallback_x264() }
        }
        "qsv" => {
            if ffmpeg_has_encoder("h264_qsv") { (EncKind::Qsv, None) } else { fallback_x264() }
        }
        "vaapi" => {
            if ffmpeg_has_encoder("h264_vaapi") { (EncKind::Vaapi, None) } else { fallback_x264() }
        }
        "amf" => {
            if ffmpeg_has_encoder("h264_amf") { (EncKind::Amf, None) } else { fallback_x264() }
        }
        "x264" => (EncKind::X264, None),
        _ /* auto */ => {
            for (name, kind) in auto_order {
                if ffmpeg_has_encoder(name) {
                    return (kind, None);
                }
            }
            (EncKind::X264, None)
        }
    }
}

/// Full encoder flag list including auto-selected hw presets for `auto`.
pub fn ffmpeg_video_flags(kind: EncKind) -> Vec<String> {
    match kind {
        EncKind::Nvenc => vec![
            "-c:v".into(),
            "h264_nvenc".into(),
            "-preset".into(),
            "p4".into(),
            "-rc".into(),
            "vbr".into(),
            "-cq".into(),
            "25".into(),
            "-b:v".into(),
            "0".into(),
        ],
        EncKind::Qsv => vec![
            "-c:v".into(),
            "h264_qsv".into(),
            "-global_quality".into(),
            "25".into(),
        ],
        EncKind::Vaapi => vec![
            "-c:v".into(),
            "h264_vaapi".into(),
            "-qp".into(),
            "25".into(),
        ],
        EncKind::Amf => vec![
            "-c:v".into(),
            "h264_amf".into(),
            "-quality".into(),
            "speed".into(),
        ],
        EncKind::X264 => vec![
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "23".into(),
        ],
        EncKind::Vp9Sw => vec![
            "-c:v".into(),
            "libvpx-vp9".into(),
            "-crf".into(),
            "32".into(),
            "-b:v".into(),
            "0".into(),
            "-row-mt".into(),
            "1".into(),
            "-deadline".into(),
            "realtime".into(),
            "-cpu-used".into(),
            "5".into(),
        ],
    }
}

// ---------------------------------------------------------------- X11 screen size

pub fn screen_size_x11(display: &str) -> Option<(u32, u32)> {
    // xrandr --current header: "current 2560 x 1440, maximum ..."
    if let Some(out) = run_capture(
        Command::new("xrandr")
            .args(["--current"])
            .env("DISPLAY", display),
    ) {
        if let Some(line) = out.lines().find(|l| l.contains("current")) {
            let nums: Vec<u32> = line
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            if nums.len() >= 2 && nums[0] > 100 && nums[1] > 100 {
                return Some((nums[0], nums[1]));
            }
        }
    }
    // xdpyinfo: "dimensions:    2560x1440 pixels"
    if let Some(out) = run_capture(Command::new("xdpyinfo").env("DISPLAY", display)) {
        if let Some(line) = out.lines().find(|l| l.contains("dimensions")) {
            for tok in line.split_whitespace() {
                if let Some((w, h)) = crate::config::parse_wxh(tok) {
                    return Some((w, h));
                }
            }
        }
    }
    None
}

//! recorder.rs — spawns and controls the capture backend process.

use crate::config::{resolution_size, Config};
use crate::probe::{screen_size_x11, Backend, EncKind /* resolve via probe */};
use crate::replay::{reset_tmp_dir, SegState};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

pub const SIGINT: i32 = 2;
pub const SIGUSR1: i32 = 10;
pub const SIGUSR2: i32 = 12;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;
pub const SIGKILL: i32 = 9;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Replay,
    Manual,
}

/// Screen area to capture: (x, y, width, height).
pub type Region = (i64, i64, u32, u32);

impl Mode {
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Replay => "Instant Replay",
            Mode::Manual => "Manual",
        }
    }
}

pub enum SaveOutcome {
    /// We wrote the clip ourselves and know its path.
    Saved(PathBuf),
    /// We asked an external engine to dump its buffer (async).
    Signalled,
}

pub struct Recorder {
    pub backend: Backend,
    pub mode: Mode,
    child: Child,
    pub pid: i32,
    pub seg: Option<SegState>,
    pub out_file: Option<PathBuf>,
    pub paused: bool,
    pub enc_display: String,
    pub notes: Vec<String>,
    pub started_at: Instant,
}

impl Recorder {
    pub fn start(
        cfg: &Config,
        mode: Mode,
        backend: Backend,
        log: &std::fs::File,
        region: Option<Region>,
    ) -> Result<Recorder, String> {
        let mut notes: Vec<String> = Vec::new();
        let (bin, mut args, seg, out_file, enc_display) = match backend {
            Backend::Gsr => Self::gsr_args(cfg, mode, region, &mut notes)?,
            Backend::Wf => Self::wf_args(cfg, mode, region, &mut notes)?,
            Backend::FfmpegX11 => {
                let dir = reset_tmp_dir()?;
                Self::ffmpeg_args(cfg, mode, true, region, dir, &mut notes)?
            }
            Backend::FfmpegPipeWire => {
                let dir = reset_tmp_dir()?;
                Self::ffmpeg_args(cfg, mode, false, region, dir, &mut notes)?
            }
        };
        // Builders prepend the program name for readability; Command::new
        // takes it separately, so drop the duplicated head element before spawn.
        if args.first().map(|s| s == &bin).unwrap_or(false) {
            args.remove(0);
        }

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(log.try_clone().map_err(|e| e.to_string())?));
        let child = cmd
            .spawn()
            .map_err(|e| format!("cannot spawn {bin}: {e}"))?;
        let pid = child.id() as i32;
        Ok(Recorder {
            backend,
            mode,
            child,
            pid,
            seg,
            out_file,
            paused: false,
            enc_display,
            notes,
            started_at: Instant::now(),
        })
    }

    // ------------------------------------------------------------ GSR engine

    fn gsr_args(
        cfg: &Config,
        mode: Mode,
        region: Option<Region>,
        notes: &mut Vec<String>,
    ) -> Result<
        (
            String,
            Vec<String>,
            Option<SegState>,
            Option<PathBuf>,
            String,
        ),
        String,
    > {
        crate::util::ensure_dir(&cfg.out_dir)?;
        let source = match region {
            Some(_) => "region".to_string(),
            None if mode == Mode::Manual => "portal".to_string(),
            None => "screen".to_string(),
        };
        let mut a: Vec<String> = vec![
            "gpu-screen-recorder".into(),
            "-w".into(),
            source,
            "-f".into(),
            cfg.fps.to_string(),
        ];
        if let Some((x, y, w, h)) = region {
            a.extend(["-region".into(), format!("{w}x{h}+{x}+{y}")]);
        }
        if cfg.audio {
            a.extend(["-a".into(), "default_output".into()]);
        }
        // container: gsr supports mp4/mkv/flv/webm
        let fmt = cfg.format.as_str();
        let (cont, renamed) = match fmt {
            "mp4" | "mkv" | "flv" | "webm" => (fmt.to_string(), false),
            _ => ("mkv".to_string(), true),
        };
        if renamed {
            notes.push(format!(
                "gpu-screen-recorder has no `{fmt}` container support — using mkv"
            ));
        }
        a.extend(["-c".into(), cont.clone()]);
        a.extend(["-k".into(), "auto".into()]);
        if let Some((w, h)) = resolution_size(&cfg.resolution) {
            a.extend(["-s".into(), format!("{w}x{h}")]);
        }
        let enc_display = if cfg.encoder == "x264" {
            a.extend(["-encoder".into(), "cpu".into()]);
            "CPU (x264)".to_string()
        } else {
            "GPU (auto)".to_string()
        };

        let out_file = match mode {
            Mode::Replay => {
                a.extend([
                    "-r".into(),
                    cfg.buffer_secs.to_string(),
                    "-o".into(),
                    cfg.out_dir.to_string_lossy().to_string(),
                ]);
                None
            }
            Mode::Manual => {
                let mut f = cfg
                    .out_dir
                    .join(format!("reccy_{}.{cont}", crate::util::now_stamp()));
                f = crate::util::unique_path(&f);
                a.extend([
                    "-restore-portal-session".into(),
                    "yes".into(),
                    "-o".into(),
                    f.to_string_lossy().to_string(),
                ]);
                Some(f)
            }
        };
        Ok(("gpu-screen-recorder".into(), a, None, out_file, enc_display))
    }

    // ------------------------------------------------------- wf-recorder engine

    fn wf_args(
        cfg: &Config,
        mode: Mode,
        region: Option<Region>,
        notes: &mut Vec<String>,
    ) -> Result<
        (
            String,
            Vec<String>,
            Option<SegState>,
            Option<PathBuf>,
            String,
        ),
        String,
    > {
        if mode == Mode::Replay {
            return Err(
                "instant replay on Wayland requires gpu-screen-recorder (wf-recorder cannot \
                 keep a rolling buffer). Install it:  pacman -S gpu-screen-recorder"
                    .into(),
            );
        }
        crate::util::ensure_dir(&cfg.out_dir)?;
        let ext = match cfg.format.as_str() {
            "mp4" | "mkv" | "webm" => cfg.format.clone(),
            other => {
                notes.push(format!("wf-recorder cannot mux `{other}` — using mp4"));
                "mp4".to_string()
            }
        };
        if resolution_size(&cfg.resolution).is_some() {
            notes.push(format!(
                "wf-recorder cannot scale; recording at native resolution (--set-res {} ignored)",
                cfg.resolution
            ));
        }
        let codec = match cfg.encoder.as_str() {
            "nvenc" => "h264_nvenc",
            "qsv" => "h264_qsv",
            "vaapi" => "h264_vaapi",
            _ => "libx264",
        };
        let mut a: Vec<String> = vec![
            "wf-recorder".into(),
            "--codec".into(),
            codec.into(),
            "--framerate".into(),
            cfg.fps.to_string(),
        ];
        if cfg.audio {
            a.push("--audio".into());
        }
        if let Some((x, y, w, h)) = region {
            a.extend(["--geometry".into(), format!("{w}x{h}+{x}+{y}")]);
        }
        let mut f = cfg
            .out_dir
            .join(format!("reccy_{}.{ext}", crate::util::now_stamp()));
        f = crate::util::unique_path(&f);
        a.extend(["--file".into(), f.to_string_lossy().to_string()]);
        Ok(("wf-recorder".into(), a, None, Some(f), codec.to_string()))
    }

    // ---------------------------------------------------------- ffmpeg engine

    #[allow(clippy::type_complexity)]
    fn ffmpeg_args(
        cfg: &Config,
        mode: Mode,
        x11grab: bool,
        region: Option<Region>,
        tmp_dir: PathBuf,
        notes: &mut Vec<String>,
    ) -> Result<
        (
            String,
            Vec<String>,
            Option<SegState>,
            Option<PathBuf>,
            String,
        ),
        String,
    > {
        let fps_s = cfg.fps.to_string();
        let mut a: Vec<String> = vec![
            "ffmpeg".into(),
            "-nostdin".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "warning".into(),
            "-y".into(),
        ];

        // encoder resolution
        let (kind, warn) = crate::probe::resolve_ffmpeg_encoder(&cfg.encoder, &cfg.format);
        if let Some(w) = warn {
            notes.push(w);
        }
        if kind == EncKind::Vaapi {
            a.extend(["-vaapi_device".into(), "/dev/dri/renderD128".into()]);
        }

        // inputs
        if x11grab {
            let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
            let (ox, oy, sw, sh) = match region {
                Some((x, y, w, h)) => (x, y, w, h),
                None => {
                    let (sw, sh) = match screen_size_x11(&display) {
                        Some(s) => s,
                        None => {
                            notes.push("could not probe screen size — assuming 1920x1080".into());
                            (1920, 1080)
                        }
                    };
                    (0, 0, sw, sh)
                }
            };
            let input = if region.is_some() {
                format!("{display}+{ox},{oy}")
            } else {
                display
            };
            a.extend([
                "-f".into(),
                "x11grab".into(),
                "-framerate".into(),
                fps_s.clone(),
                "-video_size".into(),
                format!("{sw}x{sh}"),
                "-i".into(),
                input,
            ]);
        } else {
            a.extend([
                "-f".into(),
                "pipewire".into(),
                "-framerate".into(),
                fps_s.clone(),
                "-i".into(),
                "".into(),
            ]);
        }

        if cfg.audio {
            a.extend(["-f".into(), "pulse".into(), "-i".into(), "default".into()]);
        }

        // video filters / pixel format
        let target = resolution_size(&cfg.resolution);
        if kind == EncKind::Vaapi {
            if let Some((w, h)) = target {
                notes.push(format!(
                    "scaling with VAAPI is not supported yet — --set-res {w}x{h} ignored"
                ));
            }
            a.extend(["-vf".into(), "format=nv12,hwupload".into()]);
        } else if let Some((w, h)) = target {
            a.extend(["-vf".into(), format!("scale={w}:{h},format=yuv420p")]);
        } else {
            a.extend(["-pix_fmt".into(), "yuv420p".into()]);
        }

        // video codec flags
        a.extend(crate::probe::ffmpeg_video_flags(kind));
        a.extend(["-g".into(), (cfg.fps * 2).to_string()]);

        // audio codec flags
        if cfg.audio {
            if cfg.format == "webm" {
                a.extend([
                    "-c:a".into(),
                    "libopus".into(),
                    "-b:a".into(),
                    "128k".into(),
                ]);
            } else {
                a.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
            }
        }

        match mode {
            Mode::Replay => {
                let seg_secs = crate::replay::segment_secs(cfg.buffer_secs);
                a.extend([
                    "-f".into(),
                    "segment".into(),
                    "-segment_time".into(),
                    seg_secs.to_string(),
                    "-segment_format".into(),
                    "matroska".into(),
                    "-reset_timestamps".into(),
                    "1".into(),
                    tmp_dir.join("seg_%06d.mkv").to_string_lossy().to_string(),
                ]);
                let seg = SegState {
                    t0: Instant::now(),
                    seg_secs,
                    dir: tmp_dir,
                };
                Ok((
                    "ffmpeg".into(),
                    a,
                    Some(seg),
                    None,
                    kind.display().to_string(),
                ))
            }
            Mode::Manual => {
                crate::util::ensure_dir(&cfg.out_dir)?;
                let (muxer, faststart) = match cfg.format.as_str() {
                    "mp4" => ("mp4", true),
                    "mov" => ("mov", true),
                    "mkv" => ("matroska", false),
                    "webm" => ("webm", false),
                    "avi" => ("avi", false),
                    "flv" => ("flv", false),
                    _ => ("mpegts", false),
                };
                if faststart {
                    a.extend(["-movflags".into(), "+faststart".into()]);
                }
                let mut f =
                    cfg.out_dir
                        .join(format!("reccy_{}.{}", crate::util::now_stamp(), cfg.format));
                f = crate::util::unique_path(&f);
                a.extend(["-f".into(), muxer.into(), f.to_string_lossy().to_string()]);
                Ok((
                    "ffmpeg".into(),
                    a,
                    None,
                    Some(f),
                    kind.display().to_string(),
                ))
            }
        }
    }

    // ---------------------------------------------------------------- control

    pub fn alive(&mut self) -> bool {
        // try_wait reaps the child when it has exited
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        let sig = if self.backend == Backend::Gsr {
            SIGUSR2
        } else {
            SIGSTOP
        };
        unsafe { kill(self.pid, sig) };
        self.paused = true;
    }

    pub fn resume(&mut self) {
        if !self.paused {
            return;
        }
        let sig = if self.backend == Backend::Gsr {
            SIGUSR2
        } else {
            SIGCONT
        };
        unsafe { kill(self.pid, sig) };
        self.paused = false;
    }

    /// Returns the new paused state.
    pub fn toggle_pause(&mut self) -> bool {
        if self.paused {
            self.resume();
        } else {
            self.pause();
        }
        self.paused
    }

    /// Gracefully terminate (engines flush/finalize on SIGINT), then SIGKILL.
    pub fn stop(&mut self) {
        if !self.alive() {
            return;
        }
        if self.paused && self.backend != Backend::Gsr {
            unsafe { kill(self.pid, SIGCONT) }; // a stopped process can't handle SIGINT
            self.paused = false;
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        unsafe { kill(self.pid, SIGINT) };
        for _ in 0..50 {
            if !self.alive() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        unsafe { kill(self.pid, SIGKILL) };
        let _ = self.child.wait();
    }

    pub fn save_replay(&mut self, cfg: &Config) -> Result<SaveOutcome, String> {
        match (self.backend, self.mode) {
            (Backend::Gsr, Mode::Replay) => {
                unsafe { kill(self.pid, SIGUSR1) };
                Ok(SaveOutcome::Signalled)
            }
            (_, Mode::Replay) if self.seg.is_some() => Ok(SaveOutcome::Saved(
                crate::replay::save_ffmpeg_replay(self, cfg)?,
            )),
            _ => Err("saving clips is only possible in instant-replay mode".into()),
        }
    }

    pub fn cleanup_tmp(&self, buffer_secs: u64) {
        if let Some(seg) = &self.seg {
            crate::replay::cleanup_segments(seg, buffer_secs);
        }
    }
}

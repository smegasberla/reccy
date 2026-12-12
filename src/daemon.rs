//! daemon.rs — orchestrator: recorder lifecycle, global hotkeys, IPC, signals.
//!
//! Two frontends share this module:
//!   * `start_background()`  — `reccy`           (instant-replay daemon)
//!   * `run_manual()`        — `reccy --just-record` (foreground manual recording)

use crate::config::{self, Config};
use crate::ipc::{self, Reply, Req};
use crate::keys::{spawn_listener, KeyAction};
use crate::probe::{detect_backend, screen_size_x11, Backend};
use crate::recorder::{Mode, Recorder, Region, SaveOutcome};
use crate::util::{combo_to_string, display_path, fmt_duration, parse_combo};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- signals

static SIGNUM: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(n: i32) {
    SIGNUM.store(n, Ordering::SeqCst);
}

extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    fn setsid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGINT_N: i32 = 2;
const SIGTERM_N: i32 = 15;
const SIGUSR1_N: i32 = 10;
const SIGUSR2_N: i32 = 12;

fn install_signals() {
    unsafe {
        signal(SIGINT_N, on_signal);
        signal(SIGTERM_N, on_signal);
        signal(SIGUSR1_N, on_signal);
        signal(SIGUSR2_N, on_signal);
    }
}

// ---------------------------------------------------------------- pid/log/notify

pub fn pid_path() -> std::path::PathBuf {
    config::config_dir().join("reccy.pid")
}

pub fn log_path() -> std::path::PathBuf {
    config::config_dir().join("reccy.log")
}

/// PID of a live reccy daemon, if any.
pub fn running_pid() -> Option<u32> {
    let txt = std::fs::read_to_string(pid_path()).ok()?;
    let pid: u32 = txt.trim().parse().ok()?;
    let cmdline = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).ok()?;
    cmdline.contains("reccy").then_some(pid)
}

/// Pidfile written by foreground `--just-record` sessions.
pub fn manual_pid_path() -> std::path::PathBuf {
    config::config_dir().join("reccy-rec.pid")
}

fn reccy_process_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
        .map(|c| c.contains("reccy"))
        .unwrap_or(false)
}

/// PID of a running manual recording, if any.
pub fn running_manual_pid() -> Option<u32> {
    let txt = std::fs::read_to_string(manual_pid_path()).ok()?;
    let pid: u32 = txt.trim().parse().ok()?;
    reccy_process_alive(pid).then_some(pid)
}

/// Gracefully terminate a reccy process: SIGTERM (engines finalize on it),
/// escalating to SIGKILL after ~3 s.
pub fn stop_process(pid: u32) {
    unsafe { kill(pid as i32, SIGTERM_N) };
    for _ in 0..30 {
        if !reccy_process_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    unsafe { kill(pid as i32, 9) };
}

fn open_log() -> Result<std::fs::File, String> {
    config::ensure_dir(&config::config_dir())?;
    let path = log_path();
    // cap the log at ~10 MB by truncating oversized files at startup
    if let Ok(md) = std::fs::metadata(&path) {
        if md.len() > 10_000_000 {
            let _ = std::fs::remove_file(&path);
        }
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))
}

fn logln(file: &mut std::fs::File, msg: &str) {
    let stamp = crate::util::now_stamp();
    let _ = writeln!(file, "[{stamp}] {msg}");
}

fn notify(msg: &str) {
    if let Some(bin) = crate::util::which("notify-send") {
        let _ = std::process::Command::new(bin)
            .args(["-a", "Reccy", "Reccy", msg])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

fn compute_res_display(cfg: &Config, backend: Option<Backend>) -> String {
    if let Some((w, h)) = config::resolution_size(&cfg.resolution) {
        return format!("{w}x{h}");
    }
    if backend == Some(Backend::FfmpegX11) {
        let disp = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
        if let Some((w, h)) = screen_size_x11(&disp) {
            return format!("{w}x{h}");
        }
    }
    "native".to_string()
}

// ---------------------------------------------------------------- background start

/// Entry point for bare `reccy`: spawn the detached instant-replay daemon.
pub fn start_background(foreground: bool) -> Result<(), String> {
    if foreground {
        return run_replay();
    }
    if let Some(pid) = running_pid() {
        return Err(format!(
            "reccy already running (pid {pid}) — try `reccy --status`"
        ));
    }
    if ipc::call(Req::Ping).is_ok() {
        return Err("reccy already running — try `reccy --status`".into());
    }

    let log = open_log()?;
    let mut cmd = std::process::Command::new("/proc/self/exe");
    cmd.env("RECCY_DAEMON", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(
            log.try_clone().map_err(|e| e.to_string())?,
        ))
        .stderr(std::process::Stdio::from(log));
    unsafe {
        cmd.pre_exec(|| {
            if setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot spawn daemon: {e}"))?;
    let pid = child.id();

    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        match child.try_wait() {
            Ok(Some(_)) => {
                return Err("daemon exited during startup — see ~/.reccy/reccy.log".into());
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot watch daemon: {e}")),
        }
        if ipc::call(Req::Ping).is_ok() {
            let sk = combo_to_string(parse_combo(&config::load().save_key)?);
            println!(
                "reccy started in background (pid {pid}).\n\
                 Press {sk} anytime to save a clip of the last moments.\n\
                 Status: reccy --status   ·   Stop: reccy --quit"
            );
            return Ok(());
        }
    }
    let _ = child.kill();
    Err("daemon did not become ready within 5s — see ~/.reccy/reccy.log".into())
}

// ---------------------------------------------------------------- replay core

struct Core {
    cfg: Config,
    backend: Option<Backend>,
    rec: Option<Recorder>,
    rec_err: Option<String>,
    next_retry: Option<Instant>,
    started: Instant,
    clips: u32,
    hk_rx: Receiver<KeyAction>,
    hotkeys_available: bool,
    ipc_rx: Receiver<(Req, Reply)>,
    shutting: bool,
    quit_reason: String,
    log: std::fs::File,
    last_cleanup: Instant,
    res_display: String,
}

/// Entry point for the detached background child (RECCY_DAEMON=1).
pub fn run_replay() -> Result<(), String> {
    install_signals();

    let cfg = config::load();
    if let Err(e) = cfg.validate() {
        return Err(format!("invalid configuration (~/.reccy/config.toml): {e}"));
    }
    config::ensure_dir(&cfg.out_dir)?;

    let log = open_log()?;

    // IPC server
    let (tx, ipc_rx) = channel::<(Req, Reply)>();
    ipc::serve(ipc::socket_path(), tx)?;

    // global hotkeys — only the save key acts in replay mode
    let save_combo = parse_combo(&cfg.save_key)?;
    let (hk_rx, hotkeys_available) = match spawn_listener(vec![(save_combo, KeyAction::Save)]) {
        Ok(rx) => (rx, true),
        Err(e) => {
            eprintln!("reccy: warning: hotkeys disabled ({e})");
            eprintln!("reccy:          you can still save clips with `reccy --save`");
            let (_tx, rx) = channel::<KeyAction>();
            (rx, false)
        }
    };

    // pidfile
    config::ensure_dir(&pid_path().parent().unwrap())?;
    std::fs::write(pid_path(), std::process::id().to_string()).ok();

    let mut core = Core {
        res_display: compute_res_display(&cfg, None),
        cfg,
        backend: None,
        rec: None,
        rec_err: None,
        next_retry: None,
        started: Instant::now(),
        clips: 0,
        hk_rx,
        hotkeys_available,
        ipc_rx,
        shutting: false,
        quit_reason: "shutdown".into(),
        log,
        last_cleanup: Instant::now(),
    };
    logln(&mut core.log, "daemon started (instant replay)");
    core.try_start_recorder();

    while !core.shutting {
        match core.ipc_rx.recv_timeout(Duration::from_millis(200)) {
            Ok((req, rep)) => core.handle_req(req, rep),
            Err(RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        while let Ok(action) = core.hk_rx.try_recv() {
            core.handle_action(action);
        }
        core.check_signals();
        core.health_check();

        if core.last_cleanup.elapsed() >= Duration::from_secs(10) {
            core.last_cleanup = Instant::now();
            if let Some(rec) = &core.rec {
                rec.cleanup_tmp(core.cfg.buffer_secs);
            }
        }
    }

    core.cleanup();
    Ok(())
}

impl Core {
    fn try_start_recorder(&mut self) {
        self.next_retry = None;
        match detect_backend() {
            Err(e) => {
                self.rec_err = Some(e.clone());
                self.next_retry = Some(Instant::now() + Duration::from_secs(10));
                logln(&mut self.log, &format!("backend unavailable: {e}"));
            }
            Ok(b) => {
                self.backend = Some(b);
                self.res_display = compute_res_display(&self.cfg, self.backend);
                match Recorder::start(&self.cfg, Mode::Replay, b, &self.log, None) {
                    Ok(rec) => {
                        for note in &rec.notes {
                            logln(&mut self.log, &format!("note: {note}"));
                        }
                        logln(
                            &mut self.log,
                            &format!(
                                "rolling capture started (engine {}, pid {})",
                                b.display(),
                                rec.pid
                            ),
                        );
                        self.rec_err = None;
                        self.rec = Some(rec);
                    }
                    Err(e) => {
                        self.rec_err = Some(e.clone());
                        self.next_retry = Some(Instant::now() + Duration::from_secs(5));
                        logln(&mut self.log, &format!("capture failed: {e}"));
                    }
                }
            }
        }
    }

    fn health_check(&mut self) {
        if self.rec.is_some() {
            let dead = !self.rec.as_mut().expect("checked above").alive();
            if dead {
                let mut rec = self.rec.take().expect("checked above");
                rec.stop();
                self.rec_err =
                    Some("capture process exited unexpectedly — restarting…".to_string());
                self.next_retry = Some(Instant::now() + Duration::from_secs(5));
                logln(&mut self.log, "capture process died; scheduling restart");
            }
        } else if let Some(t) = self.next_retry {
            if Instant::now() >= t {
                self.try_start_recorder();
            }
        }
    }

    fn handle_action(&mut self, action: KeyAction) {
        match action {
            KeyAction::Save => {
                if let Err(e) = self.do_save() {
                    logln(&mut self.log, &format!("hotkey save failed: {e}"));
                }
            }
            other => logln(
                &mut self.log,
                &format!("ignoring {} hotkey in replay mode", other.label()),
            ),
        }
    }

    fn handle_req(&mut self, req: Req, rep: Reply) {
        let result = match req {
            Req::Ping => Ok("pong".to_string()),
            Req::Status => Ok(self.status_text()),
            Req::Save => self.do_save(),
            Req::Pause => match self.rec.as_mut() {
                Some(rec) => {
                    let paused = rec.toggle_pause();
                    Ok(if paused { "paused" } else { "recording" }.to_string())
                }
                None => Err(self.no_recorder_msg()),
            },
            Req::Quit => {
                self.shutting = true;
                self.quit_reason = "quit requested".into();
                Ok("bye".to_string())
            }
            Req::Reload => self.reload(),
        };
        let _ = rep.send(result);
    }

    fn no_recorder_msg(&self) -> String {
        format!(
            "not recording: {}",
            self.rec_err.as_deref().unwrap_or("no capture engine")
        )
    }

    fn do_save(&mut self) -> Result<String, String> {
        if self.rec.is_none() {
            return Err(self.no_recorder_msg());
        }
        let cfg = self.cfg.clone();
        let rec = self.rec.as_mut().expect("recorder checked above");
        match rec.save_replay(&cfg)? {
            SaveOutcome::Saved(path) => {
                self.clips += 1;
                let msg = format!("clip saved → {}", display_path(&path));
                logln(&mut self.log, &msg);
                notify(&msg);
                Ok(msg)
            }
            SaveOutcome::Signalled => {
                self.clips += 1;
                let msg = "saving replay clip…".to_string();
                logln(
                    &mut self.log,
                    "replay save signalled to gpu-screen-recorder",
                );
                notify(&msg);
                Ok(msg)
            }
        }
    }

    fn reload(&mut self) -> Result<String, String> {
        let newcfg = config::load();
        if let Err(e) = newcfg.validate() {
            return Err(format!(
                "configuration invalid — keeping current settings: {e}"
            ));
        }
        if let Some(mut rec) = self.rec.take() {
            logln(&mut self.log, "reloading configuration: stopping capture");
            rec.stop();
        }
        self.cfg = newcfg;
        self.rec_err = None;
        config::ensure_dir(&self.cfg.out_dir)?;
        self.try_start_recorder();
        match &self.rec_err {
            None => Ok("configuration applied".to_string()),
            Some(e) => Err(format!("configuration saved, but capture failed: {e}")),
        }
    }

    fn check_signals(&mut self) {
        match SIGNUM.swap(0, Ordering::SeqCst) {
            0 => {}
            SIGINT_N | SIGTERM_N => {
                self.shutting = true;
                self.quit_reason = "terminated".into();
            }
            SIGUSR1_N => {
                if let Err(e) = self.do_save() {
                    logln(&mut self.log, &format!("SIGUSR1 save failed: {e}"));
                }
            }
            SIGUSR2_N => {
                if let Some(rec) = self.rec.as_mut() {
                    let paused = rec.toggle_pause();
                    logln(&mut self.log, if paused { "paused" } else { "resumed" });
                }
            }
            _ => {}
        }
    }

    fn status_text(&self) -> String {
        let (status, extra) = match (&self.rec, &self.rec_err) {
            (Some(rec), _) if rec.paused => ("Paused".to_string(), None),
            (Some(_), _) => ("Recording".to_string(), None),
            (None, Some(e)) => ("Error".to_string(), Some(e.clone())),
            (None, None) => ("Starting…".to_string(), None),
        };
        let mut l: Vec<(String, String)> = vec![
            ("Status".into(), status),
            ("Mode".into(), Mode::Replay.label().into()),
            (
                "Engine".into(),
                self.backend
                    .map(|b| b.display().into())
                    .unwrap_or_else(|| "—".into()),
            ),
            ("FPS".into(), self.cfg.fps.to_string()),
            ("Resolution".into(), self.res_display.clone()),
            (
                "Audio".into(),
                if self.cfg.audio {
                    "Enabled".into()
                } else {
                    "Disabled".into()
                },
            ),
            ("Buffer".into(), fmt_duration(self.cfg.buffer_secs)),
            (
                "Encoder".into(),
                self.rec
                    .as_ref()
                    .map(|r| r.enc_display.clone())
                    .unwrap_or_else(|| self.cfg.encoder.clone()),
            ),
            ("Format".into(), self.cfg.format.to_uppercase()),
            ("Output".into(), display_path(&self.cfg.out_dir)),
        ];
        if let Some(e) = extra {
            l.push(("Error".into(), e));
        }
        l.push((
            "Hotkey".into(),
            if self.hotkeys_available {
                format!(
                    "{}  (save replay)",
                    combo_to_string(parse_combo(&self.cfg.save_key).expect("validated"))
                )
            } else {
                "unavailable (see log)".into()
            },
        ));
        l.push((
            "Uptime".into(),
            fmt_duration(self.started.elapsed().as_secs()),
        ));
        l.push(("Clips saved".into(), self.clips.to_string()));

        let width = l.iter().map(|(k, _)| k.len()).max().unwrap_or(8) + 3;
        let mut out = String::from("Reccy\n");
        out.push_str(&"─".repeat(28));
        out.push('\n');
        for (k, v) in l {
            out.push_str(&format!(
                "{:<width$}{}\n",
                format!("{k}:"),
                v,
                width = width + 1
            ));
        }
        out.push_str(&"─".repeat(28));
        out.push('\n');
        out.push_str(&format!("Stop daemon:  reccy --quit"));
        out
    }

    fn cleanup(&mut self) {
        if let Some(mut rec) = self.rec.take() {
            logln(&mut self.log, "stopping capture");
            rec.stop();
        }
        let _ = std::fs::remove_file(ipc::socket_path());
        let _ = std::fs::remove_file(pid_path());
        logln(
            &mut self.log,
            &format!(
                "daemon stopped ({}) — {} clip(s) saved this session",
                self.quit_reason, self.clips
            ),
        );
    }
}

// ---------------------------------------------------------------- manual mode (`--just-record`)

pub fn run_manual(window: bool) -> Result<(), String> {
    install_signals();

    let cfg = config::load();
    if let Err(e) = cfg.validate() {
        return Err(format!("invalid configuration (~/.reccy/config.toml): {e}"));
    }
    let backend = detect_backend()?;
    config::ensure_dir(&cfg.out_dir)?;
    let log = open_log()?;

    let picked = if window {
        match pick_window()? {
            Some((label, region)) => {
                eprintln!("reccy: selected window `{label}`");
                Some((label, region))
            }
            None => {
                eprintln!(
                    "reccy: warning: no window picker available (install hyprctl or run on X11) — using the portal dialog"
                );
                None
            }
        }
    } else {
        None
    };
    let region = picked.as_ref().map(|(_, r)| *r);

    let mut rec = Recorder::start(&cfg, Mode::Manual, backend, &log, region)
        .map_err(|e| format!("cannot start recording: {e}"))?;

    // publish our pid so `reccy --stop` can find this session
    let _ = std::fs::write(manual_pid_path(), std::process::id().to_string());

    for note in &rec.notes {
        eprintln!("reccy: note: {note}");
    }

    let stop_key = combo_to_string(parse_combo(&cfg.stop_key)?);
    let pause_key = combo_to_string(parse_combo(&cfg.pause_key)?);

    // global stop/pause hotkeys for this session
    let hk = spawn_listener(vec![
        (parse_combo(&cfg.stop_key)?, KeyAction::Stop),
        (parse_combo(&cfg.pause_key)?, KeyAction::Pause),
    ])
    .map(Option::Some)
    .or_else(|e| {
        eprintln!("reccy: warning: global hotkeys disabled ({e})");
        eprintln!("reccy:          use Ctrl+C to stop and SIGUSR2 to pause/resume");
        Ok::<Option<Receiver<KeyAction>>, String>(None)
    })?;

    println!("Reccy {} — manual recording", crate::cli::VERSION);
    println!("──────────────────────────────");
    println!(
        "Engine:       {}",
        match (backend, region.is_some()) {
            (Backend::Gsr, true) => "gpu-screen-recorder (window region, fixed position)".to_string(),
            (Backend::Gsr, false) => "gpu-screen-recorder (portal picker opening…)".to_string(),
            (other, _) => other.display().to_string(),
        }
    );
    println!("FPS:          {}", cfg.fps);
    println!("Resolution:   {}", compute_res_display(&cfg, Some(backend)));
    println!(
        "Audio:        {}",
        if cfg.audio { "Enabled" } else { "Disabled" }
    );
    println!("Format:       {}", cfg.format.to_uppercase());
    if let Some((label, (x, y, w, h))) = &picked {
        println!("Window:       {label} [{w}x{h}+{x}+{y}]");
    }
    println!("Hotkeys:      {stop_key} stop · {pause_key} pause/resume · Ctrl+C stop");
    println!("──────────────────────────────");
    if region.is_some() {
        println!("Recording now — keep the window in place until you stop.");
    } else {
        println!("Choose a monitor/window in the dialog to begin…");
    }
    let _ = std::io::stdout().flush();

    // live timer
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let done = std::sync::Arc::clone(&done);
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while !done.load(Ordering::Relaxed) {
                let e = t0.elapsed().as_secs();
                eprint!(
                    "\r\x1b[2K● REC {:02}:{:02}:{:02}",
                    e / 3600,
                    (e / 60) % 60,
                    e % 60
                );
                let _ = std::io::stderr().flush();
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    let mut cancelled_or_failed = false;
    'main: loop {
        match SIGNUM.swap(0, Ordering::SeqCst) {
            0 => {}
            SIGINT_N | SIGTERM_N => break 'main,
            SIGUSR2_N => {
                let paused = rec.toggle_pause();
                println!("\n{}", if paused { "⏸ paused" } else { "▶ resumed" });
            }
            _ => {}
        }
        while let Some(action) = hk.as_ref().and_then(|r| r.try_recv().ok()) {
            match action {
                KeyAction::Stop => break 'main,
                KeyAction::Pause => {
                    let paused = rec.toggle_pause();
                    println!("\n{}", if paused { "⏸ paused" } else { "▶ resumed" });
                }
                _ => {}
            }
        }
        if !rec.alive() {
            cancelled_or_failed = rec.started_at.elapsed() < Duration::from_secs(4);
            break 'main;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    done.store(true, Ordering::Relaxed);
    eprint!("\r\x1b[2K");
    let _ = std::io::stderr().flush();

    rec.stop();
    let _ = std::fs::remove_file(manual_pid_path());

    match &rec.out_file {
        Some(f) if f.exists() => {
            let msg = format!("saved → {}", display_path(f));
            println!("✔ {msg}");
            notify(&msg);
            Ok(())
        }
        _ => {
            if cancelled_or_failed {
                Err(
                    "capture ended immediately — the source picker was probably \
                     cancelled or permission was denied (details in ~/.reccy/reccy.log)"
                        .into(),
                )
            } else {
                Err("recording stopped but no output file was written \
                     (details in ~/.reccy/reccy.log)"
                    .into())
            }
        }
    }
}

// ---------------------------------------------------------------- window picker

/// Parse `hyprctl clients` into (label, region) pairs for visible windows.
fn hyprland_windows() -> Option<Vec<(String, Region)>> {
    struct Win {
        class: String,
        title: String,
        at: (i64, i64),
        size: (u32, u32),
        mapped: bool,
        hidden: bool,
    }

    let out = std::process::Command::new("hyprctl")
        .arg("clients")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut wins: Vec<Win> = Vec::new();
    let mut cur: Option<Win> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("Window ") {
            if let Some(w) = cur.take() {
                wins.push(w);
            }
            cur = Some(Win {
                class: String::new(),
                title: String::new(),
                at: (0, 0),
                size: (0, 0),
                mapped: false,
                hidden: false,
            });
            continue;
        }
        let Some(w) = cur.as_mut() else { continue };
        if let Some(v) = l.strip_prefix("class: ") {
            w.class = v.to_string();
        } else if let Some(v) = l.strip_prefix("title: ") {
            w.title = v.to_string();
        } else if let Some(v) = l.strip_prefix("at: ") {
            if let Some((x, y)) = parse_pair(v) {
                w.at = (x, y);
            }
        } else if let Some(v) = l.strip_prefix("size: ") {
            if let Some((x, y)) = parse_pair(v) {
                w.size = (x.max(0) as u32, y.max(0) as u32);
            }
        } else if let Some(v) = l.strip_prefix("mapped: ") {
            w.mapped = v.trim() == "1";
        } else if let Some(v) = l.strip_prefix("hidden: ") {
            w.hidden = v.trim() == "1";
        }
    }
    if let Some(w) = cur.take() {
        wins.push(w);
    }

    let list = wins
        .into_iter()
        .filter(|w| w.mapped && !w.hidden && w.size.0 > 0 && w.size.1 > 0)
        .map(|w| {
            let label = if w.title.is_empty() {
                w.class
            } else {
                format!("{} — {}", w.class, w.title)
            };
            (label, (w.at.0, w.at.1, w.size.0, w.size.1))
        })
        .collect();
    Some(list)
}

fn parse_pair(v: &str) -> Option<(i64, i64)> {
    let (a, b) = v.trim().split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn choose_window(wins: &[(String, Region)]) -> Result<(String, Region), String> {
    eprintln!("Select a window to record:");
    for (i, (label, (x, y, w, h))) in wins.iter().enumerate() {
        eprintln!("  {:>2}) {} [{}x{}+{}+{}]", i + 1, label, w, h, x, y);
    }
    eprint!("Window [1-{}] (default 1): ", wins.len());
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read window selection: {e}"))?;
    let answer = line.trim();
    let idx = if answer.is_empty() {
        0
    } else {
        match answer.parse::<usize>() {
            Ok(n) if n >= 1 && n <= wins.len() => n - 1,
            _ => return Err(format!("invalid window number `{answer}`")),
        }
    };
    Ok(wins[idx].clone())
}

/// Ask the compositor for a window to capture. `Ok(None)` means no picker is
/// available, so the caller falls back to the portal dialog.
fn pick_window() -> Result<Option<(String, Region)>, String> {
    if let Some(wins) = hyprland_windows() {
        if wins.is_empty() {
            return Err("no visible windows to pick from".into());
        }
        return choose_window(&wins).map(Some);
    }
    Ok(None)
}

// ---------------------------------------------------------------- end of daemon

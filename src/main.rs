//! reccy — ShadowPlay-style rolling screen recorder (POSIX/Linux).
//!
//! Zero-dependency orchestrator around gpu-screen-recorder / wf-recorder /
//! ffmpeg backends. See README.md.

#![allow(dead_code)]

mod cli;
mod config;
mod daemon;
mod ipc;
mod keys;
mod probe;
mod recorder;
mod replay;
mod util;

use cli::{Cmd, KeySlot, Setting};
use std::io::Write;

fn main() {
    std::process::exit(run());
}

/// CLI entrypoint. The detached daemon re-executes this binary with
/// RECCY_DAEMON=1 and no arguments, so that case short-circuits here.
fn run() -> i32 {
    // the detached daemon re-executes this binary with no args — dispatch directly
    if std::env::var("RECCY_DAEMON").as_deref() == Ok("1") {
        return result(daemon::run_replay());
    }
    let argv: Vec<String> = std::env::args().collect();
    match cli::parse(&argv) {
        Ok(Cmd::Help) => {
            print!("{}", cli::HELP);
            let _ = std::io::stdout().flush();
            0
        }
        Ok(Cmd::Version) => {
            println!("reccy {}", cli::VERSION);
            0
        }
        Err(e) => {
            eprintln!("reccy: error: {e}");
            2
        }
        Ok(Cmd::StartDaemon { foreground }) => result(daemon::start_background(foreground)),
        Ok(Cmd::JustRecord { window }) => result(daemon::run_manual(window)),
        Ok(Cmd::Set(items)) => apply_settings(items),
        Ok(Cmd::Status) => client(
            ipc::Req::Status,
            "not running — start it with `reccy`",
            false,
        ),
        Ok(Cmd::Save) => client(ipc::Req::Save, "not running — nothing to save", true),
        Ok(Cmd::Quit) => client(ipc::Req::Quit, "not running", true),
        Ok(Cmd::Stop) => stop_everything(),
        Ok(Cmd::Pause) => client(ipc::Req::Pause, "no reccy daemon running", true),
    }
}

fn result(r: Result<(), String>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("reccy: error: {e}");
            1
        }
    }
}

fn client(req: ipc::Req, not_running_hint: &str, quiet_ok: bool) -> i32 {
    match ipc::call(req) {
        Ok(payload) => {
            if !(quiet_ok && payload.is_empty()) {
                println!("{payload}");
            }
            0
        }
        Err(e) if e.not_running() => {
            eprintln!("reccy: {not_running_hint}");
            1
        }
        Err(e) => {
            eprintln!("reccy: error: {}", e.message());
            1
        }
    }
}

/// `reccy --stop` — stop a running manual recording and/or the background
/// daemon. Exits 0 when something was stopped, 1 otherwise.
fn stop_everything() -> i32 {
    let mut stopped_any = false;
    let mut code = 0;

    // 1) a foreground --just-record session (if any)
    if let Some(pid) = daemon::running_manual_pid() {
        daemon::stop_process(pid);
        let _ = std::fs::remove_file(daemon::manual_pid_path());
        println!("✔ stopped manual recording (pid {pid})");
        stopped_any = true;
    }

    // 2) the background instant-replay daemon (if any)
    match ipc::call(ipc::Req::Quit) {
        Ok(_) => {
            println!("✔ stopped background daemon");
            stopped_any = true;
        }
        Err(e) if !e.not_running() => {
            eprintln!("reccy: error: {}", e.message());
            code = 1;
        }
        Err(_) => {}
    }

    if stopped_any {
        code
    } else {
        eprintln!("reccy: nothing to stop");
        1
    }
}

fn apply_settings(items: Vec<Setting>) -> i32 {
    let mut cfg = config::load();
    for item in items {
        match item {
            Setting::Fps(v) => {
                cfg.fps = v;
                println!("✔ fps → {v}");
            }
            Setting::OutDir(d) => {
                let p = util::expand_path(&d);
                cfg.out_dir = p.clone();
                println!("✔ output directory → {}", util::display_path(&p));
            }
            Setting::Audio(b) => {
                cfg.audio = b;
                println!("✔ audio → {}", if b { "enabled" } else { "disabled" });
            }
            Setting::Res(r) => {
                let canonical = match config::check_resolution(&r) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("reccy: error: {e}");
                        return 1;
                    }
                };
                cfg.resolution = canonical.clone();
                println!("✔ resolution → {canonical}");
            }
            Setting::Buffer(s) => {
                cfg.buffer_secs = s;
                println!("✔ buffer → {}", util::fmt_duration(s));
            }
            Setting::Key(slot, combo) => {
                let canon = util::combo_to_string(combo);
                match slot {
                    KeySlot::Start => {
                        cfg.start_key = canon.clone();
                        println!("✔ start-key → {canon}   (manual mode)");
                    }
                    KeySlot::Stop => {
                        cfg.stop_key = canon.clone();
                        println!("✔ stop-key → {canon}   (manual mode)");
                    }
                    KeySlot::Pause => {
                        cfg.pause_key = canon.clone();
                        println!("✔ pause-key → {canon}   (manual mode)");
                    }
                    KeySlot::Save => {
                        cfg.save_key = canon.clone();
                        println!("✔ save-key → {canon}   (instant replay)");
                    }
                }
            }
            Setting::Encoder(e) => {
                cfg.encoder = e.clone();
                println!("✔ encoder → {e}");
            }
            Setting::Format(f) => {
                cfg.format = f.clone();
                println!("✔ format → {f}");
            }
        }
    }

    if let Err(e) = cfg.validate() {
        eprintln!("reccy: error: resulting configuration is invalid: {e}");
        return 1;
    }
    if let Err(e) = config::save(&cfg) {
        eprintln!("reccy: error: {e}");
        return 1;
    }
    println!("saved to {}", util::display_path(&config::config_path()));

    // live-apply to a running daemon where possible
    if daemon::running_pid().is_some() {
        match ipc::call(ipc::Req::Reload) {
            Ok(msg) => println!("↻ {msg}"),
            Err(e) if !e.not_running() => println!(
                "↻ note: could not apply live ({}) — settings saved; restart reccy to apply",
                e.message()
            ),
            Err(_) => {}
        }
    } else {
        println!("note: settings take effect next time reccy starts");
    }
    0
}

//! keys.rs — global hotkeys via raw evdev (/dev/input/event*).
//!
//! We passively *read* keyboard events (no grabs), tracking modifier state
//! across all keyboards, and fire an action when a configured combo is
//! pressed anywhere. Requires read access to input devices (`input` group).

use crate::util::Combo;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

static MODS: AtomicU8 = AtomicU8::new(0);

const EV_KEY: u16 = 0x01;

#[derive(Clone, Copy, Debug)]
pub enum KeyAction {
    Start,
    Stop,
    Pause,
    Save,
}

impl KeyAction {
    pub fn label(&self) -> &'static str {
        match self {
            KeyAction::Start => "start",
            KeyAction::Stop => "stop",
            KeyAction::Pause => "pause",
            KeyAction::Save => "save",
        }
    }
}

fn modifier_bit(code: u16) -> Option<u8> {
    Some(match code {
        29 | 97 => crate::util::MOD_CTRL,    // left/right ctrl
        42 | 54 => crate::util::MOD_SHIFT,   // left/right shift
        56 | 100 => crate::util::MOD_ALT,    // left/right alt
        125 | 126 => crate::util::MOD_SUPER, // left/right meta/super
        _ => return None,
    })
}

fn spawn_device_thread(file: File, map: Arc<HashMap<(u8, u16), KeyAction>>, tx: Sender<KeyAction>) {
    // blocking reads; detached threads die with the process
    std::thread::spawn(move || {
        let mut f = file;
        let mut buf = [0u8; 24 * 16]; // batch of struct input_event (24 B each on 64-bit)
        loop {
            match f.read(&mut buf) {
                Ok(0) => return, // device gone
                Ok(n) => {
                    for ev in buf[..n].chunks_exact(24) {
                        let ty = u16::from_le_bytes([ev[16], ev[17]]);
                        if ty != EV_KEY {
                            continue;
                        }
                        let code = u16::from_le_bytes([ev[18], ev[19]]);
                        let val = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
                        if let Some(bit) = modifier_bit(code) {
                            match val {
                                1 => {
                                    MODS.fetch_or(bit, Ordering::Relaxed);
                                }
                                0 => {
                                    MODS.fetch_and(!bit, Ordering::Relaxed);
                                }
                                _ => {} // 2 = repeat: ignore
                            }
                            continue;
                        }
                        if val != 1 {
                            continue; // only key-down fires
                        }
                        let cur = MODS.load(Ordering::Relaxed);
                        if let Some(action) = map.get(&(cur, code)) {
                            let _ = tx.send(*action);
                        }
                    }
                }
                Err(_) => return, // device unplugged / error
            }
        }
    });
}

/// Start listening. Returns a receiver of hotkey actions.
/// Errors when no keyboard device can be opened at all.
pub fn spawn_listener(bindings: Vec<(Combo, KeyAction)>) -> Result<Receiver<KeyAction>, String> {
    let mut map: HashMap<(u8, u16), KeyAction> = HashMap::new();
    for (c, a) in bindings {
        map.insert((c.mods, c.code), a);
    }
    let map = Arc::new(map);
    let (tx, rx) = channel();

    let dir =
        std::fs::read_dir("/dev/input").map_err(|e| format!("cannot list /dev/input: {e}"))?;

    let mut opened = 0usize;
    let mut denied = 0usize;
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("event") {
            continue;
        }
        let path = entry.path();
        match File::open(&path) {
            Ok(file) => {
                opened += 1;
                spawn_device_thread(file, Arc::clone(&map), tx.clone());
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
            Err(_) => {}
        }
    }

    if opened == 0 {
        return Err(format!(
            "cannot read any /dev/input/event* device ({denied} permission denied). \
             Add yourself to the `input` group:  sudo usermod -aG input $USER   then re-login."
        ));
    }
    if denied > 0 {
        eprintln!("reccy: note: {denied} input device(s) unreadable (permission denied); others are being watched");
    }
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_map() {
        assert_eq!(modifier_bit(29), Some(crate::util::MOD_CTRL));
        assert_eq!(modifier_bit(97), Some(crate::util::MOD_CTRL));
        assert_eq!(modifier_bit(42), Some(crate::util::MOD_SHIFT));
        assert_eq!(modifier_bit(126), Some(crate::util::MOD_SUPER));
        assert_eq!(modifier_bit(30), None); // 'a' is not a modifier
    }
}

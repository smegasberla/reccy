# Reccy

```
██████╗ ███████╗ ██████╗███████╗██╗   ██╗
██╔══██╗██╔════╝██╔════╝██╔════╝╚██╗ ██╔╝
██████╔╝█████╗  ██║     █████╗   ╚████╔╝
██╔══██╗██╔══╝  ██║     ██╔══╝    ╚██╔╝
██║  ██║███████╗╚██████╗███████╗   ██║
╚═╝  ╚═╝╚══════╝ ╚═════╝╚══════╝   ╚═╝
```

**ShadowPlay-style rolling screen recorder for POSIX (Linux).**

Reccy runs quietly in the background and keeps a rolling buffer of your last
minutes of screen activity. Press one key and the buffer is dumped to a clip —
no pre-planning, no missed moments. It also does classic manual recording
(`--just-record`) through the same screenshare picker your browser uses.

---

## Features

- 🎞️ **Instant Replay** — continuous rolling buffer from 10 s to 24 h, saved on hotkey
- 🖥️ **Manual mode** (`--just-record`) — pick monitor/window via the system portal dialog, record until you stop
- 🪟 **Window-only mode** (`--just-record --window`) — choose one window from a list and record just that area
- ⌨️ **Global hotkeys** — read directly from evdev, work in any app/game/compositor
- 🎛️ **Configurable everything** — fps (30–240), resolution (144 p → 4 K), audio on/off, encoder, container
- 🔌 **Multi-engine** — automatically picks the best backend for your session:
  | Session | Engine | Replay | Manual |
  |---|---|---|---|
  | Wayland | [`gpu-screen-recorder`](https://git.dec05eba.com/gpu-screen-recorder/) (GPU encoding) | ✅ native | ✅ portal picker |
  | Wayland (no gsr) | `wf-recorder` | ❌¹ | ✅ |
  | X11 | `ffmpeg` + `x11grab` (built-in segment ring buffer) | ✅ | ✅ |
  | Wayland (ffmpeg w/ pipewire) | `ffmpeg -f pipewire` | experimental | experimental |
- 📦 **Zero dependencies** — a single ~700 KB static Rust binary; all heavy lifting is delegated to the engines above

¹ wf-recorder cannot keep a rolling buffer; reccy tells you to install gpu-screen-recorder instead.

## Requirements

- Linux (X11 or Wayland session)
- One of: `gpu-screen-recorder` (recommended on Wayland), `wf-recorder`, or `ffmpeg`
  with `x11grab` (any distro build has it)
- For hotkeys: membership in the `input` group:

```bash
sudo usermod -aG input "$USER"   # then log out/in
reccy --status                   # will warn if hotkeys are unavailable
```

Without the `input` group everything still works — you just control reccy via
its CLI flags and signals instead of keys.

## Install

One-liner from a clone:

```bash
git clone https://github.com/smegasberla/reccy.git && cd reccy
./install.sh                    # builds (cargo) and installs
./install.sh --prefix ~/bin     # custom location
./install.sh --uninstall        # remove
```

or manually:

```bash
cargo build --release
sudo cp target/release/reccy /usr/local/bin/
```

## Quick start

```bash
# one-time setup
reccy --set-fps 120 --set-buffer 5m --encoder nvenc --set-res 1440p

# roll!
reccy                 # daemon starts in the background, always recording
... game/cliff/meeting happens ...
press Ctrl+Shift+F12  # → ~/Videos/Reccy/reccy_20250821_143012.mp4

reccy --status        # what is it doing?
reccy --save          # save a clip without the keyboard
reccy --quit          # done
```

Manual recording through the screenshare picker:

```bash
reccy --just-record
# → portal dialog opens: choose full screen / window / region
# → recording starts; stop with Ctrl+Shift+F10, pause with Ctrl+Shift+F11
```

Record only one window (you pick it from a numbered list):

```bash
reccy --just-record --window
# → visible windows are listed with their class/title
# → pick one; only that window's area is captured
# → stop with Ctrl+Shift+F10 (the window must stay in place)
```

## CLI reference

| Command | Description |
|---|---|
| `reccy` | start the instant-replay daemon in the background |
| `reccy --help` | help |
| `reccy --version` | version |
| `reccy --status` | live status block (see below) |
| `reccy --quit` | gracefully stop the background daemon |
| `reccy --stop` | stop whatever is running: a manual recording and/or the daemon |
| `reccy --just-record` | manual recording via the system share dialog² |
| `reccy --just-record --window` | pick one window from a list and record only its area⁵ |
| `reccy --set-fps <30–240>` | recording framerate *(default 60)* |
| `reccy --set-out-dir <dir>` | where clips are written *(default `~/Videos/Reccy`)* |
| `reccy --record-audio true\|false` | capture system audio *(default true)* |
| `reccy --set-res <res>` | `144p 240p 360p 480p 576p 720p 1080p 1440p 4k` \| `WxH` \| `native` |
| `reccy --set-buffer <time>` | replay window `10s – 24h`: `45s`, `10m`, `2h`, `1h30m`… *(default 60s)*³ |
| `reccy --set-start-key <combo>` | start hotkey — manual mode *(default ctrl+shift+f9)*⁴ |
| `reccy --set-stop-key <combo>` | stop hotkey — manual mode *(default ctrl+shift+f10)* |
| `reccy --set-pause-key <combo>` | pause/resume hotkey — manual mode *(default ctrl+shift+f11)* |
| `reccy --set-save-key <combo>` | dump replay buffer — replay mode *(default ctrl+shift+f12)* |
| `reccy --encoder <enc>` | `auto nvenc qsv vaapi amf x264` *(default auto)* |
| `reccy --format <fmt>` | `mp4 mkv mov webm avi flv ts` *(default mp4)* |

Extras beyond the spec:

| Command | Description |
|---|---|
| `reccy --save` | dump the replay buffer now (same as save key) |
| `reccy --pause` | pause/resume a running recording |
| `reccy --fg` | run the daemon in the foreground (debugging) |

Settings persist to **`~/.reccy/config.toml`** (plain TOML, safe to edit).
If the daemon is already running, setters apply live via its control socket.

² On X11 there's no portal dialog; reccy records the full screen with x11grab.
³ The buffer is ignored by `--just-record`.
⁴ In manual mode recording starts automatically after you pick a source, so the
start key is currently reserved (it exists in config for future use).
⁵ `--window` lists windows via `hyprctl` (Hyprland); elsewhere it falls back to
  the portal dialog. Capture uses the window's geometry at start, so keep the
  window in place while recording.

## Hotkey combos

Syntax: `mod+mod+key`, e.g. `ctrl+shift+s`, `alt+f9`, `super+p`, `ctrl+alt+kp1`.

- At least one of **ctrl / alt / super** is mandatory, so ordinary typing can
  never trigger reccy.
- Key names: letters/digits, `f1–f24`, `space enter tab esc backspace delete
  insert home end pageup pagedown up down left right print pause`, numpad
  (`kp0…kp9 kpenter kpplus kpminus kpasterisk kpslash kpdot`), punctuation.
- Hotkeys are *passively sniffed* from `/dev/input/event*` — they never
  interfere with games or other apps, and work identically on X11 and Wayland.

## Status output

```
$ reccy --status
Reccy
────────────────────────────
Status:        Recording
Mode:          Instant Replay
Engine:        gpu-screen-recorder
FPS:           60
Resolution:    native
Audio:         Enabled
Buffer:        1m
Encoder:       GPU (auto)
Format:        MP4
Output:        ~/Videos/Reccy
Hotkey:        Ctrl+Shift+F12  (save replay)
Uptime:        2s
Clips saved:   3
────────────────────────────
Stop daemon:  reccy --quit
```

## How it works

```
            ┌─────────────────────────── reccy daemon ───────────────────────────┐
 keys ─────▶│ evdev listener ─┐                                                  │
 signals ──▶│ SIGUSR1/2 …     ├─▶ core loop ─▶ Recorder (engine child process)    │
 CLI ───────│ unix socket ◀───┘       │             │                             │
            └─────────────────────────┼─────────────┼─────────────────────────────┘
                                 config.toml     ▼
                                    gpu-screen-recorder  –or–  ffmpeg/x11grab
                                                            └─ segments ─▶ concat ─▶ clip
```

- **Wayland + GSR**: reccy drives `gpu-screen-recorder -r <buffer>`, which keeps
  the replay buffer in GPU/RAM; saving = `SIGUSR1`. Manual mode uses
  `-w portal`, which pops the xdg-desktop-portal screenshare dialog.
  `--just-record --window` instead lists the compositor's windows
  (`hyprctl clients`) and records the chosen window's geometry with
  `-w region -region WxH+X+Y`.
- **X11 + ffmpeg**: reccy implements the rolling buffer itself — ffmpeg writes
  1–10 s matroska segments to a tmpfs scratch dir; saving concat-remuxes the
  window (`-c copy`, so it's near-instant and lossless) into your chosen
  container. Clip length is accurate to ±1 segment.
- **Pause** freezes the engine process (`SIGSTOP`, or GSR's own pause), so the
  paused time is skipped rather than recorded as a frozen frame.

## Files

| Path | Purpose |
|---|---|
| `~/.reccy/config.toml` | configuration |
| `~/.reccy/reccy.pid` | daemon pidfile |
| `~/.reccy/reccy.log` | engine/daemon log (auto-truncated at 10 MB) |
| `$XDG_RUNTIME_DIR/reccy.sock` | control socket (`--status/--save/--quit/--pause`) |
| `$XDG_RUNTIME_DIR/reccy-capture/` | ffmpeg-engine segment scratch space |

Signals understood by the daemon: `SIGINT/SIGTERM` quit · `SIGUSR1` save clip ·
`SIGUSR2` pause/resume.

## Troubleshooting

**Hotkeys do nothing** → join the `input` group (above); `reccy --status` shows
whether they're available.

**"no Wayland capture backend found"** → install gpu-screen-recorder:
`pacman -S gpu-screen-recorder` (Arch) or grab it from
[its repo](https://git.dec05eba.com/gpu-screen-recorder/).

**NVENC fails on ffmpeg/X11 path** → your ffmpeg lacks NVENC or the NVIDIA
driver isn't loaded; reccy warns and falls back to x264, or pick
`--encoder vaapi/qsv/amf`.

**Portal picker never appears** (`--just-record` on Wayland) → make sure
`xdg-desktop-portal` and your desktop's portal backend (e.g.
`xdg-desktop-portal-hyprland`) are installed and running.

**Clips have wrong size** → `--set-res` scales to exactly that preset; use
`native` for untouched quality. VAAPI scaling is not supported yet (native only).

## Limitations / roadmap

- Instant-replay clips are trimmed at segment granularity (≤10 s slack at the tail/head)
- `--window` captures the window's position at start: moving or resizing it mid-recording
  shifts what you get until you stop
- No per-application audio capture yet (system output only)
- No microphone mixing yet
- ffmpeg/pipewire backend is experimental; prefer gpu-screen-recorder on Wayland
- macOS/BSD untested (POSIX-only by design)

## License

MIT — do whatever you want, no warranty.

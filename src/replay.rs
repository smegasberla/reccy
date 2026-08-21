//! replay.rs — rolling-buffer segment management for the ffmpeg/x11grab engine.

use crate::config::Config;
use crate::recorder::Recorder;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Segment length for the rolling buffer: short enough for precise clips,
/// long enough not to spam the filesystem.
pub fn segment_secs(buffer_secs: u64) -> u64 {
    (buffer_secs / 30).clamp(1, 10)
}

pub struct SegState {
    pub t0: Instant,
    pub seg_secs: u64,
    pub dir: PathBuf,
}

/// Capture scratch dir (segments + concat lists live here).
pub fn tmp_capture_dir() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    base.join("reccy-capture")
}

/// Wipe leftover capture artifacts from previous runs.
pub fn reset_tmp_dir() -> Result<PathBuf, String> {
    let dir = tmp_capture_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Pure window math: given elapsed seconds, buffer size and segment length,
/// return (first_segment_id, current_segment_id).
pub fn window_bounds(elapsed: f64, buffer: f64, seg: f64) -> (u64, u64) {
    let win_start = (elapsed - buffer.min(elapsed)).max(0.0);
    let k_first = (win_start / seg).floor() as u64;
    let k_cur = (elapsed / seg).floor() as u64;
    (k_first, k_cur.max(k_first))
}

fn ffconcat_escape(p: &Path) -> String {
    p.to_string_lossy().replace('\'', "'\\''")
}

/// Save the last `cfg.buffer_secs` seconds by concat-remuxing segments.
/// Returns the written clip path.
pub fn save_ffmpeg_replay(rec: &Recorder, cfg: &Config) -> Result<PathBuf, String> {
    let seg = rec.seg.as_ref().ok_or("no replay state")?;
    let elapsed = seg.t0.elapsed().as_secs_f64();
    if elapsed < 1.0 {
        return Err("replay buffer is still filling up".into());
    }
    let s = seg.seg_secs as f64;
    let (k_first, k_cur) = window_bounds(elapsed, cfg.buffer_secs as f64, s);

    // gather segment files; snapshot the in-progress tail so we include "up to now"
    let mut entries: Vec<(PathBuf, Option<f64>)> = Vec::new();
    for k in k_first..=k_cur {
        let p = seg.dir.join(format!("seg_{k:06}.mkv"));
        if k == k_cur {
            let snap = seg.dir.join(format!("snap_{k:06}.mkv"));
            if std::fs::copy(&p, &snap).is_ok()
                && snap.metadata().map(|m| m.len() > 0).unwrap_or(false)
            {
                entries.push((snap, None)); // duration unknown → read to EOF
            }
        } else if p.exists() {
            entries.push((p, Some(s)));
        }
    }
    if entries.is_empty() {
        return Err("replay buffer has no data yet".into());
    }

    // write ffconcat list
    let list_path = seg.dir.join("save.ffcat");
    let mut list = String::from("ffconcat version 1.0\n");
    for (path, dur) in &entries {
        list.push_str(&format!("file '{}'\n", ffconcat_escape(path)));
        if let Some(d) = dur {
            list.push_str(&format!("duration {d:.3}\n"));
        }
    }
    std::fs::write(&list_path, &list).map_err(|e| format!("cannot write concat list: {e}"))?;

    // output name
    crate::util::ensure_dir(&cfg.out_dir)?;
    let ext = cfg.format.as_str();
    let mut out = cfg
        .out_dir
        .join(format!("reccy_{}.{}", crate::util::now_stamp(), ext));
    out = crate::util::unique_path(&out);
    let part = out.with_extension("part");

    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ])
    .arg(&list_path)
    .args(["-map", "0", "-c", "copy"])
    .args(["-t", &format!("{:.3}", cfg.buffer_secs as f64 + 0.5)]);

    // explicit muxer: the .part temp suffix hides the real container
    let muxer = match ext {
        "mp4" => "mp4",
        "mov" => "mov",
        "mkv" => "matroska",
        "webm" => "webm",
        "avi" => "avi",
        "flv" => "flv",
        _ => "mpegts",
    };
    cmd.args(["-f", muxer]);

    match ext {
        "mp4" | "mov" => cmd.args(["-movflags", "+faststart"]),
        _ => &mut cmd,
    };

    cmd.arg(&part);
    let st = cmd
        .status()
        .map_err(|e| format!("cannot run ffmpeg: {e}"))?;
    let _ = std::fs::remove_file(&list_path);
    for (path, _) in &entries {
        if path
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("snap_"))
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(path);
        }
    }
    if !st.success() || !part.exists() {
        let _ = std::fs::remove_file(&part);
        return Err("ffmpeg failed while saving replay clip (see log)".into());
    }
    std::fs::rename(&part, &out).map_err(|e| format!("cannot finalize clip: {e}"))?;
    Ok(out)
}

/// Drop segments that have fallen out of the replay window.
pub fn cleanup_segments(seg: &SegState, buffer_secs: u64) {
    let elapsed = seg.t0.elapsed().as_secs();
    let keep_from =
        elapsed.saturating_sub(buffer_secs.saturating_add(seg.seg_secs * 4)) / seg.seg_secs;
    if let Ok(rd) = std::fs::read_dir(&seg.dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(idstr) = name
                .strip_prefix("seg_")
                .and_then(|s| s.strip_suffix(".mkv"))
            {
                if let Ok(id) = idstr.parse::<u64>() {
                    if id < keep_from {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            } else if name.starts_with("snap_") {
                // stale snapshots older than 5 minutes
                if let Ok(md) = e.metadata() {
                    if let Ok(age) = md
                        .modified()
                        .map(|t| t.elapsed().map(|d| d.as_secs()).unwrap_or(0))
                    {
                        if age > 300 {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_math() {
        // 60s buffer, 2s segments, 100s elapsed → window covers [40..100]
        let (a, b) = window_bounds(100.0, 60.0, 2.0);
        assert_eq!((a, b), (20, 50));
        // elapsed smaller than buffer → everything
        let (a, b) = window_bounds(30.0, 60.0, 2.0);
        assert_eq!((a, b), (0, 15));
        // tiny elapsed
        let (a, b) = window_bounds(0.5, 60.0, 2.0);
        assert_eq!((a, b), (0, 0));
        // odd boundary: elapsed 61.9, buffer 60 → start at ~1.9 → seg 0
        let (a, b) = window_bounds(61.9, 60.0, 2.0);
        assert_eq!(a, 0);
        assert!(b >= a);
    }

    #[test]
    fn seg_lengths() {
        assert_eq!(segment_secs(10), 1);
        assert_eq!(segment_secs(60), 2);
        assert_eq!(segment_secs(3600), 10);
        assert_eq!(segment_secs(86_400), 10);
    }
}

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use gif::{Encoder as GifEncoder, Frame as GifFrame, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::ImageEncoder;
use pxpaste_core::annotation::{AnnotationKind, AnnotationObject, RgbaColor};
use pxpaste_core::compositor::composite_with_annotations;
use pxpaste_core::document::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::{MediaError, MediaResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputOverlayEvent {
    KeyPress {
        timestamp_ms: u64,
        label: String,
        is_shortcut: bool,
    },
    MouseClick {
        timestamp_ms: u64,
        /// Relative coordinates `[0.0..=1.0]` inside the recording region.
        rel_x: f64,
        rel_y: f64,
        button: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InputOverlayConfig {
    pub show_keys: bool,
    pub shortcuts_only: bool,
    pub show_clicks: bool,
    pub paused: bool,
}

/// M6 #9: Up to two camera Picture-in-Picture overlay configurations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraPipConfig {
    pub device_id: String,
    pub enabled: bool,
    pub x_frac: f64,
    pub y_frac: f64,
    pub width_frac: f64,
    pub circular_crop: bool,
    pub rotation_deg: u16,
    pub mirror_x: bool,
}

#[derive(Debug, Clone)]
pub struct RecordedFrame {
    pub timestamp_ms: u64,
    pub image: RgbaImage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingSegmentManifest {
    pub session_id: String,
    #[serde(skip)]
    pub recorded_at: Option<std::time::SystemTime>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frame_files: Vec<(u64, String)>,
    pub audio_wav: Option<String>,
    pub input_events: Vec<InputOverlayEvent>,
    pub completed: bool,
}

/// Persists recording frames incrementally as crash-safe segments on disk so interrupted
/// recordings can be recovered cleanly after a crash or power loss (M5 acceptance).
pub struct RecordingSegmentStore {
    session_dir: PathBuf,
    manifest: RecordingSegmentManifest,
    max_frames: usize,
}

impl RecordingSegmentStore {
    pub fn create(
        base_dir: &Path,
        session_id: String,
        width: u32,
        height: u32,
        fps: u32,
        max_frames: usize,
    ) -> MediaResult<Self> {
        let session_dir = base_dir.join(&session_id);
        fs::create_dir_all(base_dir)?;
        fs::create_dir(&session_dir)?;
        let manifest = RecordingSegmentManifest {
            session_id,
            recorded_at: None,
            width,
            height,
            fps: fps.max(1),
            frame_files: Vec::new(),
            audio_wav: None,
            input_events: Vec::new(),
            completed: false,
        };
        let store = Self {
            session_dir,
            manifest,
            max_frames: max_frames.max(1),
        };
        store.flush_manifest()?;
        Ok(store)
    }

    pub fn push_frame(&mut self, timestamp_ms: u64, img: &RgbaImage) -> MediaResult<bool> {
        if self.manifest.frame_files.len() >= self.max_frames {
            return Ok(false);
        }
        let name = Self::write_png(&self.session_dir, self.manifest.frame_files.len(), img)?;
        self.commit_frame(timestamp_ms, name)?;
        Ok(true)
    }

    fn write_png(dir: &Path, idx: usize, img: &RgbaImage) -> MediaResult<String> {
        let file_name = format!("frame_{idx:06}.png");
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        let file = File::create(dir.join(&file_name))?;
        let mut writer = std::io::BufWriter::new(file);
        PngEncoder::new_with_quality(&mut writer, CompressionType::Fast, FilterType::Sub)
            .write_image(
                &img.pixels,
                img.width,
                img.height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        writer.flush()?;
        Ok(file_name)
    }

    fn commit_frame(&mut self, timestamp_ms: u64, file_name: String) -> MediaResult<()> {
        let idx = self.manifest.frame_files.len();
        self.manifest.frame_files.push((timestamp_ms, file_name));
        if idx.is_multiple_of(10) {
            self.flush_manifest()?;
        }
        Ok(())
    }

    /// Overlap capture and PNG writes. Each worker owns at most one pending frame.
    /// Publish completed files in capture order, including the tail on normal stop.
    pub fn write_stream(
        &mut self,
        frames: impl Iterator<Item = (u64, RgbaImage)>,
    ) -> MediaResult<()> {
        use std::sync::mpsc;
        let first = self.manifest.frame_files.len();
        let count = std::thread::available_parallelism().map_or(1, |n| n.get().min(2));
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..count {
                let (tx, rx) = mpsc::sync_channel::<(usize, u64, RgbaImage)>(1);
                let (done, results) = mpsc::channel();
                let dir = self.session_dir.clone();
                scope.spawn(move || {
                    for (idx, ts, img) in rx {
                        let result = Self::write_png(&dir, idx, &img);
                        if done.send((ts, result)).is_err() {
                            break;
                        }
                    }
                });
                workers.push((tx, results));
            }
            let mut submitted = 0;
            let mut completed = 0;
            let remaining = self.max_frames - first;
            let mut finish = |slot: usize| -> MediaResult<()> {
                let (ts, result) = workers[slot]
                    .1
                    .recv()
                    .map_err(|e| MediaError::Encode(e.to_string()))?;
                self.commit_frame(ts, result?)
            };
            for (ts, img) in frames.take(remaining) {
                let slot = submitted % count;
                if submitted >= count {
                    finish(slot)?;
                    completed += 1;
                }
                workers[slot]
                    .0
                    .send((first + submitted, ts, img))
                    .map_err(|e| MediaError::Encode(e.to_string()))?;
                submitted += 1;
            }
            for i in completed..submitted {
                finish(i % count)?;
            }
            Ok(())
        })
    }

    pub fn set_audio_wav(&mut self, wav_file_name: String) -> MediaResult<()> {
        self.manifest.audio_wav = Some(wav_file_name);
        self.flush_manifest()
    }

    pub fn add_input_event(&mut self, ev: InputOverlayEvent) {
        self.manifest.input_events.push(ev);
    }

    pub fn mark_completed(&mut self) -> MediaResult<()> {
        self.manifest.completed = true;
        self.flush_manifest()
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn manifest(&self) -> &RecordingSegmentManifest {
        &self.manifest
    }

    fn flush_manifest(&self) -> MediaResult<()> {
        let json =
            serde_json::to_vec(&self.manifest).map_err(|e| MediaError::Encode(e.to_string()))?;
        let tmp = self.session_dir.join("manifest.json.tmp");
        let dst = self.session_dir.join("manifest.json");
        fs::write(&tmp, json)?;
        fs::rename(tmp, dst)?;
        Ok(())
    }

    /// Scans `base_dir` for recoverable recording sessions (including interrupted ones).
    pub fn discover_sessions(base_dir: &Path) -> Vec<RecordingSegmentManifest> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(base_dir) else {
            return out;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ty| ty.is_dir()) {
                continue;
            }
            let manifest_path = entry.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(manifest_path) {
                if let Ok(mut m) = serde_json::from_str::<RecordingSegmentManifest>(&raw) {
                    if !m.frame_files.is_empty()
                        && entry.file_name() == std::ffi::OsStr::new(&m.session_id)
                        && m.frame_files
                            .iter()
                            .enumerate()
                            .all(|(i, (_, file))| *file == format!("frame_{i:06}.png"))
                        && m.audio_wav
                            .as_deref()
                            .is_none_or(|name| name == "audio.wav")
                    {
                        m.recorded_at = entry
                            .metadata()
                            .and_then(|v| v.created())
                            .or_else(|_| {
                                entry.path().join("frame_000000.png").metadata()?.modified()
                            })
                            .ok();
                        out.push(m);
                    }
                }
            }
        }
        out.sort_by_key(|m| std::cmp::Reverse(m.recorded_at));
        out
    }

    pub fn delete_session(base: &Path, id: &str) -> MediaResult<()> {
        if !id.starts_with("rec-")
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || !Self::discover_sessions(base)
                .iter()
                .any(|m| m.session_id == id)
        {
            return Err(MediaError::Decode("Unknown recording".into()));
        }
        let dir = base.join(id);
        if dir.canonicalize()? != base.canonicalize()?.join(id) {
            return Err(MediaError::Decode("Invalid recording directory".into()));
        }
        // Only remove generated segments. Never recurse into user-provided directories.
        let mut files = Vec::new();
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name == "manifest.json" {
                continue;
            }
            let frame = name
                .strip_prefix("frame_")
                .and_then(|s| s.strip_suffix(".png"))
                .is_some_and(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_digit()));
            if !item.file_type()?.is_file()
                || !(frame || name == "audio.wav" || name == "manifest.json.tmp")
            {
                return Err(MediaError::Decode(
                    "Unexpected files in recording folder".into(),
                ));
            }
            files.push(item.path());
        }
        for file in files {
            fs::remove_file(file)?;
        }
        fs::remove_file(dir.join("manifest.json"))?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    pub fn load_frames(
        base_dir: &Path,
        manifest: &RecordingSegmentManifest,
    ) -> MediaResult<Vec<RecordedFrame>> {
        let dir = base_dir.join(&manifest.session_id);
        let mut frames = Vec::with_capacity(manifest.frame_files.len());
        for (ts, fname) in &manifest.frame_files {
            let bytes = fs::read(dir.join(fname))?;
            let img = RgbaImage::from_png_bytes(&bytes).map_err(MediaError::Decode)?;
            frames.push(RecordedFrame {
                timestamp_ms: *ts,
                image: img,
            });
        }
        Ok(frames)
    }
}

/// Filters frames by an optional inclusive `[start_ms, end_ms]` trim range (M6 #5).
pub fn filter_trimmed_frames<'a>(
    frames: &'a [RecordedFrame],
    trim: Option<&TrimRange>,
) -> Vec<&'a RecordedFrame> {
    select_range(frames, trim, |f| f.timestamp_ms)
}

fn select_range<'a, T>(
    frames: &'a [T],
    trim: Option<&TrimRange>,
    timestamp: impl Fn(&T) -> u64,
) -> Vec<&'a T> {
    let Some(range) = trim else {
        return frames.iter().collect();
    };
    let start = range.start_ms.min(range.end_ms);
    let end = range.start_ms.max(range.end_ms);
    let filtered: Vec<&T> = frames
        .iter()
        .filter(|f| (start..=end).contains(&timestamp(f)))
        .collect();
    if filtered.is_empty() && !frames.is_empty() {
        vec![&frames[0]]
    } else {
        filtered
    }
}

/// M6 #8 & #9: Composites mouse click ripples, keystroke HUD badge, and up to two camera PiP
/// layers onto a single recording frame at `timestamp_ms`.
pub fn composite_recording_overlays(
    base: &RgbaImage,
    timestamp_ms: u64,
    input_events: &[InputOverlayEvent],
    input_cfg: &InputOverlayConfig,
    camera_layers: &[(&CameraPipConfig, &RgbaImage)],
) -> RgbaImage {
    let mut canvas = base.clone();

    // 1. Camera Picture-in-Picture layers (up to 2 cameras)
    for (cfg, cam_img) in camera_layers.iter().take(2) {
        if !cfg.enabled || cam_img.width == 0 || cam_img.height == 0 {
            continue;
        }
        blit_camera_pip(&mut canvas, cam_img, cfg);
    }

    if input_cfg.paused {
        return canvas;
    }

    // 2. Key/Mouse overlay objects rendered via shared Rust compositor
    let mut overlays: Vec<AnnotationObject> = Vec::new();
    let mut active_key_label: Option<String> = None;

    for ev in input_events {
        match ev {
            InputOverlayEvent::MouseClick {
                timestamp_ms: ev_ts,
                rel_x,
                rel_y,
                button,
            } if input_cfg.show_clicks => {
                if timestamp_ms >= *ev_ts && timestamp_ms - *ev_ts <= 420 {
                    let progress = (timestamp_ms - *ev_ts) as f64 / 420.0;
                    let radius = 10.0 + progress * 24.0;
                    let alpha = 1.0 - progress;
                    let cx = rel_x.clamp(0.0, 1.0) * canvas.width as f64;
                    let cy = rel_y.clamp(0.0, 1.0) * canvas.height as f64;
                    let color = if button.eq_ignore_ascii_case("right") {
                        RgbaColor::rgb(245, 158, 11)
                    } else {
                        RgbaColor::rgb(56, 189, 248)
                    };
                    overlays.push(AnnotationObject::new(
                        color,
                        3.0,
                        alpha,
                        AnnotationKind::Ellipse {
                            x: cx - radius,
                            y: cy - radius,
                            width: radius * 2.0,
                            height: radius * 2.0,
                            filled: false,
                        },
                    ));
                }
            }
            InputOverlayEvent::KeyPress {
                timestamp_ms: ev_ts,
                label,
                is_shortcut,
            } if input_cfg.show_keys => {
                if input_cfg.shortcuts_only && !is_shortcut {
                    continue;
                }
                if timestamp_ms >= *ev_ts && timestamp_ms - *ev_ts <= 1100 {
                    active_key_label = Some(label.clone());
                }
            }
            _ => {}
        }
    }

    if let Some(label) = active_key_label {
        let max_w = (canvas.width as f64 - 8.0).max(24.0);
        let raw_w = ((label.chars().count() as f64 * 12.0) + 28.0).max(72.0);
        let box_w = raw_w.min(max_w);
        let box_h = 34.0f64.min((canvas.height as f64 - 8.0).max(16.0));
        let bx = (canvas.width as f64 - box_w) * 0.5;
        let by = (canvas.height as f64 - box_h - 16.0).max(8.0);
        overlays.push(AnnotationObject::new(
            RgbaColor::new(15, 23, 42, 220),
            1.0,
            1.0,
            AnnotationKind::Rect {
                x: bx,
                y: by,
                width: box_w,
                height: box_h,
                filled: true,
            },
        ));
        overlays.push(AnnotationObject::new(
            RgbaColor::rgb(248, 250, 252),
            1.0,
            1.0,
            AnnotationKind::Text {
                x: bx + 12.0,
                y: by + 6.0,
                content: label,
                font_size: 18.0,
            },
        ));
    }

    if overlays.is_empty() {
        canvas
    } else {
        composite_with_annotations(&canvas, &overlays)
    }
}

fn blit_camera_pip(canvas: &mut RgbaImage, cam: &RgbaImage, cfg: &CameraPipConfig) {
    let dst_w = (canvas.width as f64 * cfg.width_frac.clamp(0.08, 0.5))
        .round()
        .max(24.0) as u32;
    let aspect = cam.height as f64 / cam.width.max(1) as f64;
    let dst_h = if cfg.circular_crop {
        dst_w
    } else {
        (dst_w as f64 * aspect).round().max(24.0) as u32
    };
    let dst_x = (canvas.width as f64 * cfg.x_frac.clamp(0.0, 0.95)).round() as u32;
    let dst_y = (canvas.height as f64 * cfg.y_frac.clamp(0.0, 0.95)).round() as u32;

    let r = dst_w as f64 * 0.5;
    let cx = dst_w as f64 * 0.5;
    let cy = dst_h as f64 * 0.5;

    for py in 0..dst_h {
        let out_y = dst_y + py;
        if out_y >= canvas.height {
            break;
        }
        for px in 0..dst_w {
            let out_x = dst_x + px;
            if out_x >= canvas.width {
                break;
            }
            if cfg.circular_crop {
                let dist = ((px as f64 + 0.5 - cx).powi(2) + (py as f64 + 0.5 - cy).powi(2)).sqrt();
                if dist > r {
                    continue;
                }
                if dist > r - 2.0 {
                    canvas.set_pixel(out_x, out_y, [255, 255, 255, 255]);
                    continue;
                }
            }
            let mut u = (px as f64 + 0.5) / dst_w as f64;
            let v = (py as f64 + 0.5) / dst_h as f64;
            if cfg.mirror_x {
                u = 1.0 - u;
            }
            let (ru, rv) = match cfg.rotation_deg % 360 {
                90 => (v, 1.0 - u),
                180 => (1.0 - u, 1.0 - v),
                270 => (1.0 - v, u),
                _ => (u, v),
            };
            let sx = (ru * cam.width as f64)
                .floor()
                .clamp(0.0, (cam.width - 1) as f64) as u32;
            let sy = (rv * cam.height as f64)
                .floor()
                .clamp(0.0, (cam.height - 1) as f64) as u32;
            if let Some(p) = cam.get_pixel(sx, sy) {
                canvas.set_pixel(out_x, out_y, p);
            }
        }
    }
}

// Keep only timing metadata in memory. The loader is replayable for the MP4 fallback.
struct ExportFrames<'a> {
    times: Vec<u64>,
    width: u32,
    height: u32,
    load: &'a dyn Fn(usize) -> MediaResult<RgbaImage>,
}

impl ExportFrames<'_> {
    fn image(&self, i: usize) -> MediaResult<RgbaImage> {
        let image = (self.load)(i)?;
        if image.width != self.width
            || image.height != self.height
            || image.width == 0
            || image.height == 0
            || (image.width as usize)
                .checked_mul(image.height as usize)
                .and_then(|n| n.checked_mul(4))
                != Some(image.pixels.len())
        {
            return Err(MediaError::Decode("invalid frame dimensions".into()));
        }
        Ok(image)
    }

    fn delay(&self, i: usize) -> u64 {
        self.times[i + 1]
            .saturating_sub(self.times[i])
            .clamp(20, 2000)
    }
}

pub fn export_segments(
    base: &Path,
    manifest: &RecordingSegmentManifest,
    format: &str,
    trim: Option<&TrimRange>,
    audio: Option<&Path>,
    out: &Path,
    overlays: Option<(&[InputOverlayEvent], &InputOverlayConfig)>,
) -> MediaResult<usize> {
    let selected = select_range(&manifest.frame_files, trim, |entry| entry.0);
    if selected.is_empty() {
        return Err(MediaError::Encode("no frames to export".into()));
    }
    let dir = base.join(&manifest.session_id);
    let frames = ExportFrames {
        times: selected.iter().map(|entry| entry.0).collect(),
        width: manifest.width,
        height: manifest.height,
        load: &|i| {
            let (ts, file) = selected[i];
            let image = RgbaImage::from_png_bytes(&fs::read(dir.join(file))?)
                .map_err(MediaError::Decode)?;
            Ok(match overlays {
                Some((events, cfg)) => composite_recording_overlays(&image, *ts, events, cfg, &[]),
                None => image,
            })
        },
    };
    // A late decode failure must not replace an existing export with a partial file.
    let tmp = out.with_file_name(format!(".pxpaste-{}.tmp", uuid::Uuid::new_v4()));
    let result = match format.to_ascii_lowercase().as_str() {
        "gif" => write_gif(&frames, &tmp),
        "webp" => write_webp(&frames, &tmp),
        "mp4" => write_mp4(&frames, audio, &tmp),
        other => {
            return Err(MediaError::Encode(format!(
                "unsupported recording export format: {other}"
            )))
        }
    }
    .and_then(|size| {
        fs::rename(&tmp, out)?;
        Ok(size)
    });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn with_memory_frames(
    frames: &[RecordedFrame],
    trim: Option<&TrimRange>,
    write: impl FnOnce(&ExportFrames<'_>) -> MediaResult<usize>,
) -> MediaResult<usize> {
    let selected = filter_trimmed_frames(frames, trim);
    let first = selected
        .first()
        .ok_or_else(|| MediaError::Encode("no frames to export".into()))?;
    write(&ExportFrames {
        width: first.image.width,
        height: first.image.height,
        times: selected.iter().map(|f| f.timestamp_ms).collect(),
        load: &|i| Ok(selected[i].image.clone()),
    })
}

/// M5: Pure-Rust animated GIF exporter with recalculated trimmed frame delays.
pub fn export_recording_gif(
    frames: &[RecordedFrame],
    trim: Option<&TrimRange>,
    out_path: &Path,
) -> MediaResult<usize> {
    with_memory_frames(frames, trim, |source| write_gif(source, out_path))
}

fn write_gif(frames: &ExportFrames<'_>, out_path: &Path) -> MediaResult<usize> {
    let width = frames.width as u16;
    let height = frames.height as u16;
    let mut file = File::create(out_path)?;
    {
        let mut encoder = GifEncoder::new(&mut file, width, height, &[])
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|e| MediaError::Encode(e.to_string()))?;

        for i in 0..frames.times.len() {
            let dt_ms = if i + 1 < frames.times.len() {
                frames.delay(i)
            } else if i > 0 {
                frames.delay(i - 1)
            } else {
                100
            };
            let mut rgba = frames.image(i)?.pixels;
            let mut gif_frame = GifFrame::from_rgba_speed(width, height, &mut rgba, 10);
            gif_frame.delay = ((dt_ms as f64 / 10.0).round() as u16).max(2);
            encoder
                .write_frame(&gif_frame)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
        }
    }
    Ok(fs::metadata(out_path)?.len() as usize)
}

/// M5: Pure-Rust Animated WebP exporter constructing a valid RIFF WEBP `VP8X` + `ANIM` + `ANMF`
/// container using lossless `VP8L` frame payloads.
pub fn export_recording_webp(
    frames: &[RecordedFrame],
    trim: Option<&TrimRange>,
    out_path: &Path,
) -> MediaResult<usize> {
    with_memory_frames(frames, trim, |source| write_webp(source, out_path))
}

fn write_webp(frames: &ExportFrames<'_>, out_path: &Path) -> MediaResult<usize> {
    let w = frames.width;
    let h = frames.height;
    if w == 0 || h == 0 {
        return Err(MediaError::Encode("invalid WebP dimensions".into()));
    }
    let mut out = File::create(out_path)?;
    out.write_all(b"RIFF\0\0\0\0WEBP")?;
    let mut body = Vec::new();
    // VP8X chunk (10 bytes): flags bit 1 = Animation (0x02), bit 4 = Alpha (0x10)
    let mut vp8x = [0u8; 10];
    vp8x[0] = 0x12;
    write_u24_le(&mut vp8x[4..7], w - 1);
    write_u24_le(&mut vp8x[7..10], h - 1);
    push_riff_chunk(&mut body, b"VP8X", &vp8x);

    // ANIM chunk (6 bytes): bg_color BGRA (0) + loop_count (0 = infinite)
    push_riff_chunk(&mut body, b"ANIM", &[0, 0, 0, 0, 0, 0]);

    out.write_all(&body)?;
    for i in 0..frames.times.len() {
        let dt_ms = if i + 1 < frames.times.len() {
            frames.delay(i) as u32
        } else {
            66
        };
        let mut webp_bytes = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp_bytes)
            .write_image(
                &frames.image(i)?.pixels,
                w,
                h,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        let vp8_chunk = if webp_bytes.len() > 12 {
            &webp_bytes[12..]
        } else {
            return Err(MediaError::Encode("encoded WebP frame too small".into()));
        };

        // ANMF header (16 bytes) + inner VP8L/VP8 chunk
        let mut anmf = Vec::with_capacity(16 + vp8_chunk.len());
        let mut hdr = [0u8; 16];
        write_u24_le(&mut hdr[6..9], w - 1);
        write_u24_le(&mut hdr[9..12], h - 1);
        write_u24_le(&mut hdr[12..15], dt_ms);
        hdr[15] = 0x02; // Do not blend, replace
        anmf.extend_from_slice(&hdr);
        anmf.extend_from_slice(vp8_chunk);
        body.clear();
        push_riff_chunk(&mut body, b"ANMF", &anmf);
        out.write_all(&body)?;
    }
    let size = out.stream_position()?;
    let riff_size = u32::try_from(size - 8)
        .map_err(|_| MediaError::Encode("WebP exceeds RIFF limit".into()))?;
    out.seek(SeekFrom::Start(4))?;
    out.write_all(&riff_size.to_le_bytes())?;
    out.sync_all()?;
    Ok(size as usize)
}

/// M5: Exports trimmed recording (+ optional audio WAV) to MP4.
/// Uses `ffmpeg` (H.264/AAC yuv420p) when installed on PATH for universal hardware playback,
/// falling back to a self-contained pure-Rust Motion-JPEG AVI/MP4 container when ffmpeg is absent.
pub fn export_recording_mp4(
    frames: &[RecordedFrame],
    trim: Option<&TrimRange>,
    audio_wav: Option<&Path>,
    out_path: &Path,
) -> MediaResult<usize> {
    with_memory_frames(frames, trim, |source| {
        write_mp4(source, audio_wav, out_path)
    })
}

fn write_mp4(
    frames: &ExportFrames<'_>,
    audio_wav: Option<&Path>,
    out_path: &Path,
) -> MediaResult<usize> {
    let selected = &frames.times;
    let avg_fps = if selected.len() >= 2 {
        let dur_ms = selected.last().unwrap().saturating_sub(selected[0]).max(1);
        (((selected.len() - 1) as f64 * 1000.0) / dur_ms as f64)
            .round()
            .clamp(5.0, 60.0) as u32
    } else {
        15
    };

    // Try system ffmpeg first for H.264 + AAC MP4
    if let Ok(written) = try_ffmpeg_mp4(frames, avg_fps, audio_wav, out_path) {
        return Ok(written);
    }

    // Pure-Rust fallback: write a valid self-contained MJPEG-in-ISO-BMFF container so export never fails offline
    write_mjpeg_mp4_fallback(frames, avg_fps, out_path)
}

fn try_ffmpeg_mp4(
    frames: &ExportFrames<'_>,
    fps: u32,
    audio_wav: Option<&Path>,
    out_path: &Path,
) -> MediaResult<usize> {
    let mut cmd = Command::new("ffmpeg");
    cmd.stdin(std::process::Stdio::piped()).args([
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgba",
        "-video_size",
        &format!("{}x{}", frames.width, frames.height),
        "-framerate",
        &fps.to_string(),
        "-i",
        "pipe:0",
    ]);
    if let Some(wav) = audio_wav {
        if wav.exists() {
            cmd.args(["-i"]).arg(wav).args(["-c:a", "aac", "-shortest"]);
        }
    }
    cmd.args([
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ])
    .arg(out_path);
    let mut child = cmd.spawn()?;
    let mut input = child.stdin.take().expect("piped stdin");
    let sent = (0..frames.times.len()).try_for_each(|i| -> MediaResult<()> {
        input.write_all(&frames.image(i)?.pixels)?;
        Ok(())
    });
    drop(input);
    let status = child.wait();
    sent?;
    match status {
        Ok(s) if s.success() => Ok(fs::metadata(out_path)?.len() as usize),
        _ => Err(MediaError::Encode("ffmpeg unavailable or failed".into())),
    }
}

/// Writes a valid ISO-BMFF MP4 container (`ftyp` + `mdat` + `moov` with `mp4v`/JPEG samples)
/// purely in Rust when no external `ffmpeg` binary is installed.
fn write_mjpeg_mp4_fallback(
    frames: &ExportFrames<'_>,
    fps: u32,
    out_path: &Path,
) -> MediaResult<usize> {
    let w = frames.width;
    let h = frames.height;
    // ftyp box
    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(b"isom");
    ftyp.extend_from_slice(&0x00000200u32.to_be_bytes());
    ftyp.extend_from_slice(b"isomiso2mp41");
    let ftyp_box = mp4_box(b"ftyp", &ftyp);

    let mut out = File::create(out_path)?;
    out.write_all(&ftyp_box)?;
    let mdat_start = out.stream_position()?;
    out.write_all(b"\0\0\0\0mdat")?;
    let mut chunk_offsets = Vec::with_capacity(frames.times.len());
    let mut sample_sizes = Vec::with_capacity(frames.times.len());
    let offset = |pos: u64| {
        u32::try_from(pos).map_err(|_| MediaError::Encode("MP4 exceeds 32-bit offset limit".into()))
    };
    let mut buf = Vec::new();
    for i in 0..frames.times.len() {
        let rgb = crate::flatten_rgba_to_rgb_white(&frames.image(i)?);
        buf.clear();
        JpegEncoder::new_with_quality(&mut buf, 85)
            .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        chunk_offsets.push(offset(out.stream_position()?)?);
        sample_sizes.push(offset(buf.len() as u64)?);
        out.write_all(&buf)?;
    }
    let end = out.stream_position()?;
    out.seek(SeekFrom::Start(mdat_start))?;
    out.write_all(&offset(end - mdat_start)?.to_be_bytes())?;
    out.seek(SeekFrom::Start(end))?;
    let timescale = fps.max(1) * 100;
    let sample_dur = 100u32;
    let total_dur = sample_dur * frames.times.len() as u32;

    // mvhd
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&timescale.to_be_bytes());
    mvhd[16..20].copy_from_slice(&total_dur.to_be_bytes());
    mvhd[20..24].copy_from_slice(&0x00010000u32.to_be_bytes()); // rate 1.0
    mvhd[24..26].copy_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd[36..40].copy_from_slice(&0x00010000u32.to_be_bytes());
    mvhd[52..56].copy_from_slice(&0x00010000u32.to_be_bytes());
    mvhd[68..72].copy_from_slice(&0x40000000u32.to_be_bytes());
    mvhd[96..100].copy_from_slice(&2u32.to_be_bytes()); // next_track_id

    // tkhd
    let mut tkhd = vec![0u8; 84];
    tkhd[3] = 3; // enabled | in_movie
    tkhd[12..16].copy_from_slice(&1u32.to_be_bytes()); // track_id
    tkhd[20..24].copy_from_slice(&total_dur.to_be_bytes());
    tkhd[40..44].copy_from_slice(&0x00010000u32.to_be_bytes());
    tkhd[56..60].copy_from_slice(&0x00010000u32.to_be_bytes());
    tkhd[72..76].copy_from_slice(&0x40000000u32.to_be_bytes());
    tkhd[76..80].copy_from_slice(&(w << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(h << 16).to_be_bytes());

    // mdhd
    let mut mdhd = vec![0u8; 24];
    mdhd[12..16].copy_from_slice(&timescale.to_be_bytes());
    mdhd[16..20].copy_from_slice(&total_dur.to_be_bytes());

    // hdlr
    let mut hdlr = vec![0u8; 25];
    hdlr[8..12].copy_from_slice(b"vide");

    // stsd (jpeg sample entry)
    let mut jpeg_entry = vec![0u8; 78];
    jpeg_entry[6..8].copy_from_slice(&1u16.to_be_bytes());
    jpeg_entry[24..26].copy_from_slice(&(w as u16).to_be_bytes());
    jpeg_entry[26..28].copy_from_slice(&(h as u16).to_be_bytes());
    jpeg_entry[28..32].copy_from_slice(&0x00480000u32.to_be_bytes());
    jpeg_entry[32..36].copy_from_slice(&0x00480000u32.to_be_bytes());
    jpeg_entry[40..42].copy_from_slice(&1u16.to_be_bytes());
    jpeg_entry[74..76].copy_from_slice(&24u16.to_be_bytes());
    jpeg_entry[76..78].copy_from_slice(&0xFFFFu16.to_be_bytes());
    let mut stsd = vec![0u8; 8];
    stsd[4..8].copy_from_slice(&1u32.to_be_bytes());
    stsd.extend_from_slice(&mp4_box(b"jpeg", &jpeg_entry));

    // stts
    let mut stts = vec![0u8; 16];
    stts[4..8].copy_from_slice(&1u32.to_be_bytes());
    stts[8..12].copy_from_slice(&(frames.times.len() as u32).to_be_bytes());
    stts[12..16].copy_from_slice(&sample_dur.to_be_bytes());

    // stsc (1 sample per chunk)
    let mut stsc = vec![0u8; 20];
    stsc[4..8].copy_from_slice(&1u32.to_be_bytes());
    stsc[8..12].copy_from_slice(&1u32.to_be_bytes());
    stsc[12..16].copy_from_slice(&1u32.to_be_bytes());
    stsc[16..20].copy_from_slice(&1u32.to_be_bytes());

    // stsz
    let mut stsz = vec![0u8; 12 + sample_sizes.len() * 4];
    stsz[8..12].copy_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
    for (i, sz) in sample_sizes.iter().enumerate() {
        stsz[12 + i * 4..16 + i * 4].copy_from_slice(&sz.to_be_bytes());
    }

    // stco
    let mut stco = vec![0u8; 8 + chunk_offsets.len() * 4];
    stco[4..8].copy_from_slice(&(chunk_offsets.len() as u32).to_be_bytes());
    for (i, off) in chunk_offsets.iter().enumerate() {
        stco[8 + i * 4..12 + i * 4].copy_from_slice(&off.to_be_bytes());
    }

    let mut stbl_body = Vec::new();
    stbl_body.extend_from_slice(&mp4_box(b"stsd", &stsd));
    stbl_body.extend_from_slice(&mp4_box(b"stts", &stts));
    stbl_body.extend_from_slice(&mp4_box(b"stsc", &stsc));
    stbl_body.extend_from_slice(&mp4_box(b"stsz", &stsz));
    stbl_body.extend_from_slice(&mp4_box(b"stco", &stco));

    let vmhd = mp4_box(b"vmhd", &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    let url_box = mp4_box(b"url ", &[0, 0, 0, 1]);
    let mut dref_body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    dref_body.extend_from_slice(&url_box);
    let dinf = mp4_box(b"dinf", &mp4_box(b"dref", &dref_body));
    let mut minf_body = Vec::new();
    minf_body.extend_from_slice(&vmhd);
    minf_body.extend_from_slice(&dinf);
    minf_body.extend_from_slice(&mp4_box(b"stbl", &stbl_body));

    let mut mdia_body = Vec::new();
    mdia_body.extend_from_slice(&mp4_box(b"mdhd", &mdhd));
    mdia_body.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
    mdia_body.extend_from_slice(&mp4_box(b"minf", &minf_body));

    let mut trak_body = Vec::new();
    trak_body.extend_from_slice(&mp4_box(b"tkhd", &tkhd));
    trak_body.extend_from_slice(&mp4_box(b"mdia", &mdia_body));

    let mut moov_body = Vec::new();
    moov_body.extend_from_slice(&mp4_box(b"mvhd", &mvhd));
    moov_body.extend_from_slice(&mp4_box(b"trak", &trak_body));
    let moov_box = mp4_box(b"moov", &moov_body);

    out.write_all(&moov_box)?;
    out.sync_all()?;
    Ok(end as usize + moov_box.len())
}

fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn push_riff_chunk(dst: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    dst.extend_from_slice(tag);
    dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    dst.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        dst.push(0);
    }
}

fn write_u24_le(dst: &mut [u8], val: u32) {
    dst[0] = (val & 0xFF) as u8;
    dst[1] = ((val >> 8) & 0xFF) as u8;
    dst[2] = ((val >> 16) & 0xFF) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_preserves_order_and_drains_pending_frames() {
        let dir = std::env::temp_dir().join(format!("pxpaste-stream-{}", uuid::Uuid::new_v4()));
        for limit in [2, 3, 8] {
            let mut store =
                RecordingSegmentStore::create(&dir, format!("rec-{limit}"), 16, 16, 30, limit)
                    .unwrap();
            store
                .push_frame(0, &RgbaImage::new_filled(16, 16, [0, 0, 0, 255]))
                .unwrap();
            store
                .write_stream(
                    (1..10).map(|i| (i * 33, RgbaImage::new_filled(16, 16, [i as u8, 1, 2, 255]))),
                )
                .unwrap();
            store.mark_completed().unwrap();
            let frames = RecordingSegmentStore::load_frames(&dir, store.manifest()).unwrap();
            assert_eq!(frames.len(), limit);
            for (i, frame) in frames.iter().enumerate() {
                assert_eq!(frame.timestamp_ms, i as u64 * 33);
                assert_eq!(frame.image.pixels[0], i as u8);
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn segmented_export_skips_unselected_files_and_preserves_destination_on_error() {
        let dir = std::env::temp_dir().join(format!("pxpaste-export-{}", uuid::Uuid::new_v4()));
        let mut store =
            RecordingSegmentStore::create(&dir, "rec-1".into(), 16, 16, 10, 10).unwrap();
        for ts in [0, 100, 200] {
            store
                .push_frame(ts, &RgbaImage::new_filled(16, 16, [1, 2, 3, 255]))
                .unwrap();
        }
        fs::remove_file(store.session_dir().join("frame_000000.png")).unwrap();
        let trim = TrimRange {
            start_ms: 200,
            end_ms: 100,
        };
        let out = dir.join("out.gif");
        let export =
            || export_segments(&dir, store.manifest(), "gif", Some(&trim), None, &out, None);
        let size = export().unwrap();
        let saved = fs::read(&out).unwrap();
        assert_eq!(saved.len(), size);
        let mut decoder = gif::DecodeOptions::new()
            .read_info(saved.as_slice())
            .unwrap();
        assert!(decoder.read_next_frame().unwrap().is_some());
        assert!(decoder.read_next_frame().unwrap().is_some());
        assert!(decoder.read_next_frame().unwrap().is_none());
        fs::remove_file(store.session_dir().join("frame_000002.png")).unwrap();
        assert!(export().is_err());
        assert_eq!(fs::read(&out).unwrap(), saved);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deletes_only_the_selected_recording() {
        let dir = std::env::temp_dir().join(format!("pxpaste_rec_{}", uuid::Uuid::new_v4()));
        for id in ["rec-1", "rec-2"] {
            let mut store = RecordingSegmentStore::create(&dir, id.into(), 2, 2, 30, 5).unwrap();
            store
                .push_frame(0, &RgbaImage::new_filled(2, 2, [1, 2, 3, 255]))
                .unwrap();
        }
        assert!(RecordingSegmentStore::delete_session(&dir, "../rec-1").is_err());
        RecordingSegmentStore::delete_session(&dir, "rec-1").unwrap();
        assert!(!dir.join("rec-1").exists());
        assert_eq!(
            RecordingSegmentStore::discover_sessions(&dir)[0].session_id,
            "rec-2"
        );
        RecordingSegmentStore::delete_session(&dir, "rec-2").unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn exports_trimmed_gif_webp_mp4_with_overlays_and_segment_recovery() {
        let dir = std::env::temp_dir().join(format!("pxpaste_rec_{}", uuid::Uuid::new_v4()));
        let mut store =
            RecordingSegmentStore::create(&dir, "sess-1".into(), 64, 48, 10, 100).unwrap();

        let frames = vec![
            RecordedFrame {
                timestamp_ms: 0,
                image: RgbaImage::new_filled(64, 48, [220, 40, 40, 255]),
            },
            RecordedFrame {
                timestamp_ms: 100,
                image: RgbaImage::new_filled(64, 48, [40, 200, 40, 255]),
            },
            RecordedFrame {
                timestamp_ms: 200,
                image: RgbaImage::new_filled(64, 48, [40, 80, 220, 255]),
            },
            RecordedFrame {
                timestamp_ms: 300,
                image: RgbaImage::new_filled(64, 48, [220, 200, 40, 255]),
            },
        ];
        for f in &frames {
            store.push_frame(f.timestamp_ms, &f.image).unwrap();
        }
        // Simulate crash before mark_completed -> segment store must still recover saved frames!
        let recovered = RecordingSegmentStore::discover_sessions(&dir);
        assert_eq!(recovered.len(), 1);
        assert!(!recovered[0].completed);

        // Trim to middle two frames [100..=200]
        let trim = TrimRange {
            start_ms: 100,
            end_ms: 200,
        };
        let trimmed = filter_trimmed_frames(&frames, Some(&trim));
        assert_eq!(trimmed.len(), 2);

        // Apply key/mouse overlay + dual camera PiP
        let cam1 = RgbaImage::new_filled(32, 32, [255, 255, 255, 255]);
        let cam_cfg = CameraPipConfig {
            device_id: "cam0".into(),
            enabled: true,
            x_frac: 0.7,
            y_frac: 0.6,
            width_frac: 0.25,
            circular_crop: true,
            rotation_deg: 0,
            mirror_x: true,
        };
        let events = vec![
            InputOverlayEvent::MouseClick {
                timestamp_ms: 80,
                rel_x: 0.5,
                rel_y: 0.5,
                button: "left".into(),
            },
            InputOverlayEvent::KeyPress {
                timestamp_ms: 90,
                label: "Ctrl+S".into(),
                is_shortcut: true,
            },
        ];
        let cfg = InputOverlayConfig {
            show_keys: true,
            shortcuts_only: true,
            show_clicks: true,
            paused: false,
        };
        let composited = composite_recording_overlays(
            &frames[1].image,
            120,
            &events,
            &cfg,
            &[(&cam_cfg, &cam1)],
        );
        assert_ne!(composited.pixels, frames[1].image.pixels);

        let gif_path = dir.join("out.gif");
        let webp_path = dir.join("out.webp");
        let mp4_path = dir.join("out.mp4");

        let gif_sz = export_recording_gif(&frames, Some(&trim), &gif_path).unwrap();
        let webp_sz = export_recording_webp(&frames, Some(&trim), &webp_path).unwrap();
        let mp4_sz = export_recording_mp4(&frames, Some(&trim), None, &mp4_path).unwrap();

        assert!(gif_sz > 50);
        assert!(webp_sz > 50);
        assert!(mp4_sz > 100);
        assert_eq!(&fs::read(&gif_path).unwrap()[0..6], b"GIF89a");
        assert_eq!(&fs::read(&webp_path).unwrap()[0..4], b"RIFF");

        let _ = fs::remove_dir_all(&dir);
    }
}

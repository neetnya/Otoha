use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::audio::decoder;
use crate::core::command_line::strip_verbatim_prefix;
use crate::models::track::Track;

/// 与 Symphonia 0.5 实际内置解码器完全对齐的音频扩展名清单。
pub const AUDIO_EXTENSIONS: [&str; 11] = [
    "mp3", "flac", "wav", "m4a", "aac", "ogg", "aiff", "aif", "aifc", "mp4", "m4b",
];

/// 常见但当前解码器不支持的音频扩展名（扫描目录时统计跳过数量，避免把歌词/封面图计入不支持音频）。
const UNSUPPORTED_AUDIO_EXTENSIONS: [&str; 22] = [
    "wma", "ape", "wv", "mpc", "opus", "oga", "spx", "mka", "webm", "dsf", "dff", "tak", "tta",
    "ac3", "dts", "amr", "mid", "midi", "ra", "rm", "asf", "caf",
];

#[derive(Debug, Default)]
pub struct ScanResult {
    pub tracks: Vec<Track>,
    pub skipped_unsupported: usize,
}

pub fn audio_filter_spec() -> String {
    AUDIO_EXTENSIONS
        .iter()
        .map(|ext| format!("*.{ext}"))
        .collect::<Vec<_>>()
        .join(";")
}

pub fn is_audio_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    AUDIO_EXTENSIONS.iter().any(|&e| e == lower)
}

fn is_known_unsupported_audio(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    UNSUPPORTED_AUDIO_EXTENSIONS.iter().any(|&e| e == lower)
}

pub fn scan_folder(folder: &Path, order_counter: &mut i32) -> ScanResult {
    let mut files = Vec::new();
    let mut skipped_unsupported = 0usize;
    collect_audio_files(folder, &mut files, &mut skipped_unsupported);
    files.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    let tracks = files
        .into_iter()
        .map(|f| {
            let order = *order_counter;
            *order_counter += 1;
            Track::from_file(&f, order)
        })
        .collect();
    ScanResult {
        tracks,
        skipped_unsupported,
    }
}

fn collect_audio_files(dir: &Path, out: &mut Vec<String>, skipped_unsupported: &mut usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        // 跳过符号链接/联接点，防止目录循环
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            collect_audio_files(&path, out, skipped_unsupported);
        } else if ft.is_file() {
            if is_audio_file(&path) {
                out.push(path.to_string_lossy().into_owned());
            } else if is_known_unsupported_audio(&path) {
                *skipped_unsupported += 1;
            }
        }
    }
}

pub fn from_files(paths: &[String], order_counter: &mut i32) -> ScanResult {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped_unsupported = 0usize;

    for raw in paths {
        if raw.trim().is_empty() {
            continue;
        }
        let p = Path::new(raw);
        if p.is_dir() {
            let folder_res = scan_folder(p, order_counter);
            skipped_unsupported += folder_res.skipped_unsupported;
            for t in folder_res.tracks {
                let key = normalize_key(&t.path);
                if seen.insert(key) {
                    tracks.push(t);
                }
            }
        } else if p.is_file() {
            if is_audio_file(p) {
                let key = normalize_key(raw);
                if seen.insert(key) {
                    let order = *order_counter;
                    *order_counter += 1;
                    tracks.push(Track::from_file(raw, order));
                }
            } else {
                skipped_unsupported += 1;
            }
        }
    }

    ScanResult {
        tracks,
        skipped_unsupported,
    }
}

fn normalize_key(path: &str) -> String {
    fs::canonicalize(Path::new(path))
        .map(|p| strip_verbatim_prefix(&p).to_lowercase())
        .unwrap_or_else(|_| path.to_lowercase())
}

/// 探测单个音频文件时长（秒）：优先极速 WAV/FLAC 头解析，其余走 Symphonia 容器探测。
pub fn probe_duration(path: &Path) -> f64 {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "wav" {
        if let Some(s) = try_probe_wav(path) {
            return s;
        }
    } else if ext == "flac" {
        if let Some(s) = try_probe_flac(path) {
            return s;
        }
    }

    decoder::probe_duration(path).unwrap_or(0.0)
}

fn try_probe_wav(path: &Path) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < 44 {
        return None;
    }
    let mut hdr = [0u8; 12];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WAVE" {
        return None;
    }
    let mut byte_rate = 0u32;
    let mut data_size = 0u32;
    let mut ch = [0u8; 8];

    while f.stream_position().ok()? + 8 <= len {
        f.read_exact(&mut ch).ok()?;
        let chunk_size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
        let pos = f.stream_position().ok()?;
        let next = pos + chunk_size + (chunk_size & 1);

        if &ch[0..4] == b"fmt " && chunk_size >= 16 {
            let mut fmt = [0u8; 16];
            f.read_exact(&mut fmt).ok()?;
            byte_rate = u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]);
        } else if &ch[0..4] == b"data" {
            data_size = chunk_size as u32;
        }

        if byte_rate > 0 && data_size > 0 {
            let dur = data_size as f64 / byte_rate as f64;
            return if dur.is_finite() && dur > 0.0 {
                Some(dur)
            } else {
                None
            };
        }

        if next <= pos || next > len {
            break;
        }
        f.seek(SeekFrom::Start(next)).ok()?;
    }
    None
}

fn try_probe_flac(path: &Path) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).ok()?;
    if &magic != b"fLaC" {
        return None;
    }
    let mut blk_hdr = [0u8; 4];
    f.read_exact(&mut blk_hdr).ok()?;
    let block_type = blk_hdr[0] & 0x7F;
    let block_len = ((blk_hdr[1] as usize) << 16) | ((blk_hdr[2] as usize) << 8) | blk_hdr[3] as usize;
    if block_type != 0 || block_len < 18 {
        return None;
    }
    let mut info = [0u8; 18];
    f.read_exact(&mut info).ok()?;
    let sample_rate = ((info[10] as u32) << 12) | ((info[11] as u32) << 4) | ((info[12] as u32) >> 4);
    let total_samples: u64 = (((info[13] & 0x0F) as u64) << 32)
        | ((info[14] as u64) << 24)
        | ((info[15] as u64) << 16)
        | ((info[16] as u64) << 8)
        | (info[17] as u64);
    if sample_rate == 0 || total_samples == 0 {
        return None;
    }
    let dur = total_samples as f64 / sample_rate as f64;
    if dur.is_finite() && dur > 0.0 {
        Some(dur)
    } else {
        None
    }
}

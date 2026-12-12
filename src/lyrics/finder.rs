use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::lyrics::document::LyricsDocument;
use crate::lyrics::{encoding, parser};

const SUPPORTED_EXTENSIONS: [&str; 6] = ["lrc", "vtt", "srt", "ass", "ssa", "txt"];
const LOOSE_EXTENSIONS: [&str; 6] = ["text", "log", "sub", "lyric", "lyrics", "lrcx"];
const MAX_CACHE_ENTRIES: usize = 128;

struct CachedLyrics {
    stamp: Option<SystemTime>,
    size: u64,
    fallback_duration: f64,
    doc: LyricsDocument,
}

static LYRICS_CACHE: OnceLock<Mutex<HashMap<String, CachedLyrics>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, CachedLyrics>> {
    LYRICS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn find(audio_path: &str, fallback_duration: f64) -> LyricsDocument {
    if audio_path.is_empty() {
        return LyricsDocument::empty();
    }
    let Some(matched) = find_lyrics_file(audio_path) else {
        return LyricsDocument::empty();
    };

    let Ok(meta) = fs::metadata(&matched) else {
        return LyricsDocument::empty();
    };
    let stamp = meta.modified().ok();
    let size = meta.len();
    let key = matched.to_lowercase();

    if let Ok(guard) = cache().lock() {
        if let Some(entry) = guard.get(&key) {
            let same_file = entry.stamp == stamp && entry.size == size;
            let needs_dur = fallback_duration > 0.0 && entry.fallback_duration <= 0.0;
            if same_file && !needs_dur {
                return entry.doc.clone();
            }
        }
    }

    let Ok(text) = encoding::read_all_text(Path::new(&matched)) else {
        return LyricsDocument::empty();
    };
    let doc = parser::parse(&text, &matched, fallback_duration);

    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= MAX_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(
            key,
            CachedLyrics {
                stamp,
                size,
                fallback_duration,
                doc: doc.clone(),
            },
        );
    }

    doc
}

pub fn find_lyrics_file(audio_path: &str) -> Option<String> {
    let p = Path::new(audio_path);
    let dir = p.parent()?;
    let base_name = p.file_stem()?.to_string_lossy().into_owned();
    if base_name.is_empty() || !dir.exists() {
        return None;
    }

    let mut entries: Vec<(String, String, String)> = Vec::new();
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let ep = entry.path();
        if !ep.is_file() {
            continue;
        }
        let fname = ep
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = ep
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        entries.push((ep.to_string_lossy().into_owned(), fname, ext));
    }

    // 1) 同名 + 标准扩展名
    for ext in SUPPORTED_EXTENSIONS {
        let target = format!("{base_name}.{ext}");
        if let Some((full, _, _)) = entries
            .iter()
            .find(|(_, name, _)| name.eq_ignore_ascii_case(&target))
        {
            return Some(full.clone());
        }
    }

    // 2) 同名 + .中间段 + 标准扩展名（如 song.zh.lrc）
    for ext in SUPPORTED_EXTENSIONS {
        let ext_dot = format!(".{ext}");
        let mut best: Option<(&str, &str)> = None;
        for (full, name, _) in &entries {
            if name.len() <= base_name.len() + ext_dot.len() + 1 {
                continue;
            }
            let lower_name = name.to_lowercase();
            let lower_base = base_name.to_lowercase();
            if !lower_name.starts_with(&lower_base) || !lower_name.ends_with(&ext_dot) {
                continue;
            }
            if name.as_bytes().get(base_name.len()) != Some(&b'.') {
                continue;
            }
            match best {
                None => best = Some((full.as_str(), name.as_str())),
                Some((_, bname))
                    if name.len() < bname.len()
                        || (name.len() == bname.len()
                            && name.to_lowercase() < bname.to_lowercase()) =>
                {
                    best = Some((full.as_str(), name.as_str()));
                }
                _ => {}
            }
        }
        if let Some((full, _)) = best {
            return Some(full.to_string());
        }
    }

    // 3) 宽松扩展名内容嗅探
    for (full, name, ext) in &entries {
        if !LOOSE_EXTENSIONS.iter().any(|&e| e == ext) {
            continue;
        }
        let stem = Path::new(name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !stem.eq_ignore_ascii_case(&base_name) {
            continue;
        }
        if sniff_file(Path::new(full)) {
            return Some(full.clone());
        }
    }

    None
}

fn sniff_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() == 0 || meta.len() > 4 * 1024 * 1024 {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let to_read = (meta.len() as usize).min(8192);
    let mut buf = vec![0u8; to_read];
    let Ok(read) = f.read(&mut buf) else {
        return false;
    };
    buf.truncate(read);

    let text = encoding::decode(&buf);
    if text.trim().is_empty() {
        return false;
    }
    let ctrl_count = text.chars().filter(|&c| (c as u32) < 0x09).count();
    if ctrl_count * 20 > text.chars().count().max(1) {
        return false;
    }
    !parser::sniff(&text, 0.0).is_empty()
}

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use crate::lyrics::document::LyricsDocument;
use crate::lyrics::{encoding, parser};

const SUPPORTED_EXTENSIONS: [&str; 6] = ["lrc", "vtt", "srt", "ass", "ssa", "txt"];
const LOOSE_EXTENSIONS: [&str; 6] = ["text", "log", "sub", "lyric", "lyrics", "lrcx"];
const MAX_CACHE_ENTRIES: usize = 128;
const MAX_DIR_CACHE_ENTRIES: usize = 64;

struct CachedLyrics {
    stamp: Option<SystemTime>,
    size: u64,
    fallback_duration: f64,
    doc: LyricsDocument,
}

#[derive(Clone)]
struct DirFileEntry {
    full: String,
    name: String,
    lower_name: String,
    ext: String,
}

struct CachedDirListing {
    mtime: Option<SystemTime>,
    entries: Arc<Vec<DirFileEntry>>,
}

static LYRICS_CACHE: OnceLock<Mutex<HashMap<String, CachedLyrics>>> = OnceLock::new();
static DIR_LISTING_CACHE: OnceLock<Mutex<HashMap<String, CachedDirListing>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, CachedLyrics>> {
    LYRICS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn dir_cache() -> &'static Mutex<HashMap<String, CachedDirListing>> {
    DIR_LISTING_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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

fn get_dir_listing(dir: &Path) -> Option<Arc<Vec<DirFileEntry>>> {
    let dir_mtime = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
    let key = dir.to_string_lossy().to_lowercase();

    if let Ok(guard) = dir_cache().lock() {
        if let Some(cached) = guard.get(&key) {
            if cached.mtime == dir_mtime {
                return Some(Arc::clone(&cached.entries));
            }
        }
    }

    let mut entries: Vec<DirFileEntry> = Vec::new();
    for entry in fs::read_dir(dir).ok()?.flatten() {
        // 使用 entry.file_type() 复用 FindNextFile 缓存，避免对每个文件额外 stat
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let ep = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let ext = ep
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        // 只缓存可能为歌词的文件，大幅降低大目录内存与遍历开销
        if !SUPPORTED_EXTENSIONS.iter().any(|&e| e == ext)
            && !LOOSE_EXTENSIONS.iter().any(|&e| e == ext)
        {
            continue;
        }
        let lower_name = name.to_lowercase();
        entries.push(DirFileEntry {
            full: ep.to_string_lossy().into_owned(),
            name,
            lower_name,
            ext,
        });
    }

    let arc = Arc::new(entries);
    if let Ok(mut guard) = dir_cache().lock() {
        if guard.len() >= MAX_DIR_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(
            key,
            CachedDirListing {
                mtime: dir_mtime,
                entries: Arc::clone(&arc),
            },
        );
    }
    Some(arc)
}

pub fn find_lyrics_file(audio_path: &str) -> Option<String> {
    let p = Path::new(audio_path);
    let dir = p.parent()?;
    let base_name = p.file_stem()?.to_string_lossy().into_owned();
    if base_name.is_empty() {
        return None;
    }

    // 0) 极速直查最常见同名歌词，命中后零目录枚举
    for ext in SUPPORTED_EXTENSIONS {
        let candidate = dir.join(format!("{base_name}.{ext}"));
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }

    let entries = get_dir_listing(dir)?;
    if entries.is_empty() {
        return None;
    }
    let lower_base = base_name.to_lowercase();

    // 1) 同名 + 标准扩展名（兜底大小写差异）
    for ext in SUPPORTED_EXTENSIONS {
        let target = format!("{lower_base}.{ext}");
        if let Some(e) = entries.iter().find(|e| e.lower_name == target) {
            return Some(e.full.clone());
        }
    }

    // 2) 同名 + .中间段 + 标准扩展名（如 song.zh.lrc；严格基于 lower_name 与 lower_base 索引避免 Unicode 偏移错位）
    for ext in SUPPORTED_EXTENSIONS {
        let ext_dot = format!(".{ext}");
        let mut best: Option<&DirFileEntry> = None;
        for e in entries.iter() {
            if e.lower_name.len() <= lower_base.len() + ext_dot.len() + 1 {
                continue;
            }
            if !e.lower_name.starts_with(&lower_base) || !e.lower_name.ends_with(&ext_dot) {
                continue;
            }
            if e.lower_name.as_bytes().get(lower_base.len()) != Some(&b'.') {
                continue;
            }
            match best {
                None => best = Some(e),
                Some(b)
                    if e.lower_name.len() < b.lower_name.len()
                        || (e.lower_name.len() == b.lower_name.len()
                            && e.lower_name < b.lower_name) =>
                {
                    best = Some(e);
                }
                _ => {}
            }
        }
        if let Some(e) = best {
            return Some(e.full.clone());
        }
    }

    // 3) 宽松扩展名内容嗅探
    for e in entries.iter() {
        if !LOOSE_EXTENSIONS.iter().any(|&le| le == e.ext) {
            continue;
        }
        let stem = Path::new(&e.name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if stem != lower_base {
            continue;
        }
        if sniff_file(Path::new(&e.full)) {
            return Some(e.full.clone());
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

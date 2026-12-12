use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const MAX_DISPLAY_DURATION_SECONDS: f64 = 3_599_999.0;

fn default_has_lyrics() -> i32 {
    -1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Track {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub metadata_loaded: bool,
    #[serde(default)]
    pub added_order: i32,
    #[serde(default = "default_has_lyrics")]
    pub has_lyrics: i32,
    /// 后台分析缓存的曲目响度补偿（dB，目标 -18 dBFS RMS）；None 表示尚未扫描。
    #[serde(default)]
    pub loudness_gain_db: Option<f32>,
    /// 后台分析缓存的曲目原始门控 RMS（dBFS，100 dB 基准约 -7 dBFS）；用于按“100dB × 上限%”封顶。
    #[serde(default)]
    pub loudness_rms_db: Option<f32>,
}

impl Track {
    pub fn duration_text(&self) -> String {
        if !self.duration.is_finite()
            || self.duration <= 0.0
            || self.duration > MAX_DISPLAY_DURATION_SECONDS
        {
            return "--:--".to_string();
        }
        format_seconds(self.duration)
    }

    pub fn format_text(&self) -> String {
        self.format.to_ascii_uppercase()
    }

    pub fn matches(&self, keywords: &[String]) -> bool {
        if keywords.is_empty() {
            return true;
        }
        let title_low = self.title.to_lowercase();
        let artist_low = self.artist.to_lowercase();
        let album_low = self.album.to_lowercase();

        for kw in keywords {
            let trimmed = kw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let kw_low = trimmed.to_lowercase();
            if !title_low.contains(&kw_low)
                && !artist_low.contains(&kw_low)
                && !album_low.contains(&kw_low)
            {
                return false;
            }
        }
        true
    }

    /// 从文件路径构造 Track，并按「艺术家 - 标题」与父目录名推断基础元数据。
    pub fn from_file(path: &str, added_order: i32) -> Self {
        let p = Path::new(path);
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = p
            .extension()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let album = p
            .parent()
            .and_then(|d| d.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size_bytes = fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0);

        let mut artist = String::new();
        let mut title = name.clone();

        if let Some((a, t)) = split_artist_title(&name) {
            artist = a;
            title = t;
        }

        Self {
            path: path.to_string(),
            title,
            artist,
            album,
            format: ext,
            size_bytes,
            duration: 0.0,
            metadata_loaded: false,
            added_order,
            has_lyrics: -1,
            loudness_gain_db: None,
            loudness_rms_db: None,
        }
    }
}

pub fn format_seconds(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours >= 1 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

fn split_artist_title(name: &str) -> Option<(String, String)> {
    // 优先匹配 " - "（避免把 "01-02" 误切）
    if let Some(pos) = name.find(" - ") {
        if pos > 0 {
            let a = name[..pos].trim();
            let t = name[pos + 3..].trim();
            if !a.is_empty() && !t.is_empty() {
                return Some((a.to_string(), t.to_string()));
            }
        }
    }

    // en/em dash、减号
    let chars: Vec<(usize, char)> = name.char_indices().collect();
    for idx in 1..chars.len().saturating_sub(1) {
        let (byte_pos, ch) = chars[idx];
        if matches!(ch, '–' | '—' | '−') {
            let prev = chars[idx - 1].1;
            let next = chars[idx + 1].1;
            if prev.is_ascii_digit() && next.is_ascii_digit() {
                continue;
            }
            let a = name[..byte_pos].trim();
            let t = name[byte_pos + ch.len_utf8()..].trim();
            if !a.is_empty() && !t.is_empty() {
                return Some((a.to_string(), t.to_string()));
            }
        }
    }
    None
}

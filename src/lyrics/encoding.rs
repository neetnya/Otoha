use std::fs;
use std::path::Path;

use encoding_rs::{GBK, UTF_16BE, UTF_16LE, WINDOWS_1252};

pub fn read_all_text(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    Ok(decode(&bytes))
}

/// 文本编码自动识别：BOM -> 无 BOM UTF-16 LE/BE -> 严格 UTF-8 -> GBK -> Latin-1 兜底。
pub fn decode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }

    // 1) BOM
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let (cow, _, _) = UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let (cow, _, _) = UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }

    // 2) 无 BOM UTF-16 启发式探测
    if let Some(is_le) = looks_like_utf16(bytes) {
        let enc = if is_le { UTF_16LE } else { UTF_16BE };
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned();
    }

    // 3) 严格 UTF-8
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }

    // 4) GBK (Windows 中文歌词最常见)
    let (cow, _, had_errors) = GBK.decode(bytes);
    if !had_errors {
        return cow.into_owned();
    }

    // 5) 兜底
    let (cow, _, _) = WINDOWS_1252.decode(bytes);
    cow.into_owned()
}

pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

fn looks_like_utf16(bytes: &[u8]) -> Option<bool> {
    if bytes.len() < 4 || bytes.len() % 2 != 0 {
        return None;
    }

    let mut limit = bytes.len().min(1024);
    if limit % 2 != 0 {
        limit -= 1;
    }

    let mut zeros_odd = 0usize;
    let mut zeros_even = 0usize;
    let mut le_newlines = 0usize;
    let mut be_newlines = 0usize;

    let mut i = 0;
    while i + 1 < limit {
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        if b0 == 0 {
            zeros_even += 1;
        }
        if b1 == 0 {
            zeros_odd += 1;
        }
        if (b0 == 0x0A || b0 == 0x0D) && b1 == 0x00 {
            le_newlines += 1;
        }
        if b0 == 0x00 && (b1 == 0x0A || b1 == 0x0D) {
            be_newlines += 1;
        }
        i += 2;
    }

    let pairs = limit / 2;
    if pairs == 0 {
        return None;
    }

    if zeros_odd as f64 > pairs as f64 * 0.3 && zeros_odd > zeros_even * 2 {
        return Some(true);
    }
    if zeros_even as f64 > pairs as f64 * 0.3 && zeros_even > zeros_odd * 2 {
        return Some(false);
    }
    if le_newlines >= 1 && be_newlines == 0 && zeros_even == 0 {
        return Some(true);
    }
    if be_newlines >= 1 && le_newlines == 0 && zeros_odd == 0 {
        return Some(false);
    }

    None
}

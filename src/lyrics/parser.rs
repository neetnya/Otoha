use std::cmp::Ordering;
use std::path::Path;

use crate::lyrics::document::{LyricLine, LyricsDocument};
use crate::lyrics::encoding;

pub fn parse(raw_text: &str, path: &str, fallback_duration: f64) -> LyricsDocument {
    let mut doc = parse_core(raw_text, path, fallback_duration);
    doc.source_path = Some(path.to_string());
    doc
}

fn parse_core(raw_text: &str, path: &str, fallback_duration: f64) -> LyricsDocument {
    let text = encoding::strip_bom(raw_text);
    if text.trim().is_empty() {
        return LyricsDocument {
            format_name: "空".to_string(),
            ..Default::default()
        };
    }

    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "lrc" => {
            let doc = parse_lrc(text, fallback_duration);
            if doc.is_empty() {
                sniff_skip(text, fallback_duration, Some("LRC"))
            } else {
                doc
            }
        }
        "vtt" => {
            let doc = parse_vtt_or_srt(text, fallback_duration, true);
            if doc.is_empty() {
                sniff_skip(text, fallback_duration, Some("WebVTT"))
            } else {
                doc
            }
        }
        "srt" => {
            let doc = parse_vtt_or_srt(text, fallback_duration, false);
            if doc.is_empty() {
                sniff_skip(text, fallback_duration, Some("SRT"))
            } else {
                doc
            }
        }
        "ass" => {
            let doc = parse_ass(text, fallback_duration, "ASS");
            if doc.is_empty() {
                sniff_skip(text, fallback_duration, Some("ASS"))
            } else {
                doc
            }
        }
        "ssa" => {
            let doc = parse_ass(text, fallback_duration, "SSA");
            if doc.is_empty() {
                sniff_skip(text, fallback_duration, Some("ASS"))
            } else {
                doc
            }
        }
        "txt" => {
            let plain = parse_plain(text);
            if !plain.is_empty() {
                let sniffed = sniff_skip(text, fallback_duration, None);
                if sniffed.is_synced && !sniffed.is_empty() {
                    return sniffed;
                }
            }
            plain
        }
        _ => sniff_skip(text, fallback_duration, None),
    }
}

pub fn sniff(text: &str, fallback_duration: f64) -> LyricsDocument {
    sniff_skip(text, fallback_duration, None)
}

fn sniff_skip(text: &str, fallback_duration: f64, skip: Option<&str>) -> LyricsDocument {
    if text.trim().is_empty() {
        return LyricsDocument::empty();
    }

    let upper = text.to_ascii_uppercase();
    if skip != Some("WebVTT") && upper.contains("WEBVTT") {
        let doc = parse_vtt_or_srt(text, fallback_duration, true);
        if !doc.is_empty() {
            return doc;
        }
    }

    if skip != Some("ASS") && (upper.contains("[SCRIPT INFO]") || upper.contains("DIALOGUE:")) {
        let fmt = if upper.contains("[V4 STYLES]") {
            "SSA"
        } else {
            "ASS"
        };
        let doc = parse_ass(text, fallback_duration, fmt);
        if !doc.is_empty() {
            return doc;
        }
    }

    if skip != Some("LRC") {
        let doc = parse_lrc(text, fallback_duration);
        if !doc.is_empty() {
            return doc;
        }
    }

    if skip != Some("SRT") && text.contains("-->") {
        let doc = parse_vtt_or_srt(text, fallback_duration, false);
        if !doc.is_empty() {
            return doc;
        }
    }

    parse_plain(text)
}

// ------------------------------------------------------------------
// LRC 解析（支持多时间标签、[offset:]、去除增强逐字标签、双语合并）
// ------------------------------------------------------------------

struct RawEntry {
    time: f64,
    order: usize,
    text: String,
}

fn parse_lrc(text: &str, fallback_duration: f64) -> LyricsDocument {
    let mut doc = LyricsDocument {
        lines: Vec::new(),
        is_synced: true,
        source_path: None,
        format_name: "LRC".to_string(),
    };
    let mut offset = 0.0f64;
    let mut raw_entries: Vec<RawEntry> = Vec::new();
    let mut order = 0usize;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // 元信息标签 [offset:xxx] 等
        if let Some(meta_inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some((k, v)) = meta_inner.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                if matches!(
                    kl.as_str(),
                    "ti" | "ar" | "al" | "by" | "offset" | "re" | "ve" | "length"
                ) {
                    if kl == "offset" {
                        if let Ok(ms) = v.trim().parse::<f64>() {
                            if ms.is_finite() {
                                offset = -ms / 1000.0;
                            }
                        }
                    }
                    continue;
                }
            }
        }

        let (times, rest) = extract_lrc_time_tags(line);
        if times.is_empty() {
            continue;
        }

        let cleaned = strip_lrc_word_tags(&rest);
        let content = cleaned.trim().to_string();

        for t in times {
            raw_entries.push(RawEntry {
                time: t,
                order,
                text: content.clone(),
            });
            order += 1;
        }
    }

    for entry in &mut raw_entries {
        entry.time = (entry.time + offset).max(0.0);
    }

    raw_entries.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.order.cmp(&b.order))
    });

    for entry in raw_entries {
        if entry.text.is_empty() {
            if let Some(prev) = doc.lines.last_mut() {
                if entry.time > prev.time && prev.end_time <= prev.time {
                    prev.end_time = entry.time;
                }
            }
            continue;
        }

        if let Some(last) = doc.lines.last_mut() {
            if (last.time - entry.time).abs() < 0.001 {
                last.append_text(&entry.text);
                continue;
            }
        }
        doc.lines.push(LyricLine::new(entry.time, entry.text));
    }

    if doc.lines.is_empty() {
        doc.is_synced = false;
    }
    doc.fill_end_times(fallback_duration);
    doc
}

fn extract_lrc_time_tags(line: &str) -> (Vec<f64>, String) {
    let mut times = Vec::new();
    let mut rest = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close) = bytes[i + 1..].iter().position(|&b| b == b']') {
                let inner = &line[i + 1..i + 1 + close];
                if let Some(secs) = parse_lrc_timestamp(inner) {
                    times.push(secs);
                    i = i + 2 + close;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        rest.push(ch);
        i += ch.len_utf8();
    }

    (times, rest)
}

fn parse_lrc_timestamp(s: &str) -> Option<f64> {
    let (mm_str, after_colon) = s.split_once(':')?;
    if mm_str.is_empty() || mm_str.len() > 3 || !mm_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let (ss_str, frac_str) = match after_colon.find(|c| c == '.' || c == ':') {
        Some(pos) => (&after_colon[..pos], Some(&after_colon[pos + 1..])),
        None => (after_colon, None),
    };

    if ss_str.is_empty() || ss_str.len() > 2 || !ss_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let mm: f64 = mm_str.parse().ok()?;
    let ss: f64 = ss_str.parse().ok()?;
    let mut frac = 0.0f64;

    if let Some(f) = frac_str {
        if f.is_empty() || f.len() > 3 || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val: f64 = f.parse().ok()?;
        frac = val / 10f64.powi(f.len() as i32);
    }

    let total = mm * 60.0 + ss + frac;
    if total.is_finite() && total >= 0.0 {
        Some(total)
    } else {
        None
    }
}

fn strip_lrc_word_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(close) = bytes[i + 1..].iter().position(|&b| b == b'>') {
                let inner = &s[i + 1..i + 1 + close];
                if parse_lrc_timestamp(inner).is_some() {
                    i = i + 2 + close;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ------------------------------------------------------------------
// WebVTT / SRT 解析
// ------------------------------------------------------------------

fn parse_vtt_or_srt(text: &str, fallback_duration: f64, is_vtt: bool) -> LyricsDocument {
    let mut doc = LyricsDocument {
        lines: Vec::new(),
        is_synced: true,
        source_path: None,
        format_name: if is_vtt { "WebVTT" } else { "SRT" }.to_string(),
    };

    let lines: Vec<&str> = text.lines().collect();
    let mut cues: Vec<(f64, f64, usize, String)> = Vec::new();
    let mut order = 0usize;
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim();
        if let Some((start, end)) = parse_arrow_time_line(line) {
            i += 1;
            let mut body = Vec::new();
            while i < lines.len() {
                let cur = lines[i].trim();
                if cur.is_empty() {
                    break;
                }
                let cleaned = clean_subtitle_line(cur);
                if !cleaned.trim().is_empty() {
                    body.push(cleaned.trim().to_string());
                }
                i += 1;
            }
            if !body.is_empty() {
                cues.push((start, end, order, body.join("\n")));
                order += 1;
            }
        } else {
            i += 1;
        }
    }

    cues.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });

    for (start, end, _, content) in cues {
        let mut l = LyricLine::new(start, content);
        if end > start {
            l.end_time = end;
        }
        doc.lines.push(l);
    }

    if doc.lines.is_empty() {
        doc.is_synced = false;
    }
    doc.fill_end_times(fallback_duration);
    doc
}

fn parse_arrow_time_line(line: &str) -> Option<(f64, f64)> {
    let (lhs, rhs) = line.split_once("-->")?;
    let start_tok = lhs.split_whitespace().last()?;
    let end_tok = rhs.split_whitespace().next()?;
    let start = parse_hms_timestamp(start_tok)?;
    let end = parse_hms_timestamp(end_tok)?;
    Some((start, end))
}

fn parse_hms_timestamp(tok: &str) -> Option<f64> {
    let normalized = tok.replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    let total = match parts.as_slice() {
        [mm, ss] => {
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
            if !m.is_finite() || !s.is_finite() || m < 0.0 || s < 0.0 {
                return None;
            }
            m * 60.0 + s
        }
        [hh, mm, ss] => {
            let h: f64 = hh.parse().ok()?;
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
            if !h.is_finite() || !m.is_finite() || !s.is_finite() || h < 0.0 || m < 0.0 || s < 0.0 {
                return None;
            }
            h * 3600.0 + m * 60.0 + s
        }
        _ => return None,
    };
    if total.is_finite() && total >= 0.0 {
        Some(total)
    } else {
        None
    }
}

fn clean_subtitle_line(s: &str) -> String {
    let stripped = strip_subtitle_tags(s);
    unescape_html_entities(&stripped)
}

fn is_whitelisted_subtitle_tag(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    // WebVTT 逐词时间戳标签，例如 <00:12.345>
    if parse_hms_timestamp(trimmed).is_some() {
        return true;
    }
    let body = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let name_end = body
        .find(|c: char| c.is_ascii_whitespace() || c == '.' || c == '/' || c == ':')
        .unwrap_or(body.len());
    let name = &body[..name_end];
    if name.is_empty() || !name.is_ascii() {
        return false;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "c" | "i" | "b" | "u" | "s" | "ruby" | "rt" | "v" | "lang" | "font" | "br" | "span" | "div" | "p"
    )
}

fn strip_subtitle_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel_close) = bytes[i + 1..].iter().position(|&b| b == b'>') {
                let inner = &s[i + 1..i + 1 + rel_close];
                // 若标签内部又包含 '<'，说明前一个 '<' 只是普通符号（如 "a < b <c>"）
                if !inner.contains('<') && is_whitelisted_subtitle_tag(inner) {
                    i = i + 2 + rel_close;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn unescape_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_semi) = bytes[i + 1..].iter().take(12).position(|&b| b == b';') {
                let ent = &s[i + 1..i + 1 + rel_semi];
                let decoded = match ent {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    "lrm" => Some("\u{200E}".to_string()),
                    "rlm" => Some("\u{200F}".to_string()),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    }
                    _ if ent.starts_with('#') => ent[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                if let Some(rep) = decoded {
                    out.push_str(&rep);
                    i = i + 2 + rel_semi;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ------------------------------------------------------------------
// ASS / SSA 解析
// ------------------------------------------------------------------

fn parse_ass(text: &str, fallback_duration: f64, format_name: &str) -> LyricsDocument {
    let mut doc = LyricsDocument {
        lines: Vec::new(),
        is_synced: true,
        source_path: None,
        format_name: format_name.to_string(),
    };

    let mut start_col = 1usize;
    let mut end_col = 2usize;
    let mut text_col = 9usize;
    let mut in_events = false;
    let mut entries: Vec<(f64, f64, usize, String)> = Vec::new();
    let mut order = 0usize;

    for raw in text.lines() {
        let line = raw.trim();
        if line.eq_ignore_ascii_case("[Events]") {
            in_events = true;
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = false;
            continue;
        }
        if in_events && line.to_ascii_lowercase().starts_with("format:") {
            let cols: Vec<String> = line[7..]
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            for (idx, c) in cols.iter().enumerate() {
                if c == "start" {
                    start_col = idx;
                } else if c == "end" {
                    end_col = idx;
                } else if c == "text" {
                    text_col = idx;
                }
            }
            continue;
        }
        if line.as_bytes().len() >= 9 && line.as_bytes()[..9].eq_ignore_ascii_case(b"dialogue:") {
            let body = line[9..].trim();
            let max_col = text_col.max(start_col).max(end_col);
            let fields: Vec<&str> = body.splitn(max_col + 1, ',').collect();
            let (Some(start_raw), Some(end_raw), Some(text_raw)) = (
                fields.get(start_col),
                fields.get(end_col),
                fields.get(text_col),
            ) else {
                continue;
            };
            let Some(start) = parse_hms_timestamp(start_raw.trim()) else {
                continue;
            };
            let end = parse_hms_timestamp(end_raw.trim()).unwrap_or(-1.0);
            let cleaned = strip_ass_tags(text_raw)
                .replace("\\N", "\n")
                .replace("\\n", "\n")
                .replace("\\h", " ");
            let trimmed = cleaned.trim().to_string();
            if !trimmed.is_empty() {
                entries.push((start, end, order, trimmed));
                order += 1;
            }
        }
    }

    entries.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });

    for (start, end, _, content) in entries {
        let mut l = LyricLine::new(start, content);
        if end > start {
            l.end_time = end;
        }
        doc.lines.push(l);
    }

    if doc.lines.is_empty() {
        doc.is_synced = false;
    }
    doc.fill_end_times(fallback_duration);
    doc
}

fn strip_ass_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        if c == '{' {
            depth += 1;
        } else if c == '}' && depth > 0 {
            depth -= 1;
        } else if depth == 0 {
            out.push(c);
        }
    }
    out
}

// ------------------------------------------------------------------
// 纯文本歌词
// ------------------------------------------------------------------

fn parse_plain(text: &str) -> LyricsDocument {
    let mut doc = LyricsDocument {
        lines: Vec::new(),
        is_synced: false,
        source_path: None,
        format_name: "纯文本".to_string(),
    };
    for raw in text.lines() {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            doc.lines.push(LyricLine::new(-1.0, trimmed));
        }
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vtt_preserves_non_tag_angle_brackets_and_unescapes_entities() {
        let vtt = "WEBVTT\n\n00:01.000 --> 00:04.000\n<合唱> <c.yellow>You &amp; Me</c> &lt;3 <00:02.500><i>forever</i>\n";
        let doc = parse(vtt, "song.vtt", 10.0);
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "<合唱> You & Me <3 forever");
    }

    #[test]
    fn srt_strips_formatting_tags_and_preserves_plain_brackets() {
        let srt = "1\n00:00:01,000 --> 00:00:03,500\n<i><font color=\"#ffcc00\">Hello &amp; World</font></i> <旁白>\n";
        let doc = parse(srt, "song.srt", 10.0);
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "Hello & World <旁白>");
    }
}

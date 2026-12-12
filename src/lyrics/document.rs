#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time: f64,
    pub end_time: f64, // 未知为 -1.0
    pub text: String,
}

impl LyricLine {
    pub fn new(time: f64, text: impl Into<String>) -> Self {
        Self {
            time,
            end_time: -1.0,
            text: text.into(),
        }
    }

    pub fn append_text(&mut self, extra: &str) {
        let trimmed = extra.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.text.is_empty() {
            self.text = trimmed.to_string();
        } else {
            self.text.push('\n');
            self.text.push_str(trimmed);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LyricsDocument {
    pub lines: Vec<LyricLine>,
    pub is_synced: bool,
    pub source_path: Option<String>,
    #[allow(dead_code)]
    pub format_name: String,
}

impl LyricsDocument {
    pub fn empty() -> Self {
        Self {
            lines: Vec::new(),
            is_synced: false,
            source_path: None,
            format_name: "无".to_string(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// 二分查找当前播放时间应高亮的行索引；未到第一行或无同步返回 None。
    pub fn index_at(&self, seconds: f64) -> Option<usize> {
        if !self.is_synced || self.lines.is_empty() || !seconds.is_finite() {
            return None;
        }
        if seconds < self.lines[0].time {
            return None;
        }

        let mut lo = 0usize;
        let mut hi = self.lines.len() - 1;
        let mut res = 0usize;
        while lo <= hi {
            let mid = lo + ((hi - lo) >> 1);
            if self.lines[mid].time <= seconds {
                res = mid;
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        Some(res)
    }

    pub fn fill_end_times(&mut self, fallback_duration: f64) {
        if !self.is_synced || self.lines.is_empty() {
            return;
        }
        let has_fallback = fallback_duration.is_finite() && fallback_duration > 0.0;
        let len = self.lines.len();

        for i in 0..len {
            if self.lines[i].end_time > self.lines[i].time {
                continue;
            }
            let cur_time = self.lines[i].time;
            let mut next_time = None;
            for j in (i + 1)..len {
                if self.lines[j].time > cur_time {
                    next_time = Some(self.lines[j].time);
                    break;
                }
            }
            self.lines[i].end_time = match next_time {
                Some(t) => t,
                None => {
                    if has_fallback && fallback_duration > cur_time {
                        fallback_duration
                    } else {
                        cur_time + 5.0
                    }
                }
            };
        }
    }
}

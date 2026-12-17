use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use windows::core::PCWSTR;
use windows::Win32::UI::Shell::StrCmpLogicalW;

use crate::models::group::Group;
use crate::models::track::Track;
use crate::native::win32::to_wide;

pub const ADDED: &str = "added";
pub const TITLE: &str = "title";
pub const TITLE_DESC: &str = "titleDesc";
pub const DURATION: &str = "duration";
pub const DURATION_DESC: &str = "durationDesc";
pub const FORMAT: &str = "format";
pub const PATH: &str = "path";

pub const ALL_MODES: [&str; 7] = [
    ADDED,
    TITLE,
    TITLE_DESC,
    DURATION,
    DURATION_DESC,
    FORMAT,
    PATH,
];

pub fn display_name(mode: &str) -> &'static str {
    match mode {
        TITLE => "标题 ↑",
        TITLE_DESC => "标题 ↓",
        DURATION => "时长 ↑",
        DURATION_DESC => "时长 ↓",
        FORMAT => "文件格式",
        PATH => "路径",
        _ => "最近添加",
    }
}

pub fn sort(group: &Group, mode: &str) -> Vec<Track> {
    if let Some(ref order) = group.shuffled_order {
        if !order.is_empty() {
            let mut by_path: HashMap<String, &Track> = HashMap::with_capacity(group.tracks.len());
            for t in &group.tracks {
                if !t.path.is_empty() {
                    by_path.insert(t.path.to_lowercase(), t);
                }
            }

            let mut result = Vec::with_capacity(group.tracks.len());
            let mut added = HashSet::with_capacity(group.tracks.len());
            for path in order {
                let key = path.to_lowercase();
                if let Some(&t) = by_path.get(&key) {
                    if added.insert(key) {
                        result.push(t.clone());
                    }
                }
            }
            for t in &group.tracks {
                let key = t.path.to_lowercase();
                if added.insert(key) {
                    result.push(t.clone());
                }
            }
            return result;
        }
    }

    match mode {
        TITLE | TITLE_DESC => {
            let mut keyed: Vec<(Vec<u16>, Track)> = group
                .tracks
                .iter()
                .map(|t| (to_wide(&t.title), t.clone()))
                .collect();
            let desc = mode == TITLE_DESC;
            keyed.sort_by(|(ka, ta), (kb, tb)| {
                let ord = if desc {
                    compare_wide_logical(kb, ka)
                } else {
                    compare_wide_logical(ka, kb)
                };
                ord.then_with(|| ta.added_order.cmp(&tb.added_order))
            });
            keyed.into_iter().map(|(_, t)| t).collect()
        }
        DURATION => {
            let mut result = group.tracks.clone();
            result.sort_by(|a, b| compare_duration(a, b, true));
            result
        }
        DURATION_DESC => {
            let mut result = group.tracks.clone();
            result.sort_by(|a, b| compare_duration(a, b, false));
            result
        }
        FORMAT => {
            let mut keyed: Vec<(String, Vec<u16>, Track)> = group
                .tracks
                .iter()
                .map(|t| (t.format.to_ascii_lowercase(), to_wide(&t.title), t.clone()))
                .collect();
            keyed.sort_by(|(fa, ka, ta), (fb, kb, tb)| {
                fa.cmp(fb)
                    .then_with(|| compare_wide_logical(ka, kb))
                    .then_with(|| ta.added_order.cmp(&tb.added_order))
            });
            keyed.into_iter().map(|(_, _, t)| t).collect()
        }
        PATH => {
            let mut keyed: Vec<(Vec<u16>, Track)> = group
                .tracks
                .iter()
                .map(|t| (to_wide(&t.path), t.clone()))
                .collect();
            keyed.sort_by(|(ka, ta), (kb, tb)| {
                compare_wide_logical(ka, kb).then_with(|| ta.added_order.cmp(&tb.added_order))
            });
            keyed.into_iter().map(|(_, t)| t).collect()
        }
        _ => {
            let mut result = group.tracks.clone();
            result.sort_by(|a, b| a.added_order.cmp(&b.added_order));
            result
        }
    }
}

fn is_unknown_duration(d: f64) -> bool {
    !d.is_finite() || d <= 0.0
}

fn compare_duration(a: &Track, b: &Track, ascending: bool) -> Ordering {
    let a_unk = is_unknown_duration(a.duration);
    let b_unk = is_unknown_duration(b.duration);
    match (a_unk, b_unk) {
        (true, true) => a.added_order.cmp(&b.added_order),
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let cmp = a
                .duration
                .partial_cmp(&b.duration)
                .unwrap_or(Ordering::Equal);
            let ord = if ascending { cmp } else { cmp.reverse() };
            ord.then_with(|| a.added_order.cmp(&b.added_order))
        }
    }
}

#[inline]
fn compare_wide_logical(a: &[u16], b: &[u16]) -> Ordering {
    let cmp = unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) };
    cmp.cmp(&0)
}

/// Windows 文化感知自然排序（与资源管理器一致，支持中文拼音序、全半角与数字段数值比较）。
#[allow(dead_code)]
pub fn compare_natural(a: &str, b: &str) -> Ordering {
    let wa = to_wide(a);
    let wb = to_wide(b);
    compare_wide_logical(&wa, &wb)
}


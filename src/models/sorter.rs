use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::models::group::Group;
use crate::models::track::Track;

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

    let mut result = group.tracks.clone();
    match mode {
        TITLE => result.sort_by(|a, b| {
            compare_natural(&a.title, &b.title).then_with(|| a.added_order.cmp(&b.added_order))
        }),
        TITLE_DESC => result.sort_by(|a, b| {
            compare_natural(&b.title, &a.title).then_with(|| a.added_order.cmp(&b.added_order))
        }),
        DURATION => result.sort_by(|a, b| compare_duration(a, b, true)),
        DURATION_DESC => result.sort_by(|a, b| compare_duration(a, b, false)),
        FORMAT => result.sort_by(|a, b| {
            a.format
                .to_ascii_lowercase()
                .cmp(&b.format.to_ascii_lowercase())
                .then_with(|| compare_natural(&a.title, &b.title))
                .then_with(|| a.added_order.cmp(&b.added_order))
        }),
        PATH => result.sort_by(|a, b| {
            compare_natural(&a.path, &b.path).then_with(|| a.added_order.cmp(&b.added_order))
        }),
        _ => result.sort_by(|a, b| a.added_order.cmp(&b.added_order)),
    }
    result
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

/// 自然排序：连续数字段按数值比较（如 "Track 2" < "Track 10"），其余忽略大小写比较。
pub fn compare_natural(a: &str, b: &str) -> Ordering {
    let ba: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let (mut ia, mut ib) = (0usize, 0usize);

    while ia < ba.len() && ib < bb.len() {
        if ba[ia].is_ascii_digit() && bb[ib].is_ascii_digit() {
            let start_a = ia;
            while ia < ba.len() && ba[ia].is_ascii_digit() {
                ia += 1;
            }
            let start_b = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }

            let mut nz_a = start_a;
            while nz_a < ia && ba[nz_a] == '0' {
                nz_a += 1;
            }
            let mut nz_b = start_b;
            while nz_b < ib && bb[nz_b] == '0' {
                nz_b += 1;
            }

            let sig_a = ia - nz_a;
            let sig_b = ib - nz_b;
            if sig_a != sig_b {
                return sig_a.cmp(&sig_b);
            }
            for k in 0..sig_a {
                if ba[nz_a + k] != bb[nz_b + k] {
                    return ba[nz_a + k].cmp(&bb[nz_b + k]);
                }
            }
            let raw_a = ia - start_a;
            let raw_b = ib - start_b;
            if raw_a != raw_b {
                return raw_a.cmp(&raw_b);
            }
        } else {
            let ca = ba[ia].to_lowercase().next().unwrap_or(ba[ia]);
            let cb = bb[ib].to_lowercase().next().unwrap_or(bb[ib]);
            if ca != cb {
                return ca.cmp(&cb);
            }
            ia += 1;
            ib += 1;
        }
    }

    ba.len().cmp(&bb.len())
}

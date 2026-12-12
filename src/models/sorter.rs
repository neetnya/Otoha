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

/// 零分配自然排序：连续数字段按数值比较（如 "Track 2" < "Track 10"），其余忽略大小写比较。
pub fn compare_natural(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    loop {
        match (ia.peek().copied(), ib.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                // 跳过前导 0 并记录总位数，零分配流式比较数值段
                let mut lead_a = 0usize;
                while matches!(ia.peek(), Some('0')) {
                    ia.next();
                    lead_a += 1;
                }
                let mut lead_b = 0usize;
                while matches!(ib.peek(), Some('0')) {
                    ib.next();
                    lead_b += 1;
                }

                let mut sig_a = 0usize;
                let mut sig_b = 0usize;
                let mut first_diff = Ordering::Equal;

                loop {
                    let da = ia.peek().copied().filter(|c| c.is_ascii_digit());
                    let db = ib.peek().copied().filter(|c| c.is_ascii_digit());
                    match (da, db) {
                        (Some(xa), Some(xb)) => {
                            ia.next();
                            ib.next();
                            sig_a += 1;
                            sig_b += 1;
                            if first_diff == Ordering::Equal && xa != xb {
                                first_diff = xa.cmp(&xb);
                            }
                        }
                        (Some(_), None) => {
                            ia.next();
                            sig_a += 1;
                        }
                        (None, Some(_)) => {
                            ib.next();
                            sig_b += 1;
                        }
                        (None, None) => break,
                    }
                }

                if sig_a != sig_b {
                    return sig_a.cmp(&sig_b);
                }
                if first_diff != Ordering::Equal {
                    return first_diff;
                }
                let raw_a = lead_a + sig_a;
                let raw_b = lead_b + sig_b;
                if raw_a != raw_b {
                    return raw_a.cmp(&raw_b);
                }
            }
            (Some(ca), Some(cb)) => {
                ia.next();
                ib.next();
                let la = ca.to_lowercase().next().unwrap_or(ca);
                let lb = cb.to_lowercase().next().unwrap_or(cb);
                if la != lb {
                    return la.cmp(&lb);
                }
            }
        }
    }
}

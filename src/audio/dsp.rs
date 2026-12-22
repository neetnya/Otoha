use std::fs::File;
use std::path::Path;

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, Tag};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// 默认上限基准响度（-14.0 LUFS，贴合现代流行/ACG 及 ReplayGain 2.0 曲库常用响度）。
/// 设定上限 X% 的物理含义为“入耳最大响度不超过 ref_lufs 曲目在 Windows X% 下的响度”。
pub const DEFAULT_CEILING_REF_LUFS: f32 = -14.0;
pub const MIN_CEILING_REF_LUFS: f32 = -40.0;
pub const MAX_CEILING_REF_LUFS: f32 = 0.0;

/// ReplayGain 2.0 标准参考响度（-18.0 LUFS，对应旧版 89 dB SPL 标尺）。
pub const RG2_DEFAULT_REF_LUFS: f32 = -18.0;

const R128_OFFSET_DB: f64 = -0.691;
const R128_ABS_GATE_LUFS: f64 = -70.0;
const R128_REL_GATE_LU: f64 = -10.0;

/// 将旧版 ReplayGain 1.0 / MP3Gain 的 dB 标尺（89 dB ↔ -18 LUFS，96 dB ↔ -11 LUFS）
/// 迁移换算为 LUFS，用于兼容旧版 `library.json`。
pub fn legacy_spl_db_to_lufs(spl_db: i32) -> f32 {
    (spl_db.clamp(60, 110) as f32 - 107.0).clamp(MIN_CEILING_REF_LUFS, MAX_CEILING_REF_LUFS)
}

#[derive(Debug, Clone, Copy)]
pub struct TrackAudioProbe {
    pub duration: f64,
    pub lufs: Option<f32>,
}

/// 估算 Windows 系统音量标量百分比对应的设备 dB（按设备真实 [min_db, max_db] 动态范围缩放标准对数曲线）。
pub fn estimate_windows_ceiling_db(ceiling_pct: i32, min_db: f32, max_db: f32) -> f32 {
    let pct = ceiling_pct.clamp(1, 100);
    if pct >= 100 {
        return max_db;
    }
    let c = (pct as f32 / 100.0).max(0.005);
    let range = (max_db - min_db).max(1.0);
    let slope = 34.0 * (range / 65.25);
    (max_db + slope * c.log10()).clamp(min_db, max_db)
}

/// 方案 B：按“ceiling_ref_lufs × 上限百分比 = 最大入耳响度”计算纯线性衰减反向抵消（永不放大、不做动态压缩或削波）。
///
/// 返回 `comp_db`（<= 0.0）：
/// 稳态反向衰减 dB（1 LU = 1 dB），使 `track_lufs + user_vol_db + win_db + comp_db <= ref_lufs + target_win_db`。
/// 轻歌或软件内调低音量时自动享有充足余量（拉高 Windows 音量可正常变响），真实入耳触及 `ref_lufs × ceiling%` 后再线性封顶。
pub fn compute_windows_compensation_db(
    ceiling_pct: i32,
    ceiling_ref_lufs: f32,
    exact_ceiling_db: Option<f32>,
    win_db: f32,
    min_db: f32,
    max_db: f32,
    track_lufs: f32,
    user_vol_gain: f32,
) -> f32 {
    let pct = ceiling_pct.clamp(1, 100);
    if pct >= 100 || !user_vol_gain.is_finite() || user_vol_gain <= 0.0001 {
        return 0.0;
    }
    let target_win_db = match exact_ceiling_db {
        Some(db) if db.is_finite() => db.clamp(min_db, max_db),
        _ => estimate_windows_ceiling_db(pct, min_db, max_db),
    };
    let user_vol_db = 20.0 * user_vol_gain.clamp(0.0001, 1.0).log10();
    let ref_lufs = if ceiling_ref_lufs.is_finite() {
        ceiling_ref_lufs.clamp(MIN_CEILING_REF_LUFS, MAX_CEILING_REF_LUFS)
    } else {
        DEFAULT_CEILING_REF_LUFS
    };
    let max_ear_lufs = ref_lufs + target_win_db;
    let cur_ear_lufs = track_lufs + user_vol_db + win_db;
    -(cur_ear_lufs - max_ear_lufs).max(0.0)
}

pub fn volume_to_gain(volume: f32, log_curve: bool) -> f32 {
    let v = volume.clamp(0.0, 1.0);
    if v <= 0.0001 {
        return 0.0;
    }
    if log_curve {
        v * v
    } else {
        v
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

#[derive(Debug, Clone, Copy)]
pub struct DspParams {
    pub volume: f32,
    pub muted: bool,
    /// 反向抵消超出“ref_lufs × 上限%”入耳响度的稳态衰减（dB，<= 0.0；0.0 表示未超上限，零缩放）。
    pub win_compensation_db: f32,
    pub log_volume_curve: bool,
}

/// 零分配实时音频 DSP 管线（运行于独立音频线程，只做纯线性无损衰减，绝不压缩动态或非线性削波）：
/// 对数/线性用户音量 × Windows 超额反向抵消（<= 1.0）
pub struct DspProcessor {
    smoothed_user_gain: f32,
    need_snap_gain: bool,
}

impl DspProcessor {
    pub fn new() -> Self {
        Self {
            smoothed_user_gain: 0.0,
            need_snap_gain: true,
        }
    }

    pub fn reset_for_new_track(&mut self) {
        self.need_snap_gain = true;
    }

    pub fn process_interleaved(
        &mut self,
        samples: &mut [f32],
        channels: usize,
        sample_rate: u32,
        params: DspParams,
    ) {
        if channels == 0 || samples.is_empty() {
            return;
        }
        let sr = sample_rate.max(8_000) as f32;
        let frames = samples.len() / channels;

        let comp_linear = db_to_linear(params.win_compensation_db.min(0.0));
        let user_vol = if params.muted {
            0.0
        } else {
            volume_to_gain(params.volume, params.log_volume_curve)
        };
        let target_user_gain = (user_vol * comp_linear).clamp(0.0, 1.0);

        if self.need_snap_gain {
            // 新曲首帧直接对齐目标衰减，防止从上一首轻歌切到响歌时残留高增益
            self.smoothed_user_gain = target_user_gain;
            self.need_snap_gain = false;
        }

        // 音量下压（系统音量突然拉高）用 2ms 极速衰减防爆冲；上调恢复用 15ms 丝滑过渡防咔哒声
        let vol_up_coeff = (-1.0 / (0.015 * sr)).exp();
        let vol_down_coeff = (-1.0 / (0.002 * sr)).exp();

        for f in 0..frames {
            let base = f * channels;
            let v_coeff = if target_user_gain < self.smoothed_user_gain {
                vol_down_coeff
            } else {
                vol_up_coeff
            };
            self.smoothed_user_gain =
                v_coeff * self.smoothed_user_gain + (1.0 - v_coeff) * target_user_gain;
            let total_gain = self.smoothed_user_gain;

            for c in 0..channels {
                samples[base + c] = (samples[base + c] * total_gain).clamp(-1.0, 1.0);
            }
        }
    }
}

fn compute_duration_secs(params: &CodecParameters) -> f64 {
    if let (Some(n_frames), Some(tb)) = (params.n_frames, params.time_base) {
        let t = tb.calc_time(n_frames);
        let secs = t.seconds as f64 + t.frac;
        if secs.is_finite() && secs > 0.0 {
            return secs;
        }
    }
    if let (Some(n_frames), Some(sr)) = (params.n_frames, params.sample_rate) {
        if sr > 0 {
            let secs = n_frames as f64 / sr as f64;
            if secs.is_finite() && secs > 0.0 {
                return secs;
            }
        }
    }
    0.0
}

// =========================================================================
// ReplayGain 2.0 / EBU R128 标签解析
// =========================================================================

fn normalize_tag_key(key: &str) -> String {
    let trimmed = key.trim();
    let tail = trimmed.rsplit(':').next().unwrap_or(trimmed);
    tail.trim().to_ascii_lowercase()
}

fn parse_leading_f32(raw: &str) -> Option<f32> {
    let s = raw.trim();
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == '.' || (idx == 0 && (ch == '+' || ch == '-')) {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    s[..end].parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_reference_lufs(raw: &str) -> Option<f32> {
    let v = parse_leading_f32(raw)?;
    let lower = raw.to_ascii_lowercase();
    if lower.contains("lufs") || lower.contains("lkfs") || v <= 0.0 {
        Some(v.clamp(-40.0, 0.0))
    } else if (60.0..=110.0).contains(&v) {
        // ReplayGain 2.0 标签中常见的 "89.0 dB" 等价于 -18.0 LUFS
        Some((v - 107.0).clamp(-40.0, 0.0))
    } else {
        None
    }
}

/// 从标签列表提取 ReplayGain 2.0 / R128 单曲积分响度（LUFS）。
fn extract_lufs_from_tags<'a>(tags: impl IntoIterator<Item = &'a Tag>) -> Option<f32> {
    let mut track_gain_db: Option<f32> = None;
    let mut ref_lufs: Option<f32> = None;
    let mut r128_track_gain_q78: Option<i32> = None;

    for tag in tags {
        let key = normalize_tag_key(&tag.key);
        let val = tag.value.to_string();
        match key.as_str() {
            "replaygain_track_gain" => {
                if let Some(g) = parse_leading_f32(&val) {
                    if (-40.0..=40.0).contains(&g) {
                        track_gain_db = Some(g);
                    }
                }
            }
            "replaygain_reference_loudness" => {
                if let Some(r) = parse_reference_lufs(&val) {
                    ref_lufs = Some(r);
                }
            }
            "r128_track_gain" => {
                if let Ok(q78) = val.trim().parse::<i32>() {
                    if (-10240..=10240).contains(&q78) {
                        r128_track_gain_q78 = Some(q78);
                    }
                }
            }
            _ => {}
        }
    }

    let lufs = if let Some(gain_db) = track_gain_db {
        let reference = ref_lufs.unwrap_or(RG2_DEFAULT_REF_LUFS);
        reference - gain_db
    } else if let Some(q78) = r128_track_gain_q78 {
        // RFC 7845 R128_TRACK_GAIN 以 -23.0 LUFS 为基准，单位为 1/256 dB
        -23.0 - (q78 as f32 / 256.0)
    } else {
        return None;
    };

    if lufs.is_finite() {
        let clamped = lufs.clamp(-60.0, 0.0);
        Some((clamped * 10.0).round() / 10.0)
    } else {
        None
    }
}

// =========================================================================
// ITU-R BS.1770-4 / EBU R128 K 加权 + 双门控 LUFS 测算（无标签曲目兜底）
// =========================================================================

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// ITU-R BS.1770-4 Stage 1：头部声学高架预滤波（按采样率双线性变换生成）。
fn bs1770_prefilter(sample_rate: f64) -> Biquad {
    let f0 = 1681.974450955533_f64;
    let db = 3.999843853973347_f64;
    let q = 0.7071752369554196_f64;
    let k = (std::f64::consts::PI * f0 / sample_rate).tan();
    let vh = 10.0_f64.powf(db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        z1: 0.0,
        z2: 0.0,
    }
}

/// ITU-R BS.1770-4 Stage 2：RLB 高通滤波（按采样率双线性变换生成）。
fn bs1770_rlb_filter(sample_rate: f64) -> Biquad {
    let f0 = 38.13547087602444_f64;
    let q = 0.5003270373238773_f64;
    let k = (std::f64::consts::PI * f0 / sample_rate).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: 1.0 / a0,
        b1: -2.0 / a0,
        b2: 1.0 / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        z1: 0.0,
        z2: 0.0,
    }
}

fn bs1770_channel_weight(ch_idx: usize, total_channels: usize) -> f64 {
    if total_channels <= 3 {
        1.0
    } else if total_channels == 4 {
        if ch_idx < 2 { 1.0 } else { 1.41 }
    } else {
        match ch_idx {
            0..=2 => 1.0,
            3 => {
                if total_channels >= 6 {
                    0.0 // LFE 不计入响度
                } else {
                    1.41
                }
            }
            _ => 1.41,
        }
    }
}

struct EbuR128Meter {
    sample_rate: u32,
    channels: usize,
    pre: Vec<Biquad>,
    rlb: Vec<Biquad>,
    weights: Vec<f64>,
    subblock_frames: usize,
    cur_subblock_energy: f64,
    cur_subblock_frames: usize,
    recent_subblocks: [f64; 4],
    recent_count: usize,
    block_powers: Vec<f64>,
    ungated_energy: f64,
    ungated_frames: u64,
}

impl EbuR128Meter {
    fn new(sample_rate: u32, channels: usize) -> Self {
        let sr = sample_rate.max(8_000);
        let ch = channels.max(1);
        let pre_proto = bs1770_prefilter(sr as f64);
        let rlb_proto = bs1770_rlb_filter(sr as f64);
        let weights = (0..ch).map(|i| bs1770_channel_weight(i, ch)).collect();
        let subblock_frames = ((sr as usize) / 10).max(1); // 100ms 步进，4 个组成 400ms 滑窗
        Self {
            sample_rate: sr,
            channels: ch,
            pre: vec![pre_proto; ch],
            rlb: vec![rlb_proto; ch],
            weights,
            subblock_frames,
            cur_subblock_energy: 0.0,
            cur_subblock_frames: 0,
            recent_subblocks: [0.0; 4],
            recent_count: 0,
            block_powers: Vec::new(),
            ungated_energy: 0.0,
            ungated_frames: 0,
        }
    }

    fn reconfigure_if_needed(&mut self, sample_rate: u32, channels: usize) {
        let sr = sample_rate.max(8_000);
        let ch = channels.max(1);
        if sr == self.sample_rate && ch == self.channels {
            return;
        }
        let pre_proto = bs1770_prefilter(sr as f64);
        let rlb_proto = bs1770_rlb_filter(sr as f64);
        self.sample_rate = sr;
        self.channels = ch;
        self.pre = vec![pre_proto; ch];
        self.rlb = vec![rlb_proto; ch];
        self.weights = (0..ch).map(|i| bs1770_channel_weight(i, ch)).collect();
        self.subblock_frames = ((sr as usize) / 10).max(1);
        self.reset_segment();
    }

    /// 跨 seek 窗口时重置滤波器与滑窗状态，避免不连续跳变引入假能量。
    fn reset_segment(&mut self) {
        for f in &mut self.pre {
            f.reset();
        }
        for f in &mut self.rlb {
            f.reset();
        }
        self.cur_subblock_energy = 0.0;
        self.cur_subblock_frames = 0;
        self.recent_subblocks = [0.0; 4];
        self.recent_count = 0;
    }

    fn push_interleaved(&mut self, samples: &[f32]) {
        let ch = self.channels;
        let frames = samples.len() / ch;
        for f in 0..frames {
            let base = f * ch;
            let mut frame_power = 0.0f64;
            for c in 0..ch {
                let x = samples[base + c] as f64;
                let y = self.rlb[c].process(self.pre[c].process(x));
                frame_power += self.weights[c] * y * y;
            }
            self.cur_subblock_energy += frame_power;
            self.cur_subblock_frames += 1;
            self.ungated_energy += frame_power;
            self.ungated_frames += 1;

            if self.cur_subblock_frames >= self.subblock_frames {
                let sub_mean = self.cur_subblock_energy / self.cur_subblock_frames as f64;
                self.cur_subblock_energy = 0.0;
                self.cur_subblock_frames = 0;

                if self.recent_count < 4 {
                    self.recent_subblocks[self.recent_count] = sub_mean;
                    self.recent_count += 1;
                } else {
                    self.recent_subblocks.rotate_left(1);
                    self.recent_subblocks[3] = sub_mean;
                }
                if self.recent_count == 4 {
                    let block_power = (self.recent_subblocks[0]
                        + self.recent_subblocks[1]
                        + self.recent_subblocks[2]
                        + self.recent_subblocks[3])
                        * 0.25;
                    self.block_powers.push(block_power);
                }
            }
        }
    }

    fn integrated_lufs(&self) -> Option<f32> {
        let abs_thresh = 10.0_f64.powf((R128_ABS_GATE_LUFS - R128_OFFSET_DB) / 10.0);

        let mut abs_sum = 0.0f64;
        let mut abs_cnt = 0usize;
        for &p in &self.block_powers {
            if p > abs_thresh {
                abs_sum += p;
                abs_cnt += 1;
            }
        }

        let final_power = if abs_cnt > 0 {
            let abs_mean = abs_sum / abs_cnt as f64;
            let rel_thresh = abs_mean * 10.0_f64.powf(R128_REL_GATE_LU / 10.0);
            let mut rel_sum = 0.0f64;
            let mut rel_cnt = 0usize;
            for &p in &self.block_powers {
                if p > abs_thresh && p >= rel_thresh {
                    rel_sum += p;
                    rel_cnt += 1;
                }
            }
            if rel_cnt > 0 {
                rel_sum / rel_cnt as f64
            } else {
                abs_mean
            }
        } else if self.ungated_frames > 0 {
            self.ungated_energy / self.ungated_frames as f64
        } else {
            return None;
        };

        if final_power > 1e-10 {
            let lufs = (R128_OFFSET_DB + 10.0 * final_power.log10()) as f32;
            if lufs.is_finite() {
                let clamped = lufs.clamp(-60.0, 0.0);
                return Some((clamped * 10.0).round() / 10.0);
            }
        }
        None
    }
}

/// 单次 Symphonia 探测同时获取曲目时长与 ReplayGain 2.0 / EBU R128 响度（LUFS）：
/// 1. 优先读取文件内置的 `REPLAYGAIN_TRACK_GAIN` / `R128_TRACK_GAIN` 标签（零解码、毫秒级且与 RG 2.0 工具完全一致）；
/// 2. 无标签曲目兜底使用 ITU-R BS.1770-4 K 加权 + EBU R128 双门控测算 LUFS。
pub fn probe_track_audio(path: &Path) -> Option<TrackAudioProbe> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?;
    let track_id = track.id;
    let params = track.codec_params.clone();
    let sr = params.sample_rate.unwrap_or(44_100).max(8_000);
    let init_ch = params.channels.map(|c| c.count()).unwrap_or(2).max(1);
    let duration = compute_duration_secs(&params);

    // 1. 优先读取容器外/容器内 ReplayGain 2.0 / R128 标签
    let mut tag_lufs = None;
    if let Some(probed_meta) = probed.metadata.get() {
        if let Some(rev) = probed_meta.current() {
            tag_lufs = extract_lufs_from_tags(rev.tags());
        }
    }
    if tag_lufs.is_none() {
        if let Some(rev) = probed.format.metadata().current() {
            tag_lufs = extract_lufs_from_tags(rev.tags());
        }
    }
    if let Some(lufs) = tag_lufs {
        return Some(TrackAudioProbe {
            duration,
            lufs: Some(lufs),
        });
    }

    // 2. 无 RG 2.0 标签：兜底使用 BS.1770-4 K 加权 + EBU R128 双门控抽样测算 LUFS
    let Ok(mut decoder) = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())
    else {
        return Some(TrackAudioProbe {
            duration,
            lufs: None,
        });
    };

    // 抽样点：短曲直接扫前 16 秒；长曲在 15%/35%/55%/75% 四个位置各抽样 2 秒
    let sample_positions: Vec<f64> = if duration > 45.0 {
        vec![
            duration * 0.15,
            duration * 0.35,
            duration * 0.55,
            duration * 0.75,
        ]
    } else {
        vec![0.0]
    };
    let mut frames_per_window: usize = if sample_positions.len() > 1 {
        (sr as usize) * 2
    } else {
        (sr as usize) * 16
    };

    let mut meter = EbuR128Meter::new(sr, init_ch);
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut sbuf_spec: Option<SignalSpec> = None;

    for (idx, &pos) in sample_positions.iter().enumerate() {
        let mut fallback_sequential = false;
        if pos > 0.5 {
            if probed
                .format
                .seek(
                    SeekMode::Coarse,
                    SeekTo::Time {
                        time: Time::from(pos),
                        track_id: Some(track_id),
                    },
                )
                .is_err()
            {
                if idx == 0 {
                    // 无索引不可寻址流：降级顺序解码前 16 秒，不再直接放弃
                    frames_per_window = (sr as usize) * 16;
                    fallback_sequential = true;
                } else {
                    break;
                }
            } else {
                decoder.reset();
                meter.reset_segment();
            }
        }

        let mut window_frames = 0usize;
        while window_frames < frames_per_window {
            let packet = match probed.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::ResetRequired) => {
                    decoder.reset();
                    continue;
                }
                Err(_) => break,
            };
            if packet.track_id() != track_id {
                continue;
            }
            let decoded = match decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => break,
            };

            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let ch = spec.channels.count().max(1);
            meter.reconfigure_if_needed(spec.rate, ch);

            let need_realloc = match (&sbuf, &sbuf_spec) {
                (Some(b), Some(ps)) => *ps != spec || b.capacity() < frames * ch,
                _ => true,
            };
            if need_realloc {
                sbuf = Some(SampleBuffer::<f32>::new(frames as u64, spec));
                sbuf_spec = Some(spec);
            }
            let buf = sbuf.as_mut().unwrap();
            buf.copy_interleaved_ref(decoded);
            meter.push_interleaved(buf.samples());

            window_frames += frames;
        }

        if fallback_sequential {
            break;
        }
    }

    Some(TrackAudioProbe {
        duration,
        lufs: meter.integrated_lufs(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphonia::core::meta::Value;

    #[test]
    fn dsp_applies_pure_linear_gain_without_clipping_transients() {
        let mut dsp = DspProcessor::new();
        let mut samples = vec![0.95f32, -0.95, 0.5, -0.5, 0.99, -0.99];
        let orig = samples.clone();
        dsp.process_interleaved(
            &mut samples,
            2,
            44_100,
            DspParams {
                volume: 1.0,
                muted: false,
                win_compensation_db: -6.0206, // ~0.5x
                log_volume_curve: true,
            },
        );
        for (out, src) in samples.iter().zip(orig.iter()) {
            let expected = src * db_to_linear(-6.0206);
            assert!(
                (out - expected).abs() < 1e-4,
                "expected pure linear scaling: got={out}, expected={expected}"
            );
        }
    }

    #[test]
    fn compensation_accounts_for_app_volume_without_double_attenuation() {
        let ref_lufs = -14.0;
        let track_lufs = -14.0;
        let ceiling_db = -28.0; // e.g. 15%

        // App at 100% (0 dB), Windows 8 dB above ceiling -> compensate -8 dB
        let comp_full = compute_windows_compensation_db(
            15,
            ref_lufs,
            Some(ceiling_db),
            -20.0,
            -65.25,
            0.0,
            track_lufs,
            1.0,
        );
        assert!((comp_full - (-8.0)).abs() < 1e-3, "got {comp_full}");

        // App at 50% log curve (0.25 -> -12.04 dB), Windows 8 dB above ceiling -> still below ceiling
        let comp_half = compute_windows_compensation_db(
            15,
            ref_lufs,
            Some(ceiling_db),
            -20.0,
            -65.25,
            0.0,
            track_lufs,
            0.25,
        );
        assert_eq!(comp_half, 0.0);

        // App at 50% log curve (-12.04 dB), Windows at 0 dB (+28 dB above ceiling) -> only compensate excess ~15.96 dB
        let comp_high = compute_windows_compensation_db(
            15,
            ref_lufs,
            Some(ceiling_db),
            0.0,
            -65.25,
            0.0,
            track_lufs,
            0.25,
        );
        let expected = -(28.0 + 20.0 * 0.25f32.log10());
        assert!(
            (comp_high - expected).abs() < 1e-3,
            "got {comp_high}, expected {expected}"
        );

        // Louder track (-10 LUFS vs -14 LUFS ref) at exact ceiling -> compensate -4 dB
        let comp_loud = compute_windows_compensation_db(
            15,
            ref_lufs,
            Some(ceiling_db),
            ceiling_db,
            -65.25,
            0.0,
            -10.0,
            1.0,
        );
        assert!((comp_loud - (-4.0)).abs() < 1e-3, "got {comp_loud}");

        // Muted -> no compensation
        let comp_muted = compute_windows_compensation_db(
            15,
            ref_lufs,
            Some(ceiling_db),
            0.0,
            -65.25,
            0.0,
            track_lufs,
            0.0,
        );
        assert_eq!(comp_muted, 0.0);
    }

    #[test]
    fn estimate_ceiling_db_scales_with_device_dynamic_range() {
        // Standard -65.25..0 dB device matches 34 * log10(c)
        let std_15 = estimate_windows_ceiling_db(15, -65.25, 0.0);
        assert!((std_15 - (-28.01)).abs() < 0.1, "std_15={std_15}");

        // Narrow-range Bluetooth headset (-30..0 dB) should be proportionally shallower
        let bt_15 = estimate_windows_ceiling_db(15, -30.0, 0.0);
        assert!(bt_15 > -15.0 && bt_15 < -11.0, "bt_15={bt_15}");

        // Wide-range USB DAC (-96..0 dB) should be proportionally deeper
        let dac_15 = estimate_windows_ceiling_db(15, -96.0, 0.0);
        assert!(dac_15 > -44.0 && dac_15 < -38.0, "dac_15={dac_15}");
    }

    #[test]
    fn parses_replaygain_2_and_r128_tags() {
        // Standard RG 2.0 (default -18 LUFS reference)
        let tags = vec![Tag::new(
            None,
            "REPLAYGAIN_TRACK_GAIN",
            Value::String("-6.25 dB".into()),
        )];
        assert_eq!(extract_lufs_from_tags(&tags), Some(-11.8));

        // Explicit LUFS reference + iTunes freeform key
        let tags_custom = vec![
            Tag::new(
                None,
                "----:com.apple.iTunes:replaygain_track_gain",
                Value::String("+2.0 dB".into()),
            ),
            Tag::new(
                None,
                "REPLAYGAIN_REFERENCE_LOUDNESS",
                Value::String("-14.0 LUFS".into()),
            ),
        ];
        assert_eq!(extract_lufs_from_tags(&tags_custom), Some(-16.0));

        // Legacy 89.0 dB reference written by foobar2000/rsgain -> -18.0 LUFS
        let tags_89 = vec![
            Tag::new(
                None,
                "REPLAYGAIN_TRACK_GAIN",
                Value::String("-4.0 dB".into()),
            ),
            Tag::new(
                None,
                "REPLAYGAIN_REFERENCE_LOUDNESS",
                Value::String("89.0 dB".into()),
            ),
        ];
        assert_eq!(extract_lufs_from_tags(&tags_89), Some(-14.0));

        // RFC 7845 R128_TRACK_GAIN (-23 LUFS reference, Q7.8)
        let tags_r128 = vec![Tag::new(
            None,
            "R128_TRACK_GAIN",
            Value::String("-2304".into()), // -9.0 dB -> track is -14.0 LUFS
        )];
        assert_eq!(extract_lufs_from_tags(&tags_r128), Some(-14.0));
    }

    #[test]
    fn ebu_r128_meter_measures_1khz_stereo_sine_accurately() {
        // ITU-R BS.1770-4 校准参考：双声道 1kHz 满幅正弦波（0 dBFS peak）≈ -0.691 + 0 + K(1kHz) ≈ 0.0 LUFS（实际约 -0.0 LUFS? 不，0 dBFS 峰值正弦波单声道 RMS = -3.01 dBFS，双声道能量和 = 0 dBFS，加上 1kHz K 加权约 +0.69 dB 与 -0.691 抵消 -> 约 0.0 LUFS；
        // 因此 -20 dBFS 峰值的双声道 1kHz 正弦波 ≈ -20.0 LUFS）
        let sr = 48_000u32;
        let amp = db_to_linear(-20.0);
        let total_frames = sr as usize * 2;
        let mut samples = Vec::with_capacity(total_frames * 2);
        for i in 0..total_frames {
            let s = amp * (2.0 * std::f32::consts::PI * 997.0 * i as f32 / sr as f32).sin();
            samples.push(s);
            samples.push(s);
        }
        let mut meter = EbuR128Meter::new(sr, 2);
        meter.push_interleaved(&samples);
        let lufs = meter.integrated_lufs().expect("should measure LUFS");
        assert!(
            (lufs - (-20.0)).abs() <= 0.3,
            "expected ~ -20.0 LUFS for -20 dBFS peak stereo 997Hz sine, got {lufs}"
        );
    }
}

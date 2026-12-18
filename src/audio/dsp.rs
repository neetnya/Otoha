use std::fs::File;
use std::path::Path;

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// 默认上限基准响度（96 dB SPL ≈ -11.0 dBFS RMS，贴合现代流行/ACG 曲库常见响度）。
/// 设定上限 X% 的物理含义为“入耳最大响度不超过 ref_db 曲目在 Windows X% 下的响度”。
pub const DEFAULT_CEILING_REF_DB: i32 = 96;
const NOISE_GATE_RMS_DB: f32 = -50.0;

/// 将 ReplayGain/MP3Gain 标尺的 dB（89 dB ↔ -18 dBFS，90 dB ↔ -17 dBFS，100 dB ↔ -7 dBFS）
/// 换算为数字音频 dBFS RMS。
pub fn spl_db_to_dbfs(spl_db: i32) -> f32 {
    (spl_db.clamp(60, 110) as f32 - 107.0).clamp(-47.0, 0.0)
}

#[derive(Debug, Clone, Copy)]
pub struct TrackAudioProbe {
    pub duration: f64,
    pub rms_db: Option<f32>,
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

/// 方案 B：按“ceiling_ref_db × 上限百分比 = 最大入耳响度”计算纯线性衰减反向抵消（永不放大、不做动态压缩或削波）。
///
/// 返回 `comp_db`（<= 0.0）：
/// 稳态反向衰减 dB，使 `track_rms_db + user_vol_db + win_db + comp_db <= ref_rms_dbfs + target_win_db`。
/// 轻歌或软件内调低音量时自动享有充足余量（拉高 Windows 音量可正常变响），真实入耳触及 `ref_db × ceiling%` 后再线性封顶。
pub fn compute_windows_compensation_db(
    ceiling_pct: i32,
    ceiling_ref_db: i32,
    exact_ceiling_db: Option<f32>,
    win_db: f32,
    min_db: f32,
    max_db: f32,
    track_rms_db: f32,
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
    let ref_rms_dbfs = spl_db_to_dbfs(ceiling_ref_db);
    let max_ear_rms_db = ref_rms_dbfs + target_win_db;
    let cur_ear_rms_db = track_rms_db + user_vol_db + win_db;
    -(cur_ear_rms_db - max_ear_rms_db).max(0.0)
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
    /// 反向抵消超出“ref_db × 上限%”入耳响度的稳态衰减（dB，<= 0.0；0.0 表示未超上限，零缩放）。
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

/// 单次 Symphonia 探测同时获取曲目时长与只读门控 RMS 响度（dBFS），
/// 供 `ref_db × 上限%` 精确封顶计算（绝不修改/放大原始音频），并复用 SampleBuffer 减少分配。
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
    let duration = compute_duration_secs(&params);

    let Ok(mut decoder) = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())
    else {
        return Some(TrackAudioProbe {
            duration,
            rms_db: None,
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

    let gate_block_sq = db_to_linear(NOISE_GATE_RMS_DB).powi(2);
    let mut gated_energy_sum = 0.0f64;
    let mut gated_sample_count = 0u64;
    let mut ungated_energy_sum = 0.0f64;
    let mut ungated_sample_count = 0u64;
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
            let samples = buf.samples();

            let mut block_sq = 0.0f64;
            for &s in samples {
                block_sq += (s as f64) * (s as f64);
            }
            let n = samples.len() as u64;
            if n > 0 {
                let mean_sq = block_sq / n as f64;
                ungated_energy_sum += block_sq;
                ungated_sample_count += n;
                if mean_sq >= gate_block_sq as f64 {
                    gated_energy_sum += block_sq;
                    gated_sample_count += n;
                }
            }

            window_frames += frames;
        }

        if fallback_sequential {
            break;
        }
    }

    let rms_sq = if gated_sample_count > 1024 {
        gated_energy_sum / gated_sample_count as f64
    } else if ungated_sample_count > 0 {
        ungated_energy_sum / ungated_sample_count as f64
    } else {
        return Some(TrackAudioProbe {
            duration,
            rms_db: None,
        });
    };

    let rms_db = if rms_sq > 1e-10 {
        let db = (10.0 * rms_sq.log10()) as f32;
        if db.is_finite() {
            Some((db * 10.0).round() / 10.0)
        } else {
            None
        }
    } else {
        None
    };

    Some(TrackAudioProbe { duration, rms_db })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let ref_db = 90;
        let track_rms_db = spl_db_to_dbfs(90); // -17 dBFS
        let ceiling_db = -28.0; // e.g. 15%

        // App at 100% (0 dB), Windows 8 dB above ceiling -> compensate -8 dB
        let comp_full = compute_windows_compensation_db(
            15,
            ref_db,
            Some(ceiling_db),
            -20.0,
            -65.25,
            0.0,
            track_rms_db,
            1.0,
        );
        assert!((comp_full - (-8.0)).abs() < 1e-3, "got {comp_full}");

        // App at 50% log curve (0.25 -> -12.04 dB), Windows 8 dB above ceiling -> still below ceiling
        let comp_half = compute_windows_compensation_db(
            15,
            ref_db,
            Some(ceiling_db),
            -20.0,
            -65.25,
            0.0,
            track_rms_db,
            0.25,
        );
        assert_eq!(comp_half, 0.0);

        // App at 50% log curve (-12.04 dB), Windows at 0 dB (+28 dB above ceiling) -> only compensate excess ~15.96 dB
        let comp_high = compute_windows_compensation_db(
            15,
            ref_db,
            Some(ceiling_db),
            0.0,
            -65.25,
            0.0,
            track_rms_db,
            0.25,
        );
        let expected = -(28.0 + 20.0 * 0.25f32.log10());
        assert!((comp_high - expected).abs() < 1e-3, "got {comp_high}, expected {expected}");

        // Muted -> no compensation
        let comp_muted = compute_windows_compensation_db(
            15,
            ref_db,
            Some(ceiling_db),
            0.0,
            -65.25,
            0.0,
            track_rms_db,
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
}

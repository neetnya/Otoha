use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// 目标舒适响度（-18 dBFS RMS ≈ 标准 ReplayGain 89 dB SPL）。
/// 100 dB 过响曲目会被自然压低 ~10-12 dB，过小声曲目会被温和拉齐。
pub const TARGET_RMS_DB: f32 = -18.0;
/// 默认上限基准响度（90 dB SPL ≈ -17.0 dBFS RMS）。
/// 设定上限 X% 的物理含义为“入耳最大响度不超过 ref_db 曲目在 Windows X% 下的响度”。
pub const DEFAULT_CEILING_REF_DB: i32 = 90;
const NOISE_GATE_RMS_DB: f32 = -50.0;
const MIN_TRACK_GAIN_DB: f32 = -24.0;
const MAX_TRACK_GAIN_DB: f32 = 14.0;

/// 将 ReplayGain/MP3Gain 标尺的 dB（89 dB ↔ -18 dBFS，90 dB ↔ -17 dBFS，100 dB ↔ -7 dBFS）
/// 换算为数字音频 dBFS RMS。
pub fn spl_db_to_dbfs(spl_db: i32) -> f32 {
    (spl_db.clamp(60, 110) as f32 - 107.0).clamp(-47.0, 0.0)
}

#[derive(Debug, Clone, Copy)]
pub struct LoudnessAnalysis {
    pub rms_db: f32,
    pub gain_db: f32,
}

/// 估算 Windows 系统音量标量百分比对应的设备 dB（贴合 Win7/10/11 标准音频对数曲线）。
pub fn estimate_windows_ceiling_db(ceiling_pct: i32, min_db: f32, max_db: f32) -> f32 {
    let pct = ceiling_pct.clamp(1, 100);
    if pct >= 100 {
        return max_db;
    }
    let c = (pct as f32 / 100.0).max(0.005);
    (max_db + 34.0 * c.log10()).clamp(min_db, max_db)
}

/// 方案 B 升级版：按“ceiling_ref_db × 上限百分比 = 最大入耳响度”计算反向抵消与峰值天花板。
///
/// 返回 `(comp_db, peak_limit_db)`（均 <= 0.0）：
/// - `comp_db`：施加在曲目上的稳态反向衰减 dB，使 `played_rms_db + win_db + comp_db <= ref_rms_dbfs + target_win_db`。
///   轻歌自动享有充足余量（拉高 Windows 音量能正常变响），直到触及 `ref_db × ceiling%` 才封顶；
///   若关闭均衡播放高于 `ref_db` 的过响曲目，也会被准确压回 `ref_db × ceiling%`。
/// - `peak_limit_db`：软限幅器的 PCM 峰值天花板，为稳态上限留出 10 dB 瞬态动态余量（不超过 0 dBFS），防止尖峰爆耳。
pub fn compute_windows_compensation_db(
    ceiling_pct: i32,
    ceiling_ref_db: i32,
    exact_ceiling_db: Option<f32>,
    _win_scalar: f32,
    win_db: f32,
    min_db: f32,
    max_db: f32,
    played_rms_db: f32,
) -> (f32, f32) {
    let pct = ceiling_pct.clamp(1, 100);
    if pct >= 100 {
        return (0.0, 0.0);
    }
    let target_win_db = match exact_ceiling_db {
        Some(db) if db.is_finite() => db.clamp(min_db, max_db),
        _ => estimate_windows_ceiling_db(pct, min_db, max_db),
    };
    let ref_rms_dbfs = spl_db_to_dbfs(ceiling_ref_db);
    let max_ear_rms_db = ref_rms_dbfs + target_win_db;
    let cur_ear_rms_db = played_rms_db + win_db;
    let comp_db = -(cur_ear_rms_db - max_ear_rms_db).max(0.0);

    let ref_peak_dbfs = (ref_rms_dbfs + 10.0).min(0.0);
    let max_ear_peak_db = ref_peak_dbfs + target_win_db;
    let peak_limit_db = (max_ear_peak_db - win_db).min(0.0);
    (comp_db, peak_limit_db)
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
    /// 反向抵消超出“100dB × 上限%”入耳响度的稳态衰减（dB，<= 0.0；0.0 表示未超上限，零缩放）。
    pub win_compensation_db: f32,
    /// 软限幅器的 PCM 峰值天花板（dB，<= 0.0；保证瞬态峰值永远 <= 0 dBFS × 上限%）。
    pub win_peak_limit_db: f32,
    pub loudness_norm_enabled: bool,
    pub limiter_enabled: bool,
    pub log_volume_curve: bool,
    /// 已缓存的单曲恒定响度补偿（dB）；None 表示尚未扫描，临时启用温和实时 AGC 兜底。
    pub track_gain_db: Option<f32>,
}

/// 零分配实时音频 DSP 管线（运行于独立音频线程）：
/// 1) 曲目级恒定响度均衡（或未扫描时的温和门控实时 AGC）
/// 2) 对数/线性用户音量 × 当前输出设备物理上限
/// 3) 立体声联动软限幅器（绝对锁死在设备物理上限以内，杜绝爆耳偷袭）
pub struct DspProcessor {
    smoothed_user_gain: f32,
    smoothed_norm_gain: f32,
    // 未扫描曲目的实时慢速 RMS 兜底状态
    agc_rms_sq: f32,
    agc_gain: f32,
    // 软限幅器包络状态
    limiter_env: f32,
}

impl DspProcessor {
    pub fn new() -> Self {
        Self {
            smoothed_user_gain: 0.0,
            smoothed_norm_gain: 1.0,
            agc_rms_sq: 0.01,
            agc_gain: 1.0,
            limiter_env: 0.0,
        }
    }

    pub fn reset_for_new_track(&mut self) {
        self.agc_rms_sq = 0.015; // 从偏保守响度起步，防止新歌开头爆响
        self.agc_gain = 1.0;
        self.limiter_env = 0.0;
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
        let target_user_gain = user_vol * comp_linear;

        // 音量下压（系统音量突然拉高）用 2ms 极速衰减防爆冲；上调恢复用 15ms 丝滑过渡防咔哒声
        let vol_up_coeff = (-1.0 / (0.015 * sr)).exp();
        let vol_down_coeff = (-1.0 / (0.002 * sr)).exp();

        // 实时 AGC 参数（仅在未扫描到单曲增益时生效）
        let rms_alpha = (-1.0 / (0.35 * sr)).exp();
        let agc_down_coeff = (-1.0 / (0.08 * sr)).exp(); // 遇到 100dB 爆响快速压低
        let agc_up_coeff = (-1.0 / (1.80 * sr)).exp();   // 遇到小声歌缓慢自然抬升
        let gate_sq = db_to_linear(NOISE_GATE_RMS_DB).powi(2);

        // 限幅器：0.8ms 极速起控 + 90ms 自然释放，天花板锁死在 0 dBFS × 上限% 以内
        let lim_attack = (-1.0 / (0.0008 * sr)).exp();
        let lim_release = (-1.0 / (0.090 * sr)).exp();
        let peak_limit_linear = db_to_linear(params.win_peak_limit_db.min(0.0));
        let hard_ceiling = (peak_limit_linear * 0.98).max(1e-5);

        let fixed_norm_gain = if !params.loudness_norm_enabled {
            Some(1.0)
        } else {
            params.track_gain_db.map(|db| {
                db_to_linear(db.clamp(MIN_TRACK_GAIN_DB, MAX_TRACK_GAIN_DB))
            })
        };

        for f in 0..frames {
            let base = f * channels;

            // 1) 计算当前帧响度均衡增益
            let norm_gain = if let Some(fixed) = fixed_norm_gain {
                self.smoothed_norm_gain =
                    vol_up_coeff * self.smoothed_norm_gain + (1.0 - vol_up_coeff) * fixed;
                self.smoothed_norm_gain
            } else {
                // 未扫描曲目：实时门控 RMS 慢速跟踪
                let mut frame_sq = 0.0f32;
                for c in 0..channels.min(2) {
                    let s = samples[base + c];
                    frame_sq += s * s;
                }
                frame_sq /= channels.min(2) as f32;
                self.agc_rms_sq = rms_alpha * self.agc_rms_sq + (1.0 - rms_alpha) * frame_sq;

                if self.agc_rms_sq > gate_sq {
                    let cur_db = 10.0 * self.agc_rms_sq.log10();
                    let desired_db = (TARGET_RMS_DB - cur_db).clamp(-18.0, 12.0);
                    let desired_lin = db_to_linear(desired_db);
                    let coeff = if desired_lin < self.agc_gain {
                        agc_down_coeff
                    } else {
                        agc_up_coeff
                    };
                    self.agc_gain = coeff * self.agc_gain + (1.0 - coeff) * desired_lin;
                }
                self.smoothed_norm_gain = self.agc_gain;
                self.agc_gain
            };

            // 2) 应用用户音量 × Windows 超额反向抵消（下压 2ms 极速防冲，上调 15ms 丝滑过渡）
            let v_coeff = if target_user_gain < self.smoothed_user_gain {
                vol_down_coeff
            } else {
                vol_up_coeff
            };
            self.smoothed_user_gain =
                v_coeff * self.smoothed_user_gain + (1.0 - v_coeff) * target_user_gain;
            let total_gain = norm_gain * self.smoothed_user_gain;

            let mut peak = 0.0f32;
            for c in 0..channels {
                let v = samples[base + c] * total_gain;
                samples[base + c] = v;
                peak = peak.max(v.abs());
            }

            // 3) 立体声联动软限幅器：绝对不允许突破当前设备的物理天花板
            if params.limiter_enabled {
                let lim_coeff = if peak > self.limiter_env {
                    lim_attack
                } else {
                    lim_release
                };
                self.limiter_env = lim_coeff * self.limiter_env + (1.0 - lim_coeff) * peak;

                if self.limiter_env > hard_ceiling {
                    let reduction = hard_ceiling / self.limiter_env;
                    for c in 0..channels {
                        samples[base + c] *= reduction;
                    }
                }
                // 最终防超冲软钳位（tanh 过渡，防止瞬态尖峰超过 hard_ceiling）
                for c in 0..channels {
                    let s = samples[base + c];
                    if s.abs() > hard_ceiling * 0.95 {
                        let norm = s / hard_ceiling;
                        samples[base + c] = norm.tanh() * hard_ceiling;
                    }
                }
            } else {
                // 即便关掉软限幅，仍保证不超过 0 dBFS 防 DAC 削波
                for c in 0..channels {
                    samples[base + c] = samples[base + c].clamp(-1.0, 1.0);
                }
            }
        }
    }
}

/// 后台快速响度分析：对曲目进行代表性片段抽样解码，计算门控 RMS 响度与峰值，
/// 返回原始 RMS 响度（dBFS）与建议的恒定补偿增益（dB），供 `library.json` 持久化复用。
pub fn analyze_track_loudness(path: &Path) -> Option<LoudnessAnalysis> {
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
    let duration_secs = params
        .n_frames
        .map(|n| n as f64 / sr as f64)
        .unwrap_or(0.0);

    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .ok()?;

    // 抽样点：短曲直接扫前 24 秒；长曲在 15%/35%/55%/75% 四个位置各抽样 ~3.5 秒（单首仅需 ~20ms）
    let sample_positions: Vec<f64> = if duration_secs > 45.0 {
        vec![
            duration_secs * 0.15,
            duration_secs * 0.35,
            duration_secs * 0.55,
            duration_secs * 0.75,
        ]
    } else {
        vec![0.0]
    };
    let frames_per_window: usize = if sample_positions.len() > 1 {
        (sr as usize) * 3
    } else {
        (sr as usize) * 24
    };

    let gate_block_sq = db_to_linear(NOISE_GATE_RMS_DB).powi(2);
    let mut gated_energy_sum = 0.0f64;
    let mut gated_sample_count = 0u64;
    let mut ungated_energy_sum = 0.0f64;
    let mut ungated_sample_count = 0u64;
    let mut max_peak = 0.0f32;

    for &pos in &sample_positions {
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
                break;
            }
            decoder.reset();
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
            let mut sbuf = SampleBuffer::<f32>::new(frames as u64, spec);
            sbuf.copy_interleaved_ref(decoded);
            let samples = sbuf.samples();

            let mut block_sq = 0.0f64;
            for &s in samples {
                let a = s.abs();
                if a > max_peak {
                    max_peak = a;
                }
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
    }

    let rms_sq = if gated_sample_count > 1024 {
        gated_energy_sum / gated_sample_count as f64
    } else if ungated_sample_count > 0 {
        ungated_energy_sum / ungated_sample_count as f64
    } else {
        return None;
    };

    if rms_sq <= 1e-10 {
        return None;
    }

    let rms_db = (10.0 * rms_sq.log10()) as f32;
    let mut gain_db = (TARGET_RMS_DB - rms_db).clamp(MIN_TRACK_GAIN_DB, MAX_TRACK_GAIN_DB);

    // 防止极高动态小声曲目过度拉高造成严重削波（留出 3dB 余量给软限幅平滑吸收）
    if max_peak > 1e-4 {
        let peak_db = 20.0 * max_peak.log10();
        let max_safe_boost = 3.0 - peak_db;
        if gain_db > max_safe_boost {
            gain_db = max_safe_boost.clamp(MIN_TRACK_GAIN_DB, MAX_TRACK_GAIN_DB);
        }
    }

    if gain_db.is_finite() && rms_db.is_finite() {
        Some(LoudnessAnalysis {
            rms_db: (rms_db * 10.0).round() / 10.0,
            gain_db: (gain_db * 10.0).round() / 10.0,
        })
    } else {
        None
    }
}

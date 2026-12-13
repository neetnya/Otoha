use std::fs::File;
use std::path::Path;

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

/// 基于 Symphonia 的纯 Rust 音频解码器，支持多声道归一化下混及高质量 16-tap Blackman-Sinc 兜底重采样。
const SINC_HALF_TAPS: usize = 8;

pub struct AudioDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    src_sample_rate: u32,
    src_channels: usize,
    duration_seconds: f64,
    current_frame: u64,

    /// 复用的解码采样缓冲（避免音频线程热循环每包堆分配）
    sample_buf: Option<SampleBuffer<f32>>,
    sample_buf_spec: Option<SignalSpec>,
    /// 解码后归一为立体声（交错 L/R f32）的缓冲队列
    stereo_buf: Vec<f32>,
    stereo_pos: usize,
    /// 16-tap 窗化 Sinc 抗混叠重采样状态（仅当 WASAPI 回退到非源采样率时启用）
    resample_frac: f64,
    sinc_buf: Vec<(f32, f32)>,
    sinc_center: usize,
    sinc_real_end: usize,
    sinc_inited: bool,
    sinc_padded_tail: bool,
    eof: bool,
}

impl AudioDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("无法打开文件: {e}"))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("无法识别音频格式: {e}"))?;

        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "文件中没有可解码的音频轨".to_string())?;

        let track_id = track.id;
        let params = track.codec_params.clone();

        let time_base = params.time_base;
        let src_sample_rate = params.sample_rate.unwrap_or(44_100);
        let src_channels = params.channels.map(|c| c.count()).unwrap_or(2).max(1);

        let duration_seconds = compute_duration(&params);

        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("无法创建解码器: {e}"))?;

        Ok(Self {
            format,
            decoder,
            track_id,
            time_base,
            src_sample_rate,
            src_channels,
            duration_seconds,
            current_frame: 0,
            sample_buf: None,
            sample_buf_spec: None,
            stereo_buf: Vec::new(),
            stereo_pos: 0,
            resample_frac: 0.0,
            sinc_buf: Vec::new(),
            sinc_center: 0,
            sinc_real_end: 0,
            sinc_inited: false,
            sinc_padded_tail: false,
            eof: false,
        })
    }

    /// 返回解码器真实采样率（必要时预解首包以获取准确的流采样率，如 HE-AAC/SBR）。
    pub fn sample_rate(&mut self) -> u32 {
        if self.stereo_pos + 2 > self.stereo_buf.len() && !self.eof {
            self.fill_next_packet();
        }
        self.src_sample_rate
    }

    pub fn duration_seconds(&self) -> f64 {
        self.duration_seconds
    }

    pub fn position_seconds(&self) -> f64 {
        if self.src_sample_rate == 0 {
            0.0
        } else {
            self.current_frame as f64 / self.src_sample_rate as f64
        }
    }

    pub fn is_eof(&self) -> bool {
        if !self.eof || self.stereo_pos < self.stereo_buf.len() {
            return false;
        }
        !self.sinc_inited || self.sinc_center >= self.sinc_real_end
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let clamped = if self.duration_seconds > 0.0 {
            seconds.clamp(0.0, self.duration_seconds)
        } else {
            seconds.max(0.0)
        };

        let target = Time::from(clamped);
        let seeked = self
            .format
            .seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: target,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("跳转失败: {e}"))?;

        self.decoder.reset();
        self.stereo_buf.clear();
        self.stereo_pos = 0;
        self.resample_frac = 0.0;
        self.sinc_buf.clear();
        self.sinc_center = 0;
        self.sinc_real_end = 0;
        self.sinc_inited = false;
        self.sinc_padded_tail = false;
        self.eof = false;
        // 将容器 time_base 时间戳换算为真实秒数，再转源采样率帧号（修复 M4A/MP4/MKV 跳转错位）
        let actual_secs = self
            .time_base
            .map(|tb| {
                let t = tb.calc_time(seeked.actual_ts);
                t.seconds as f64 + t.frac
            })
            .filter(|s| s.is_finite() && *s >= 0.0)
            .unwrap_or(clamped);
        self.current_frame = (actual_secs * self.src_sample_rate as f64).round().max(0.0) as u64;
        Ok(())
    }

    /// 填充目标声道、目标采样率的交错 f32 帧；返回实际写入的帧数（小于请求帧数即已到 EOF）。
    pub fn read_frames(
        &mut self,
        out: &mut [f32],
        target_sample_rate: u32,
        target_channels: usize,
    ) -> usize {
        if target_channels == 0 || out.is_empty() {
            return 0;
        }
        let max_frames = out.len() / target_channels;
        let mut written = 0usize;

        // 若缓冲为空先解码首包，保证使用真实解码后的 src_sample_rate 计算重采样步长
        if self.stereo_pos + 2 > self.stereo_buf.len() && !self.eof {
            self.fill_next_packet();
        }

        if self.src_sample_rate == target_sample_rate {
            while written < max_frames {
                if let Some((l, r)) = self.next_stereo_frame() {
                    write_channel_frame(&mut out[written * target_channels..], target_channels, l, r);
                    written += 1;
                } else {
                    break;
                }
            }
        } else {
            let step = self.src_sample_rate as f64 / target_sample_rate as f64;
            let cutoff = (target_sample_rate as f64 / self.src_sample_rate as f64).min(1.0);

            if !self.sinc_inited {
                self.sinc_buf.clear();
                self.sinc_buf.resize(SINC_HALF_TAPS, (0.0, 0.0));
                self.sinc_center = SINC_HALF_TAPS;
                self.sinc_real_end = SINC_HALF_TAPS;
                self.sinc_padded_tail = false;
                self.sinc_inited = true;
            }

            while written < max_frames {
                let needed_end = self.sinc_center + SINC_HALF_TAPS + 1;
                while self.sinc_buf.len() < needed_end && !self.sinc_padded_tail {
                    if let Some(frame) = self.next_stereo_frame() {
                        self.sinc_buf.push(frame);
                        self.sinc_real_end += 1;
                    } else {
                        self.sinc_buf
                            .resize(self.sinc_buf.len() + SINC_HALF_TAPS + 1, (0.0, 0.0));
                        self.sinc_padded_tail = true;
                    }
                }

                if self.sinc_center >= self.sinc_real_end {
                    break;
                }

                let (l, r) = eval_blackman_sinc(
                    &self.sinc_buf,
                    self.sinc_center,
                    self.resample_frac,
                    cutoff,
                );
                write_channel_frame(&mut out[written * target_channels..], target_channels, l, r);
                written += 1;

                self.resample_frac += step;
                if self.resample_frac >= 1.0 {
                    let adv = self.resample_frac.floor() as usize;
                    self.resample_frac -= adv as f64;
                    self.sinc_center += adv;
                }

                if self.sinc_center > 512 + SINC_HALF_TAPS {
                    let drop_n = self.sinc_center - SINC_HALF_TAPS;
                    self.sinc_buf.drain(..drop_n);
                    self.sinc_center -= drop_n;
                    self.sinc_real_end = self.sinc_real_end.saturating_sub(drop_n);
                }
            }
        }

        written
    }

    fn next_stereo_frame(&mut self) -> Option<(f32, f32)> {
        if self.stereo_pos + 2 > self.stereo_buf.len() {
            self.fill_next_packet();
        }
        if self.stereo_pos + 2 <= self.stereo_buf.len() {
            let l = self.stereo_buf[self.stereo_pos];
            let r = self.stereo_buf[self.stereo_pos + 1];
            self.stereo_pos += 2;
            self.current_frame = self.current_frame.saturating_add(1);
            Some((l, r))
        } else {
            None
        }
    }

    fn fill_next_packet(&mut self) {
        self.stereo_buf.clear();
        self.stereo_pos = 0;

        if self.eof {
            return;
        }

        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    self.eof = true;
                    return;
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(_) => {
                    self.eof = true;
                    return;
                }
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(_)) => {
                    self.eof = true;
                    return;
                }
                Err(_) => continue,
            };

            let spec = *decoded.spec();
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }

            let channels = spec.channels.count().max(1);
            self.src_channels = channels;
            self.src_sample_rate = spec.rate;

            let need_realloc = match (&self.sample_buf, &self.sample_buf_spec) {
                (Some(buf), Some(prev_spec)) => {
                    *prev_spec != spec || buf.capacity() < frames * channels
                }
                _ => true,
            };
            if need_realloc {
                self.sample_buf = Some(SampleBuffer::<f32>::new(frames as u64, spec));
                self.sample_buf_spec = Some(spec);
            }
            let sample_buf = self.sample_buf.as_mut().unwrap();
            sample_buf.copy_interleaved_ref(decoded);
            let samples = sample_buf.samples();

            self.stereo_buf.reserve(frames * 2);
            match channels {
                1 => {
                    for &s in samples {
                        self.stereo_buf.push(s);
                        self.stereo_buf.push(s);
                    }
                }
                2 => {
                    self.stereo_buf.extend_from_slice(samples);
                }
                4 => {
                    // Quad (FL, FR, RL, RR) 归一化左右对称下混，避免相加削波
                    let norm = 1.0 / (1.0 + 0.707f32);
                    for chunk in samples.chunks_exact(4) {
                        let l = (chunk[0] + chunk[2] * 0.707) * norm;
                        let r = (chunk[1] + chunk[3] * 0.707) * norm;
                        self.stereo_buf.push(l);
                        self.stereo_buf.push(r);
                    }
                }
                n => {
                    // 3.0 / 5.0 / 5.1 / 7.1 多声道归一化下混至立体声（FL/FR + 中置 + 环绕）
                    let norm = match n {
                        3 => 1.0 / (1.0 + 0.707f32),
                        5 | 6 | 7 => 1.0 / (1.0 + 0.707 + 0.5),
                        _ => 1.0 / (1.0 + 0.707 + 0.5 + 0.5),
                    };
                    for chunk in samples.chunks_exact(n) {
                        let mut l = chunk[0];
                        let mut r = chunk[1];
                        if n >= 3 {
                            let c = chunk[2] * 0.707;
                            l += c;
                            r += c;
                        }
                        if n == 5 {
                            l += chunk[3] * 0.5;
                            r += chunk[4] * 0.5;
                        } else if n >= 6 {
                            l += chunk[4] * 0.5;
                            r += chunk[5] * 0.5;
                            if n >= 8 {
                                l += chunk[6] * 0.5;
                                r += chunk[7] * 0.5;
                            }
                        }
                        self.stereo_buf.push(l * norm);
                        self.stereo_buf.push(r * norm);
                    }
                }
            }

            if !self.stereo_buf.is_empty() {
                return;
            }
        }
    }
}

/// 16-tap Blackman 窗 Sinc 抗混叠重采样求值（DC 严格归一，降采样时自动缩放截止频率）。
fn eval_blackman_sinc(buf: &[(f32, f32)], center: usize, frac: f64, cutoff: f64) -> (f32, f32) {
    use std::f64::consts::PI;

    let half = SINC_HALF_TAPS as f64;
    let span = 2.0 * half;
    let mut sum_l = 0.0f64;
    let mut sum_r = 0.0f64;
    let mut w_sum = 0.0f64;

    for k in -(SINC_HALF_TAPS as isize - 1)..=(SINC_HALF_TAPS as isize) {
        let idx = (center as isize + k) as usize;
        let x = k as f64 - frac;
        let u = (x + half) / span;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let sinc = if x.abs() < 1e-9 {
            1.0
        } else {
            let px = PI * cutoff * x;
            px.sin() / px
        };
        let win = 0.42 - 0.5 * (2.0 * PI * u).cos() + 0.08 * (4.0 * PI * u).cos();
        let w = sinc * win;
        let (sl, sr) = buf[idx];
        sum_l += sl as f64 * w;
        sum_r += sr as f64 * w;
        w_sum += w;
    }

    if w_sum.abs() > 1e-9 {
        ((sum_l / w_sum) as f32, (sum_r / w_sum) as f32)
    } else {
        buf[center]
    }
}

fn write_channel_frame(dst: &mut [f32], channels: usize, l: f32, r: f32) {
    match channels {
        1 => dst[0] = (l + r) * 0.5,
        2 => {
            dst[0] = l;
            dst[1] = r;
        }
        n => {
            dst[0] = l;
            dst[1] = r;
            for item in dst.iter_mut().take(n).skip(2) {
                *item = 0.0;
            }
        }
    }
}

fn compute_duration(params: &symphonia::core::codecs::CodecParameters) -> f64 {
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

/// 通过 Symphonia 容器头快速探测时长（无需解码音频帧）。
pub fn probe_duration(path: &Path) -> Option<f64> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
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
    let dur = compute_duration(&track.codec_params);
    if dur > 0.0 && dur.is_finite() {
        Some(dur)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blackman_sinc_preserves_dc_and_high_freq_sine() {
        // 1. 直流信号必须严格保持 1.0（零增益漂移）
        let dc = vec![(0.75f32, -0.5f32); 64];
        for frac in [0.0, 0.25, 0.5, 0.73, 0.99] {
            let (l, r) = eval_blackman_sinc(&dc, 24, frac, 1.0);
            assert!((l - 0.75).abs() < 1e-5, "dc l drift: {l}");
            assert!((r + 0.5).abs() < 1e-5, "dc r drift: {r}");
        }

        // 2. 44.1kHz 下 10kHz 正弦波在半样本偏移处重采样误差极低（远优于线性插值的 -1.5 dB 衰减）
        let sr = 44_100.0f64;
        let freq = 10_000.0f64;
        let sine: Vec<(f32, f32)> = (0..64)
            .map(|i| {
                let v = (2.0 * std::f64::consts::PI * freq * i as f64 / sr).sin() as f32;
                (v, v)
            })
            .collect();
        let center = 24usize;
        let frac = 0.5f64;
        let expected =
            (2.0 * std::f64::consts::PI * freq * (center as f64 + frac) / sr).sin() as f32;
        let (got_l, _) = eval_blackman_sinc(&sine, center, frac, 1.0);
        assert!(
            (got_l - expected).abs() < 0.02,
            "10kHz sine error too large: got={got_l}, expected={expected}"
        );
    }
}

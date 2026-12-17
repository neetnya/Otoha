use windows::core::GUID;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::{
    SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

// PKEY_Device_FriendlyName = {a45c254e-df1c-4efd-8020-67d146a850e0}, 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy)]
pub struct WindowsVolumeState {
    /// Windows 任务栏音量百分比（0.0 ~ 1.0）
    pub scalar: f32,
    /// 当前设备硬件/混音器实际衰减（dB，通常在 -65 ~ 0 dB）
    pub db: f32,
    /// 当前设备的最小/最大 dB 范围
    pub min_db: f32,
    pub max_db: f32,
}

/// RAII 事件句柄封装，避免初始化中途出错时泄漏内核句柄。
struct OwnedEventHandle(HANDLE);

impl Drop for OwnedEventHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// 复用的 COM 音频设备枚举器（运行于独立音频线程，避免每 400ms 重复 CoCreateInstance）。
pub struct DeviceMonitor {
    enumerator: Option<IMMDeviceEnumerator>,
}

impl DeviceMonitor {
    pub fn new() -> Self {
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
        Self { enumerator }
    }

    fn ensure_enumerator(&mut self) -> Option<&IMMDeviceEnumerator> {
        if self.enumerator.is_none() {
            self.enumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
        }
        self.enumerator.as_ref()
    }

    pub fn default_device_info(&mut self) -> Option<AudioDeviceInfo> {
        let enumerator = self.ensure_enumerator()?;
        unsafe {
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()?;
            Some(read_device_info(&device))
        }
    }

    pub fn default_device_volume(&mut self) -> Option<WindowsVolumeState> {
        let enumerator = self.ensure_enumerator()?;
        unsafe {
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()?;
            read_device_volume(&device)
        }
    }

    pub fn open_default_output(
        &mut self,
        preferred_sample_rate: Option<u32>,
    ) -> Result<WasapiOut, String> {
        let enumerator = self
            .ensure_enumerator()
            .ok_or_else(|| "创建音频设备枚举器失败".to_string())?;
        WasapiOut::open_with_enumerator(enumerator, preferred_sample_rate)
    }
}

/// 原生 WASAPI 共享模式、事件驱动音频输出。
pub struct WasapiOut {
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    endpoint_volume: Option<IAudioEndpointVolume>,
    vol_min_db: f32,
    vol_max_db: f32,
    event_handle: OwnedEventHandle,
    pub device: AudioDeviceInfo,
    pub sample_rate: u32,
    pub requested_sample_rate: Option<u32>,
    pub channels: usize,
    pub buffer_frames: u32,
    is_float: bool,
    bits_per_sample: u16,
    started: bool,
}

impl WasapiOut {
    fn open_with_enumerator(
        enumerator: &IMMDeviceEnumerator,
        preferred_sample_rate: Option<u32>,
    ) -> Result<Self, String> {
        unsafe {
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .map_err(|e| format!("没有可用的默认音频输出设备: {e}"))?;

            let device_info = read_device_info(&device);

            let endpoint_volume: Option<IAudioEndpointVolume> =
                device.Activate(CLSCTX_ALL, None).ok();
            let (vol_min_db, vol_max_db) = endpoint_volume
                .as_ref()
                .and_then(|ev| {
                    let mut min_db = -65.25f32;
                    let mut max_db = 0.0f32;
                    let mut inc_db = 0.0f32;
                    ev.GetVolumeRange(&mut min_db, &mut max_db, &mut inc_db)
                        .ok()
                        .map(|_| (min_db, max_db))
                })
                .unwrap_or((-65.25, 0.0));

            // 35ms 低延迟缓冲周期（单位 100ns），兼顾系统音量快速反向补偿与抗抖动稳定性
            let buffer_duration_hns: i64 = 350_000;

            // 优先使用曲目原始采样率 + 32-bit IEEE Float 立体声，并交由 Windows 音频引擎高精度多相 SRC 重采样
            let mut initialized_client: Option<(IAudioClient, u32, usize, bool, u16)> = None;
            if let Some(req_sr) = preferred_sample_rate.filter(|&r| (8_000..=384_000).contains(&r)) {
                if let Ok(ac) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                    let wf_ext = build_stereo_f32_extensible(req_sr);
                    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                    if ac
                        .Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            flags,
                            buffer_duration_hns,
                            0,
                            &wf_ext.Format,
                            None,
                        )
                        .is_ok()
                    {
                        initialized_client = Some((ac, req_sr, 2, true, 32));
                    }
                }
            }

            // 回退：使用设备默认 GetMixFormat() 共享模式初始化（由解码器端高质量窗化 Sinc 重采样兜底）
            let (audio_client, sample_rate, channels, is_float, bits_per_sample) =
                if let Some(v) = initialized_client {
                    v
                } else {
                    let ac: IAudioClient = device
                        .Activate(CLSCTX_ALL, None)
                        .map_err(|e| format!("激活 WASAPI AudioClient 失败: {e}"))?;

                    let mix_ptr = ac
                        .GetMixFormat()
                        .map_err(|e| format!("获取 WASAPI 混音格式失败: {e}"))?;

                    let wf = *mix_ptr;
                    let sample_rate = wf.nSamplesPerSec;
                    let channels = wf.nChannels as usize;
                    let bits_per_sample = wf.wBitsPerSample;

                    let is_float = if wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT as u16 {
                        true
                    } else if wf.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
                        let ext = *(mix_ptr as *const WAVEFORMATEXTENSIBLE);
                        let sub = ext.SubFormat;
                        sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
                    } else {
                        false
                    };

                    if !(is_float && bits_per_sample == 32)
                        && !matches!(bits_per_sample, 16 | 24 | 32)
                    {
                        CoTaskMemFree(Some(mix_ptr as *const _));
                        return Err(format!(
                            "不支持的 WASAPI 混音格式: float={is_float}, bits={bits_per_sample}"
                        ));
                    }

                    let init_res = ac.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        buffer_duration_hns,
                        0,
                        mix_ptr,
                        None,
                    );
                    CoTaskMemFree(Some(mix_ptr as *const _));
                    init_res.map_err(|e| format!("初始化 WASAPI 共享模式失败: {e}"))?;
                    (ac, sample_rate, channels, is_float, bits_per_sample)
                };

            let raw_event = CreateEventW(None, false, false, None)
                .map_err(|e| format!("创建音频事件句柄失败: {e}"))?;
            let event_handle = OwnedEventHandle(raw_event);

            audio_client
                .SetEventHandle(event_handle.0)
                .map_err(|e| format!("绑定 WASAPI 事件失败: {e}"))?;

            let buffer_frames = audio_client
                .GetBufferSize()
                .map_err(|e| format!("获取 WASAPI 缓冲帧数失败: {e}"))?;

            let render_client: IAudioRenderClient = audio_client
                .GetService()
                .map_err(|e| format!("获取 IAudioRenderClient 失败: {e}"))?;

            Ok(Self {
                audio_client,
                render_client,
                endpoint_volume,
                vol_min_db,
                vol_max_db,
                event_handle,
                device: device_info,
                sample_rate,
                requested_sample_rate: preferred_sample_rate,
                channels,
                buffer_frames,
                is_float,
                bits_per_sample,
                started: false,
            })
        }
    }

    /// 按 WASAPI 事件驱动规范在 Start() 前预填极短静音帧，避免部分蓝牙/USB 声卡首帧爆音或阻塞。
    /// 仅当缓冲区为空（padding == 0，如首次启动或 Reset 后）时才预填；暂停恢复时保留未播完的缓冲帧，不额外插入静音断层。
    pub fn prefill_silence(&self) {
        let padding = match unsafe { self.audio_client.GetCurrentPadding() } {
            Ok(p) => p,
            Err(_) => return,
        };
        if padding > 0 {
            return;
        }
        let avail = self.buffer_frames;
        let prefill = avail.min(self.buffer_frames / 2).max(1).min(avail);
        if prefill > 0 {
            unsafe {
                if self.render_client.GetBuffer(prefill).is_ok() {
                    let _ = self
                        .render_client
                        .ReleaseBuffer(prefill, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
                }
            }
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        if !self.started {
            self.prefill_silence();
            unsafe {
                self.audio_client
                    .Start()
                    .map_err(|e| format!("启动 WASAPI 失败: {e}"))?;
            }
            self.started = true;
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.started {
            unsafe {
                let _ = self.audio_client.Stop();
            }
            self.started = false;
        }
    }

    pub fn reset(&mut self) {
        self.stop();
        unsafe {
            let _ = self.audio_client.Reset();
        }
    }

    /// 等待下一次 WASAPI 缓冲就绪信号（带超时，便于快速响应暂停/切歌/退出命令）。
    pub fn wait_for_buffer(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.event_handle.0, timeout_ms) == WAIT_OBJECT_0 }
    }

    pub fn read_windows_volume(&self) -> Option<WindowsVolumeState> {
        let ev = self.endpoint_volume.as_ref()?;
        unsafe {
            let scalar = ev.GetMasterVolumeLevelScalar().ok()?.clamp(0.0, 1.0);
            let db = ev.GetMasterVolumeLevel().ok()?;
            Some(WindowsVolumeState {
                scalar,
                db,
                min_db: self.vol_min_db,
                max_db: self.vol_max_db,
            })
        }
    }

    pub fn available_frames(&self) -> Result<u32, String> {
        unsafe {
            let padding = self
                .audio_client
                .GetCurrentPadding()
                .map_err(|e| format!("读取 WASAPI padding 失败: {e}"))?;
            Ok(self.buffer_frames.saturating_sub(padding))
        }
    }

    /// 将交错 f32 采样写入 WASAPI 缓冲区（支持 32f / 16i / 24i / 32i 共享模式混音格式）。
    pub fn write_f32_frames(&self, samples: &[f32], frames: u32) -> Result<(), String> {
        if frames == 0 {
            return Ok(());
        }
        unsafe {
            let dst_ptr = self
                .render_client
                .GetBuffer(frames)
                .map_err(|e| format!("WASAPI GetBuffer 失败: {e}"))?;

            let total_samples = frames as usize * self.channels;
            let count = total_samples.min(samples.len());

            if self.is_float && self.bits_per_sample == 32 {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut f32, total_samples);
                dst[..count].copy_from_slice(&samples[..count]);
                if count < total_samples {
                    dst[count..].fill(0.0);
                }
            } else if self.bits_per_sample == 16 {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i16, total_samples);
                for i in 0..count {
                    let s = samples[i].clamp(-1.0, 1.0);
                    dst[i] = (s * 32767.0).round() as i16;
                }
                if count < total_samples {
                    dst[count..].fill(0);
                }
            } else if self.bits_per_sample == 24 {
                let dst = std::slice::from_raw_parts_mut(dst_ptr, total_samples * 3);
                for i in 0..count {
                    let s = samples[i].clamp(-1.0, 1.0);
                    let v = (s * 8_388_607.0).round() as i32;
                    let off = i * 3;
                    dst[off] = (v & 0xFF) as u8;
                    dst[off + 1] = ((v >> 8) & 0xFF) as u8;
                    dst[off + 2] = ((v >> 16) & 0xFF) as u8;
                }
                if count < total_samples {
                    dst[count * 3..].fill(0);
                }
            } else if self.bits_per_sample == 32 {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i32, total_samples);
                for i in 0..count {
                    let s = samples[i].clamp(-1.0, 1.0);
                    dst[i] = (s as f64 * 2_147_483_647.0).round() as i32;
                }
                if count < total_samples {
                    dst[count..].fill(0);
                }
            }

            self.render_client
                .ReleaseBuffer(frames, 0)
                .map_err(|e| format!("WASAPI ReleaseBuffer 失败: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for WasapiOut {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 查询当前系统默认渲染音频设备的 ID 与友好名称（供 UI 菜单偶发兜底调用）。
pub fn default_device_info() -> Option<AudioDeviceInfo> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        Some(read_device_info(&device))
    }
}

/// 查询当前系统默认渲染音频设备的 Windows 系统音量状态（供 UI 菜单即时显示）。
pub fn default_device_volume() -> Option<WindowsVolumeState> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        read_device_volume(&device)
    }
}

unsafe fn read_device_volume(device: &IMMDevice) -> Option<WindowsVolumeState> {
    let ev: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
    let scalar = ev.GetMasterVolumeLevelScalar().ok()?.clamp(0.0, 1.0);
    let db = ev.GetMasterVolumeLevel().ok()?;
    let mut min_db = -65.25f32;
    let mut max_db = 0.0f32;
    let mut inc_db = 0.0f32;
    if ev.GetVolumeRange(&mut min_db, &mut max_db, &mut inc_db).is_err() {
        min_db = -65.25;
        max_db = 0.0;
    }
    Some(WindowsVolumeState {
        scalar,
        db,
        min_db,
        max_db,
    })
}

unsafe fn read_device_info(device: &IMMDevice) -> AudioDeviceInfo {
    let id = device
        .GetId()
        .ok()
        .map(|pw| {
            let s = pw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pw.0 as *const _));
            s
        })
        .unwrap_or_else(|| "default".to_string());

    let name = device
        .OpenPropertyStore(STGM_READ)
        .ok()
        .and_then(|store| store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok())
        .map(|pv| pv.to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "默认音频设备".to_string());

    AudioDeviceInfo { id, name }
}

/// 检测系统是否存在可用的默认渲染音频设备。
#[allow(dead_code)]
pub fn has_output_device() -> bool {
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) else {
            return false;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return false;
        };
        device
            .GetState()
            .map(|st| st == DEVICE_STATE_ACTIVE)
            .unwrap_or(false)
    }
}

fn build_stereo_f32_extensible(sample_rate: u32) -> WAVEFORMATEXTENSIBLE {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 32;
    let block_align: u16 = channels * (bits_per_sample / 8);
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate.saturating_mul(block_align as u32),
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: bits_per_sample,
        },
        dwChannelMask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

#[allow(dead_code)]
fn _assert_wf_size() {
    let _ = std::mem::size_of::<WAVEFORMATEX>();
}

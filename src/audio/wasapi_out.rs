use windows::core::GUID;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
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

/// 原生 WASAPI 共享模式、事件驱动音频输出。
pub struct WasapiOut {
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    endpoint_volume: Option<IAudioEndpointVolume>,
    vol_min_db: f32,
    vol_max_db: f32,
    event_handle: HANDLE,
    pub device: AudioDeviceInfo,
    pub sample_rate: u32,
    pub channels: usize,
    pub buffer_frames: u32,
    is_float: bool,
    bits_per_sample: u16,
    started: bool,
}

impl WasapiOut {
    pub fn open_default() -> Result<Self, String> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("创建音频设备枚举器失败: {e}"))?;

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

            let audio_client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("激活 WASAPI AudioClient 失败: {e}"))?;

            let mix_ptr = audio_client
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

            // 25ms 低延迟缓冲周期（单位 100ns），保证拖动 Windows 系统音量时极速反向补偿无爆冲
            let buffer_duration_hns: i64 = 250_000;
            let init_res = audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                buffer_duration_hns,
                0,
                mix_ptr,
                None,
            );
            CoTaskMemFree(Some(mix_ptr as *const _));
            init_res.map_err(|e| format!("初始化 WASAPI 共享模式失败: {e}"))?;

            let event_handle = CreateEventW(None, false, false, None)
                .map_err(|e| format!("创建音频事件句柄失败: {e}"))?;

            if let Err(e) = audio_client.SetEventHandle(event_handle) {
                let _ = CloseHandle(event_handle);
                return Err(format!("绑定 WASAPI 事件失败: {e}"));
            }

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
                channels,
                buffer_frames,
                is_float,
                bits_per_sample,
                started: false,
            })
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        if !self.started {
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
        unsafe { WaitForSingleObject(self.event_handle, timeout_ms) == WAIT_OBJECT_0 }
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

    /// 将交错 f32 采样写入 WASAPI 缓冲区。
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
                    dst[i] = (s * 32767.0) as i16;
                }
                if count < total_samples {
                    dst[count..].fill(0);
                }
            } else {
                let byte_len = total_samples * (self.bits_per_sample as usize / 8).max(1);
                std::ptr::write_bytes(dst_ptr, 0, byte_len);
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
        if !self.event_handle.is_invalid() && !self.event_handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.event_handle);
            }
        }
    }
}

/// 查询当前系统默认渲染音频设备的 ID 与友好名称（用于识别扬声器/耳机切换）。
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

/// 查询当前系统默认渲染音频设备的 Windows 系统音量状态（标量百分比 + 实际 dB）。
pub fn default_device_volume() -> Option<WindowsVolumeState> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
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

#[allow(dead_code)]
fn _assert_wf_size() {
    let _ = std::mem::size_of::<WAVEFORMATEX>();
}

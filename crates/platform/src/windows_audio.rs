use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

use crate::{AudioDeviceInfo, PlatformError, PlatformResult};

pub struct CapturedAudioPcm {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved 16-bit signed PCM samples.
    pub samples: Vec<i16>,
    pub duration_ms: u64,
}

impl CapturedAudioPcm {
    pub fn write_wav(&self, path: &Path) -> PlatformResult<usize> {
        let mut f = File::create(path).map_err(|e| PlatformError::Audio(e.to_string()))?;
        let data_bytes = (self.samples.len() * 2) as u32;
        let byte_rate = self.sample_rate * (self.channels as u32) * 2;
        let block_align = self.channels * 2;
        let riff_size = 36 + data_bytes;

        f.write_all(b"RIFF")
            .and_then(|_| f.write_all(&riff_size.to_le_bytes()))
            .and_then(|_| f.write_all(b"WAVE"))
            .and_then(|_| f.write_all(b"fmt "))
            .and_then(|_| f.write_all(&16u32.to_le_bytes()))
            .and_then(|_| f.write_all(&1u16.to_le_bytes())) // PCM
            .and_then(|_| f.write_all(&self.channels.to_le_bytes()))
            .and_then(|_| f.write_all(&self.sample_rate.to_le_bytes()))
            .and_then(|_| f.write_all(&byte_rate.to_le_bytes()))
            .and_then(|_| f.write_all(&block_align.to_le_bytes()))
            .and_then(|_| f.write_all(&16u16.to_le_bytes()))
            .and_then(|_| f.write_all(b"data"))
            .and_then(|_| f.write_all(&data_bytes.to_le_bytes()))
            .map_err(|e| PlatformError::Audio(e.to_string()))?;

        let mut raw = Vec::with_capacity(self.samples.len() * 2);
        for s in &self.samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        f.write_all(&raw)
            .map_err(|e| PlatformError::Audio(e.to_string()))?;
        Ok(44 + raw.len())
    }
}

pub struct AudioCaptureHandle {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<PlatformResult<CapturedAudioPcm>>>,
}

impl AudioCaptureHandle {
    pub fn stop(mut self) -> PlatformResult<CapturedAudioPcm> {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            handle
                .join()
                .map_err(|_| PlatformError::Audio("audio capture thread panicked".into()))?
        } else {
            Ok(CapturedAudioPcm {
                sample_rate: 48000,
                channels: 2,
                samples: Vec::new(),
                duration_ms: 0,
            })
        }
    }
}

pub fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    vec![
        AudioDeviceInfo {
            id: "system_loopback".to_string(),
            name: "Default System Audio (WASAPI Loopback)".to_string(),
            is_loopback: true,
        },
        AudioDeviceInfo {
            id: "default_mic".to_string(),
            name: "Default Microphone (WASAPI Input)".to_string(),
            is_loopback: false,
        },
    ]
}

/// Starts a background WASAPI audio capture thread (system loopback or default microphone).
pub fn start_wasapi_capture(loopback: bool) -> AudioCaptureHandle {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let flag_clone = stop_flag.clone();
    let join = thread::spawn(move || run_wasapi_loop(loopback, flag_clone));
    AudioCaptureHandle {
        stop_flag,
        join: Some(join),
    }
}

fn run_wasapi_loop(loopback: bool, stop: Arc<AtomicBool>) -> PlatformResult<CapturedAudioPcm> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = capture_inner(loopback, stop);
        CoUninitialize();
        result
    }
}

unsafe fn capture_inner(loopback: bool, stop: Arc<AtomicBool>) -> PlatformResult<CapturedAudioPcm> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| PlatformError::Audio(format!("MMDeviceEnumerator: {e}")))?;
    let flow = if loopback { eRender } else { eCapture };
    let device = enumerator
        .GetDefaultAudioEndpoint(flow, eConsole)
        .map_err(|e| PlatformError::Audio(format!("GetDefaultAudioEndpoint: {e}")))?;

    let audio_client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| PlatformError::Audio(format!("Activate IAudioClient: {e}")))?;

    let mix_ptr = audio_client
        .GetMixFormat()
        .map_err(|e| PlatformError::Audio(format!("GetMixFormat: {e}")))?;
    let mix: WAVEFORMATEX = *mix_ptr;
    let sample_rate = mix.nSamplesPerSec;
    let channels = mix.nChannels;
    let bits_per_sample = mix.wBitsPerSample;

    let is_float = if mix.wFormatTag == 3 {
        true
    } else if mix.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
        let ext = *(mix_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        sub == SUBTYPE_IEEE_FLOAT
    } else {
        false
    };

    let flags = if loopback {
        AUDCLNT_STREAMFLAGS_LOOPBACK
    } else {
        0
    };
    let hns_buffer_duration = 10_000_000i64; // 1 second ring buffer
    audio_client
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            hns_buffer_duration,
            0,
            mix_ptr,
            None,
        )
        .map_err(|e| {
            CoTaskMemFree(Some(mix_ptr as *const _));
            PlatformError::Audio(format!("IAudioClient::Initialize: {e}"))
        })?;
    CoTaskMemFree(Some(mix_ptr as *const _));

    let capture_client: IAudioCaptureClient = audio_client
        .GetService()
        .map_err(|e| PlatformError::Audio(format!("GetService IAudioCaptureClient: {e}")))?;

    audio_client
        .Start()
        .map_err(|e| PlatformError::Audio(format!("IAudioClient::Start: {e}")))?;

    let started = Instant::now();
    let mut samples: Vec<i16> = Vec::new();
    // Bounded max ~10 minutes stereo 48kHz to prevent unbounded memory growth
    const MAX_SAMPLES: usize = 48_000 * 2 * 600;

    while !stop.load(Ordering::Relaxed) {
        let mut packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
        while packet_len > 0 {
            let mut data_ptr = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut buf_flags = 0u32;
            if capture_client
                .GetBuffer(&mut data_ptr, &mut num_frames, &mut buf_flags, None, None)
                .is_err()
            {
                break;
            }
            let total_samples = (num_frames as usize) * (channels as usize);
            if samples.len() + total_samples <= MAX_SAMPLES {
                if (buf_flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                    samples.resize(samples.len() + total_samples, 0i16);
                } else if is_float && bits_per_sample == 32 {
                    let floats = std::slice::from_raw_parts(data_ptr as *const f32, total_samples);
                    for &f in floats {
                        samples.push((f.clamp(-1.0, 1.0) * 32767.0).round() as i16);
                    }
                } else if bits_per_sample == 16 {
                    let i16s = std::slice::from_raw_parts(data_ptr as *const i16, total_samples);
                    samples.extend_from_slice(i16s);
                } else {
                    samples.resize(samples.len() + total_samples, 0i16);
                }
            }
            let _ = capture_client.ReleaseBuffer(num_frames);
            packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
        }
        thread::sleep(Duration::from_millis(8));
    }

    let _ = audio_client.Stop();
    Ok(CapturedAudioPcm {
        sample_rate,
        channels,
        samples,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

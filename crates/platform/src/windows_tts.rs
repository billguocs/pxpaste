use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::DataReader;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE};

use crate::{PlatformError, PlatformResult, TtsVoiceInfo};

/// Holds the active in-memory WAV buffer while `PlaySoundW(..., SND_MEMORY | SND_ASYNC)`
/// plays asynchronously, avoiding any external shell or PowerShell process spawning.
static ACTIVE_WAV_BUFFER: Mutex<Option<Vec<u8>>> = Mutex::new(None);

pub fn list_tts_voices() -> PlatformResult<Vec<TtsVoiceInfo>> {
    let voices = SpeechSynthesizer::AllVoices()
        .map_err(|e| PlatformError::Tts(format!("SpeechSynthesizer::AllVoices: {e}")))?;
    let count = voices.Size().unwrap_or(0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(v) = voices.GetAt(i) {
            let id = v.Id().map(|s| s.to_string_lossy()).unwrap_or_default();
            let name = v
                .DisplayName()
                .map(|s| s.to_string_lossy())
                .unwrap_or_else(|_| id.clone());
            let culture = v
                .Language()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            out.push(TtsVoiceInfo { id, name, culture });
        }
    }
    Ok(out)
}

fn synthesize_wav_bytes(text: &str, voice_hint: Option<&str>) -> PlatformResult<Vec<u8>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Tts("cannot synthesize empty text".into()));
    }

    let synth = SpeechSynthesizer::new()
        .map_err(|e| PlatformError::Tts(format!("SpeechSynthesizer::new: {e}")))?;

    if let Some(hint) = voice_hint.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(voices) = SpeechSynthesizer::AllVoices() {
            let count = voices.Size().unwrap_or(0);
            let hint_lower = hint.to_ascii_lowercase();
            for i in 0..count {
                if let Ok(v) = voices.GetAt(i) {
                    let id = v.Id().map(|s| s.to_string_lossy()).unwrap_or_default();
                    let name = v
                        .DisplayName()
                        .map(|s| s.to_string_lossy())
                        .unwrap_or_default();
                    let lang = v
                        .Language()
                        .map(|s| s.to_string_lossy())
                        .unwrap_or_default();
                    if id.eq_ignore_ascii_case(hint)
                        || name.eq_ignore_ascii_case(hint)
                        || name.to_ascii_lowercase().contains(&hint_lower)
                        || lang.eq_ignore_ascii_case(hint)
                    {
                        let _ = synth.SetVoice(&v);
                        break;
                    }
                }
            }
        }
    }

    let stream = synth
        .SynthesizeTextToStreamAsync(&HSTRING::from(trimmed))
        .map_err(|e| PlatformError::Tts(format!("SynthesizeTextToStreamAsync: {e}")))?
        .get()
        .map_err(|e| PlatformError::Tts(format!("SynthesizeTextToStreamAsync::get: {e}")))?;

    let size = stream
        .Size()
        .map_err(|e| PlatformError::Tts(format!("stream.Size: {e}")))?;
    if size == 0 || size > 64 * 1024 * 1024 {
        return Err(PlatformError::Tts(format!(
            "unexpected TTS stream size: {size}"
        )));
    }

    let input_stream = stream
        .GetInputStreamAt(0)
        .map_err(|e| PlatformError::Tts(format!("GetInputStreamAt: {e}")))?;
    let reader = DataReader::CreateDataReader(&input_stream)
        .map_err(|e| PlatformError::Tts(format!("CreateDataReader: {e}")))?;

    reader
        .LoadAsync(size as u32)
        .map_err(|e| PlatformError::Tts(format!("LoadAsync: {e}")))?
        .get()
        .map_err(|e| PlatformError::Tts(format!("LoadAsync::get: {e}")))?;

    let mut bytes = vec![0u8; size as usize];
    reader
        .ReadBytes(&mut bytes)
        .map_err(|e| PlatformError::Tts(format!("ReadBytes: {e}")))?;
    Ok(bytes)
}

pub fn speak_text(text: &str, voice: Option<&str>) -> PlatformResult<()> {
    let wav = synthesize_wav_bytes(text, voice)?;
    stop_speaking()?;

    let mut guard = ACTIVE_WAV_BUFFER
        .lock()
        .map_err(|_| PlatformError::Tts("audio buffer lock poisoned".into()))?;
    *guard = Some(wav);
    if let Some(ref buf) = *guard {
        let ok = unsafe {
            PlaySoundW(
                PCWSTR(buf.as_ptr() as *const u16),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
            .as_bool()
        };
        if !ok {
            return Err(PlatformError::Tts("PlaySoundW failed".into()));
        }
    }
    Ok(())
}

pub fn stop_speaking() -> PlatformResult<()> {
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
    }
    if let Ok(mut guard) = ACTIVE_WAV_BUFFER.lock() {
        *guard = None;
    }
    Ok(())
}

pub fn export_tts_wav(text: &str, voice: Option<&str>, out_path: &Path) -> PlatformResult<usize> {
    let wav = synthesize_wav_bytes(text, voice)?;
    let mut f = File::create(out_path).map_err(|e| PlatformError::Tts(e.to_string()))?;
    f.write_all(&wav)
        .map_err(|e| PlatformError::Tts(e.to_string()))?;
    f.sync_all()
        .map_err(|e| PlatformError::Tts(e.to_string()))?;
    Ok(wav.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_winrt_tts_lists_voices_and_exports_valid_wav_without_shell() {
        let voices = list_tts_voices().expect("list_tts_voices");
        assert!(
            !voices.is_empty(),
            "expected at least one Windows TTS voice"
        );

        let tmp = std::env::temp_dir().join(format!("pxpaste_tts_{}.wav", std::process::id()));
        let bytes = export_tts_wav("PxPaste native speech", None, &tmp).expect("export_tts_wav");
        assert!(bytes > 1024, "expected non-trivial WAV payload");
        let raw = std::fs::read(&tmp).unwrap();
        assert_eq!(&raw[0..4], b"RIFF");
        assert_eq!(&raw[8..12], b"WAVE");
        let _ = std::fs::remove_file(&tmp);
    }
}

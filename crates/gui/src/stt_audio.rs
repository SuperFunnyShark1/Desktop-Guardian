//! Audio capture (`cpal` 0.18.2 WASAPI) and pure, unit-tested mono downmix,
//! resampling (e.g., 48 kHz / 44.1 kHz -> 16 kHz `f32`), and RMS metering.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const STT_SAMPLE_RATE: u32 = 16_000;
pub const SILERO_WINDOW_SAMPLES: usize = 512; // 32 ms @ 16 kHz

/// Downmixes interleaved multi-channel `f32` audio into mono.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if channels == 1 {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    let inv = 1.0 / channels as f32;
    let mut mono = Vec::with_capacity(frames);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push(sum * inv);
    }
    mono
}

/// Resamples mono `f32` audio from `src_rate` to `dst_rate` using linear
/// interpolation (low latency, clean for speech downsampling to 16 kHz).
pub fn resample_linear(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((samples.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = (samples.len() - 1) as f64;

    for i in 0..out_len {
        let pos = (i as f64 * ratio).min(last);
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = samples[idx];
        let b = if idx + 1 < samples.len() {
            samples[idx + 1]
        } else {
            a
        };
        out.push(a + (b - a) * frac);
    }
    out
}

/// Computes normalized RMS level in `[0.0, 1.0]` for live microphone metering.
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    rms.clamp(0.0, 1.0)
}

#[cfg(feature = "local-stt")]
pub fn list_input_devices() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};

    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(desc) = dev.description() {
            names.push(desc.name().to_string());
        }
    }
    names
}

#[cfg(not(feature = "local-stt"))]
pub fn list_input_devices() -> Vec<String> {
    Vec::new()
}

#[cfg(feature = "local-stt")]
pub struct MicRecorder {
    stream: Option<cpal::Stream>,
    samples_16k: Arc<Mutex<Vec<f32>>>,
    level_rms_bits: Arc<AtomicU32>,
    max_samples: usize,
    capture_err: Arc<Mutex<Option<String>>>,
}

#[cfg(feature = "local-stt")]
impl MicRecorder {
    /// Starts capturing microphone audio via WASAPI, downmixing to mono and
    /// resampling to 16 kHz `f32` in real time.
    pub fn start(
        preferred_device_name: Option<&str>,
        max_seconds: u64,
        level_rms_bits: Arc<AtomicU32>,
    ) -> Result<Self, String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::SampleFormat;

        let host = cpal::default_host();
        let device = if let Some(target_name) = preferred_device_name {
            let mut found = None;
            if let Ok(devices) = host.input_devices() {
                for dev in devices {
                    if dev
                        .description()
                        .ok()
                        .is_some_and(|d| d.name() == target_name)
                    {
                        found = Some(dev);
                        break;
                    }
                }
            }
            found.or_else(|| host.default_input_device())
        } else {
            host.default_input_device()
        };

        let Some(device) = device else {
            return Err("No microphone input device detected. Check Windows Settings -> Privacy & security -> Microphone.".to_string());
        };

        let supported = device
            .default_input_config()
            .map_err(|e| format!("Could not read microphone format ({e}). Check microphone permissions in Windows Settings."))?;
        let src_rate = supported.sample_rate();
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();

        let max_samples = (max_seconds.max(1) as usize) * (STT_SAMPLE_RATE as usize);
        let samples_16k: Arc<Mutex<Vec<f32>>> =
            Arc::new(Mutex::new(Vec::with_capacity(STT_SAMPLE_RATE as usize * 15)));
        let capture_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let push_chunk = {
            let samples_16k = Arc::clone(&samples_16k);
            let level = Arc::clone(&level_rms_bits);
            move |mono_src: &[f32]| {
                if mono_src.is_empty() {
                    return;
                }
                let rms = compute_rms(mono_src);
                // Mild exponential smoothing for readable meter.
                let prev = f32::from_bits(level.load(Ordering::Relaxed));
                let smoothed = prev * 0.65 + rms * 0.35;
                level.store(smoothed.to_bits(), Ordering::Relaxed);

                let resampled = resample_linear(mono_src, src_rate, STT_SAMPLE_RATE);
                if let Ok(mut buf) = samples_16k.lock() {
                    let room = max_samples.saturating_sub(buf.len());
                    if room > 0 {
                        let take = room.min(resampled.len());
                        buf.extend_from_slice(&resampled[..take]);
                    }
                }
            }
        };

        let err_cb = {
            let capture_err = Arc::clone(&capture_err);
            move |err: cpal::Error| {
                if let Ok(mut slot) = capture_err.lock() {
                    if slot.is_none() {
                        *slot = Some(format!("Microphone stream error: {err}"));
                    }
                }
            }
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                config,
                move |data: &[f32], _| {
                    let mono = downmix_to_mono(data, channels);
                    push_chunk(&mono);
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                config,
                move |data: &[i16], _| {
                    let f: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                    let mono = downmix_to_mono(&f, channels);
                    push_chunk(&mono);
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                config,
                move |data: &[u16], _| {
                    let f: Vec<f32> = data
                        .iter()
                        .map(|&s| (s as f32 - 32768.0) / 32768.0)
                        .collect();
                    let mono = downmix_to_mono(&f, channels);
                    push_chunk(&mono);
                },
                err_cb,
                None,
            ),
            other => {
                return Err(format!("Unsupported microphone sample format: {other:?}"));
            }
        }
        .map_err(|e| format!("Failed to open microphone stream ({e}). Check Windows microphone permission."))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start microphone capture ({e})."))?;

        Ok(Self {
            stream: Some(stream),
            samples_16k,
            level_rms_bits,
            max_samples,
            capture_err,
        })
    }

    pub fn recorded_samples(&self) -> usize {
        self.samples_16k.lock().map(|b| b.len()).unwrap_or(0)
    }

    pub fn reached_cap(&self) -> bool {
        self.recorded_samples() >= self.max_samples
    }

    pub fn take_error(&self) -> Option<String> {
        self.capture_err.lock().ok().and_then(|mut e| e.take())
    }

    /// Stops capture cleanly and returns the recorded 16 kHz mono `f32` samples.
    pub fn stop(mut self) -> Vec<f32> {
        self.stream.take();
        self.level_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.samples_16k
            .lock()
            .map(|mut b| std::mem::take(&mut *b))
            .unwrap_or_default()
    }
}

#[cfg(feature = "local-stt")]
impl Drop for MicRecorder {
    fn drop(&mut self) {
        self.stream.take();
        self.level_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_stereo_48k_and_resamples_to_16k_mono() {
        // 4800 stereo samples = 2400 frames = 50 ms @ 48 kHz
        let mut interleaved = Vec::with_capacity(4800);
        for i in 0..2400 {
            let t = i as f32 / 48_000.0;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            interleaved.push(s);
            interleaved.push(s * 0.5);
        }
        let mono = downmix_to_mono(&interleaved, 2);
        assert_eq!(mono.len(), 2400);
        // Expected average amplitude scaling 0.75
        let resampled = resample_linear(&mono, 48_000, STT_SAMPLE_RATE);
        assert_eq!(resampled.len(), 800); // 50 ms @ 16 kHz
        let rms = compute_rms(&resampled);
        assert!(rms > 0.45 && rms < 0.60, "unexpected RMS {rms}");
    }

    #[test]
    fn resamples_44100_mono_to_16k_mono() {
        // 1.0 s @ 44.1 kHz
        let src: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * 300.0 * (i as f32 / 44_100.0)).sin() * 0.5)
            .collect();
        let out = resample_linear(&src, 44_100, STT_SAMPLE_RATE);
        assert_eq!(out.len(), 16_000);
        let rms = compute_rms(&out);
        assert!(rms > 0.30 && rms < 0.40, "unexpected RMS {rms}");
    }
}

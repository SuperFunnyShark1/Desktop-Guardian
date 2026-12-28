//! Lazy background speech-to-text worker for `guard-gui.exe`.
//!
//! Architecture:
//! - Windows uses local `sherpa-onnx` v2.0.4 (static link, zero conflict with
//!   `guard-service.exe`'s `onnxruntime.dll` v1.20.1) with **Silero VAD v5**
//!   (16 kHz, 512-sample / 32 ms frames) and **Moonshine v2 English** quantized
//!   `.ort` models.
//! - Future Android companion apps do NOT bundle Moonshine; they pass
//!   `android.speech.SpeechRecognizer` (`createOnDeviceSpeechRecognizer` on
//!   API 31+) output directly into `shared::speech_verify::verify_spoken_quote`.
//! - Models load lazily ONLY when the user enters the first `SpeakQuote` step,
//!   stay warm across quotes in the session, and drop immediately on
//!   `SttCmd::Unload` (complete, cancel, 5-minute timeout, or window close).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shared::speech_verify::{
    verify_spoken_quote, SpeechVerificationResult, SpeechVerifyConfig, TranscriptionOutput,
};

/// Platform-agnostic transcriber boundary (implemented via `sherpa-onnx` on
/// Windows; Android uses `SpeechRecognizer` directly).
pub trait SpeechTranscriber: Send {
    fn engine_name(&self) -> &'static str;
    fn transcribe_16k(
        &mut self,
        samples_16k: &[f32],
        total_recording_ms: u64,
    ) -> Result<TranscriptionOutput, String>;
}

#[derive(Debug, Clone, Deserialize)]
struct SttManifestFile {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
struct SttManifest {
    files: Vec<SttManifestFile>,
}

#[derive(Debug, Clone)]
pub enum SttCmd {
    PrepareModel,
    StartRecording {
        device_name: Option<String>,
        max_seconds: u64,
    },
    StopAndTranscribe {
        expected_text: String,
        reference_duration_ms: Option<u64>,
        config: SpeechVerifyConfig,
    },
    CancelRecording,
    Unload,
}

#[derive(Debug, Clone)]
pub enum SttEvent {
    Loading,
    Ready {
        devices: Vec<String>,
        load_ms: u64,
    },
    RecordingStarted {
        max_seconds: u64,
    },
    Transcribing,
    Verified {
        output: TranscriptionOutput,
        result: SpeechVerificationResult,
    },
    Unavailable {
        reason: String,
    },
    Error {
        message: String,
    },
    Unloaded,
}

pub struct SttWorker {
    tx: Sender<SttCmd>,
    rx: Receiver<SttEvent>,
    pub level_rms_bits: Arc<AtomicU32>,
}

impl SttWorker {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SttCmd>();
        let (ev_tx, ev_rx) = mpsc::channel::<SttEvent>();
        let level_rms_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let level_clone = Arc::clone(&level_rms_bits);

        thread::spawn(move || {
            worker_loop(cmd_rx, ev_tx, level_clone, ctx);
        });

        Self {
            tx: cmd_tx,
            rx: ev_rx,
            level_rms_bits,
        }
    }

    pub fn send(&self, cmd: SttCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<SttEvent> {
        self.rx.try_recv().ok()
    }

    pub fn current_level_rms(&self) -> f32 {
        f32::from_bits(self.level_rms_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }
}

pub fn resolve_stt_paths() -> Option<(PathBuf, PathBuf)> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("challenges"));
            if let Some(p1) = dir.parent() {
                roots.push(p1.join("challenges"));
                if let Some(p2) = p1.parent() {
                    roots.push(p2.join("challenges"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("challenges"));
        if let Some(p1) = cwd.parent() {
            roots.push(p1.join("challenges"));
            if let Some(p2) = p1.parent() {
                roots.push(p2.join("challenges"));
            }
        }
    }

    for root in roots {
        let models_dir = root.join("stt_models");
        let manifest_path = root.join("stt_manifest.json");
        if models_dir.is_dir() && manifest_path.is_file() {
            return Some((models_dir, manifest_path));
        }
    }
    None
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|e| format!("Failed to open '{}': {e}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    Ok(hex::encode(hasher.finalize()))
}

fn verify_stt_manifest(models_dir: &Path, manifest_path: &Path) -> Result<(), String> {
    let raw = fs::read_to_string(manifest_path)
        .map_err(|e| format!("Could not read stt_manifest.json: {e}"))?;
    let manifest: SttManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid stt_manifest.json: {e}"))?;
    if manifest.files.is_empty() {
        return Err("stt_manifest.json lists no model files.".to_string());
    }
    for entry in &manifest.files {
        let p = models_dir.join(&entry.path);
        if !p.is_file() {
            return Err(format!(
                "Missing STT model file '{}'. Run `python scripts/fetch_stt_models.py`.",
                entry.path
            ));
        }
        let meta = fs::metadata(&p)
            .map_err(|e| format!("Cannot stat '{}': {e}", entry.path))?;
        if meta.len() != entry.bytes {
            return Err(format!(
                "STT model size mismatch for '{}' (expected {} bytes, got {}).",
                entry.path,
                entry.bytes,
                meta.len()
            ));
        }
        let digest = sha256_file_hex(&p)?;
        if !digest.eq_ignore_ascii_case(&entry.sha256) {
            return Err(format!(
                "STT model SHA-256 mismatch for '{}'. Re-run `python scripts/fetch_stt_models.py`.",
                entry.path
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "local-stt")]
mod sherpa_backend {
    use std::path::Path;

    use sherpa_onnx::{
        OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig, VadModelConfig,
        VoiceActivityDetector,
    };

    use super::SpeechTranscriber;
    use crate::stt_audio::{SILERO_WINDOW_SAMPLES, STT_SAMPLE_RATE};
    use shared::speech_verify::TranscriptionOutput;

    pub struct SherpaMoonshineEngine {
        recognizer: OfflineRecognizer,
        vad: VoiceActivityDetector,
    }

    impl SherpaMoonshineEngine {
        pub fn load(models_dir: &Path) -> Result<Self, String> {
            let encoder = models_dir.join("moonshine-v2-en").join("encoder_model.ort");
            let decoder = models_dir
                .join("moonshine-v2-en")
                .join("decoder_model_merged.ort");
            let tokens = models_dir.join("moonshine-v2-en").join("tokens.txt");
            let vad_model = models_dir.join("silero_vad_v5.onnx");

            for (label, path) in [
                ("encoder", &encoder),
                ("decoder", &decoder),
                ("tokens", &tokens),
                ("silero_vad", &vad_model),
            ] {
                if !path.is_file() {
                    return Err(format!("Missing {label} file: {}", path.display()));
                }
            }

            let mut rec_cfg = OfflineRecognizerConfig::default();
            rec_cfg.model_config.moonshine.encoder = Some(encoder.to_string_lossy().into_owned());
            rec_cfg.model_config.moonshine.merged_decoder =
                Some(decoder.to_string_lossy().into_owned());
            rec_cfg.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
            rec_cfg.model_config.provider = Some("cpu".to_string());
            rec_cfg.model_config.num_threads = 2;
            rec_cfg.model_config.debug = false;

            let recognizer = OfflineRecognizer::create(&rec_cfg)
                .ok_or_else(|| "Failed to initialize sherpa-onnx Moonshine v2 recognizer.".to_string())?;

            let mut vad_cfg = VadModelConfig {
                sample_rate: STT_SAMPLE_RATE as i32,
                num_threads: 1,
                provider: Some("cpu".to_string()),
                ..Default::default()
            };
            vad_cfg.silero_vad = SileroVadModelConfig {
                model: Some(vad_model.to_string_lossy().into_owned()),
                threshold: 0.45,
                min_silence_duration: 0.35,
                min_speech_duration: 0.15,
                max_speech_duration: 30.0,
                window_size: SILERO_WINDOW_SAMPLES as i32,
            };

            let vad = VoiceActivityDetector::create(&vad_cfg, 60.0)
                .ok_or_else(|| "Failed to initialize Silero VAD v5 detector.".to_string())?;

            Ok(Self { recognizer, vad })
        }

        /// Runs Silero VAD (512-sample / 32 ms frames) to collect speech segments
        /// and compute `(trimmed_speech_16k, speech_duration_ms, vad_speech_ratio)`.
        fn trim_with_vad(&mut self, samples_16k: &[f32]) -> (Vec<f32>, u64, f32) {
            if samples_16k.is_empty() {
                return (Vec::new(), 0, 0.0);
            }
            self.vad.reset();
            for chunk in samples_16k.chunks(SILERO_WINDOW_SAMPLES) {
                self.vad.accept_waveform(chunk);
            }
            self.vad.flush();

            let mut speech = Vec::new();
            while let Some(seg) = self.vad.front() {
                speech.extend_from_slice(seg.samples());
                self.vad.pop();
            }
            self.vad.reset();

            let total_len = samples_16k.len() as f32;
            let speech_len = speech.len() as f32;
            let vad_ratio = (speech_len / total_len).clamp(0.0, 1.0);
            let speech_ms = ((speech.len() as f64 / STT_SAMPLE_RATE as f64) * 1000.0).round() as u64;
            (speech, speech_ms, vad_ratio)
        }
    }

    impl SpeechTranscriber for SherpaMoonshineEngine {
        fn engine_name(&self) -> &'static str {
            "sherpa-onnx-moonshine-v2-en+silero-vad-v5"
        }

        fn transcribe_16k(
            &mut self,
            samples_16k: &[f32],
            total_recording_ms: u64,
        ) -> Result<TranscriptionOutput, String> {
            let (speech, speech_ms, vad_ratio) = self.trim_with_vad(samples_16k);
            let audio_for_asr = if speech.is_empty() {
                return Ok(TranscriptionOutput {
                    transcript: String::new(),
                    speech_duration_ms: 0,
                    total_recording_ms,
                    vad_speech_ratio: Some(0.0),
                    engine_name: self.engine_name().to_string(),
                });
            } else {
                &speech[..]
            };

            let stream = self.recognizer.create_stream();
            stream.accept_waveform(STT_SAMPLE_RATE as i32, audio_for_asr);
            self.recognizer.decode(&stream);
            let transcript = stream
                .get_result()
                .map(|r| r.text.trim().to_string())
                .unwrap_or_default();

            Ok(TranscriptionOutput {
                transcript,
                speech_duration_ms: speech_ms,
                total_recording_ms,
                vad_speech_ratio: Some(vad_ratio),
                engine_name: self.engine_name().to_string(),
            })
        }
    }
}

#[cfg(feature = "local-stt")]
fn worker_loop(
    cmd_rx: Receiver<SttCmd>,
    ev_tx: Sender<SttEvent>,
    level_rms_bits: Arc<AtomicU32>,
    ctx: egui::Context,
) {
    use crate::stt_audio::{list_input_devices, MicRecorder};
    use sherpa_backend::SherpaMoonshineEngine;

    let mut engine: Option<SherpaMoonshineEngine> = None;
    let mut recorder: Option<MicRecorder> = None;
    let mut rec_started_at: Option<Instant> = None;

    let send = |ev: SttEvent| {
        let _ = ev_tx.send(ev);
        ctx.request_repaint();
    };

    loop {
        match cmd_rx.recv_timeout(Duration::from_millis(120)) {
            Ok(SttCmd::PrepareModel) => {
                if engine.is_some() {
                    send(SttEvent::Ready {
                        devices: list_input_devices(),
                        load_ms: 0,
                    });
                    continue;
                }
                send(SttEvent::Loading);
                let Some((models_dir, manifest_path)) = resolve_stt_paths() else {
                    send(SttEvent::Unavailable {
                        reason: "Offline STT models not found (expected challenges/stt_models/ + stt_manifest.json). Run `python scripts/fetch_stt_models.py` or skip."
                            .to_string(),
                    });
                    continue;
                };
                let t0 = Instant::now();
                if let Err(reason) = verify_stt_manifest(&models_dir, &manifest_path) {
                    send(SttEvent::Unavailable { reason });
                    continue;
                }
                match SherpaMoonshineEngine::load(&models_dir) {
                    Ok(loaded) => {
                        engine = Some(loaded);
                        let devices = list_input_devices();
                        if devices.is_empty() {
                            send(SttEvent::Unavailable {
                                reason: "No microphone detected. Connect a microphone or check Windows Settings -> Privacy & security -> Microphone.".to_string(),
                            });
                        } else {
                            send(SttEvent::Ready {
                                devices,
                                load_ms: t0.elapsed().as_millis() as u64,
                            });
                        }
                    }
                    Err(reason) => send(SttEvent::Unavailable { reason }),
                }
            }
            Ok(SttCmd::StartRecording {
                device_name,
                max_seconds,
            }) => {
                // Drop any previous recorder first.
                recorder.take();
                match MicRecorder::start(
                    device_name.as_deref(),
                    max_seconds,
                    Arc::clone(&level_rms_bits),
                ) {
                    Ok(rec) => {
                        recorder = Some(rec);
                        rec_started_at = Some(Instant::now());
                        send(SttEvent::RecordingStarted { max_seconds });
                    }
                    Err(reason) => {
                        send(SttEvent::Unavailable { reason });
                    }
                }
            }
            Ok(SttCmd::StopAndTranscribe {
                expected_text,
                reference_duration_ms,
                config,
            }) => {
                let Some(rec) = recorder.take() else {
                    send(SttEvent::Error {
                        message: "No active recording to verify.".to_string(),
                    });
                    continue;
                };
                let total_ms = rec_started_at
                    .take()
                    .map(|t| t.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                let stream_err = rec.take_error();
                let samples = rec.stop();
                if let Some(err) = stream_err {
                    send(SttEvent::Error { message: err });
                    continue;
                }
                let Some(eng) = engine.as_mut() else {
                    send(SttEvent::Unavailable {
                        reason: "Speech model is not loaded.".to_string(),
                    });
                    continue;
                };
                send(SttEvent::Transcribing);
                match eng.transcribe_16k(&samples, total_ms) {
                    Ok(output) => {
                        let result =
                            verify_spoken_quote(&expected_text, reference_duration_ms, &output, &config);
                        send(SttEvent::Verified { output, result });
                    }
                    Err(message) => send(SttEvent::Error { message }),
                }
            }
            Ok(SttCmd::CancelRecording) => {
                recorder.take();
                rec_started_at = None;
                level_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
            }
            Ok(SttCmd::Unload) => {
                recorder.take();
                rec_started_at = None;
                engine.take();
                level_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
                send(SttEvent::Unloaded);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(rec) = recorder.as_ref() {
                    if let Some(err) = rec.take_error() {
                        recorder.take();
                        rec_started_at = None;
                        send(SttEvent::Error { message: err });
                    } else if rec.reached_cap() {
                        // Notify UI to trigger StopAndTranscribe with the active quote text.
                        ctx.request_repaint();
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(not(feature = "local-stt"))]
fn worker_loop(
    cmd_rx: Receiver<SttCmd>,
    ev_tx: Sender<SttEvent>,
    _level_rms_bits: Arc<AtomicU32>,
    ctx: egui::Context,
) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            SttCmd::PrepareModel | SttCmd::StartRecording { .. } | SttCmd::StopAndTranscribe { .. } => {
                let _ = ev_tx.send(SttEvent::Unavailable {
                    reason: "Built without local-stt feature.".to_string(),
                });
                ctx.request_repaint();
            }
            SttCmd::CancelRecording | SttCmd::Unload => {
                let _ = ev_tx.send(SttEvent::Unloaded);
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(all(test, feature = "local-stt"))]
mod tests {
    use super::*;
    use crate::stt_audio::{resample_linear, STT_SAMPLE_RATE};
    use rodio::{Decoder, Source};
    use std::io::Cursor;

    #[test]
    #[ignore = "loads local Moonshine v2 EN + Silero VAD v5 models and decodes 3 real James clips"]
    fn end_to_end_stt_smoke_test_on_james_clips() {
        use sherpa_backend::SherpaMoonshineEngine;
        use shared::quote_challenge::QuoteBank;

        let (models_dir, manifest_path) =
            resolve_stt_paths().expect("challenges/stt_models and stt_manifest.json must exist");
        verify_stt_manifest(&models_dir, &manifest_path).expect("stt manifest verification failed");

        let t_load = Instant::now();
        let mut engine =
            SherpaMoonshineEngine::load(&models_dir).expect("failed to load Moonshine + Silero VAD");
        let load_ms = t_load.elapsed().as_millis();
        println!("Model load time: {load_ms} ms");

        let bank = QuoteBank::embedded();
        let cfg = SpeechVerifyConfig::default();

        for qid in ["bible-002", "stoic-006", "dostoevsky-002"] {
            let quote = bank.by_id(qid).expect("quote id missing");
            let ogg_path = crate::audio_player::resolve_audio_path(&quote.audio_file)
                .expect("pre-rendered audio clip missing");
            let raw_bytes = fs::read(&ogg_path).expect("read ogg");
            let decoder = Decoder::new(Cursor::new(raw_bytes)).expect("decode ogg");
            let src_rate = decoder.sample_rate().get();
            let channels = decoder.channels().get() as usize;
            let interleaved: Vec<f32> = decoder.collect();
            let mono = crate::stt_audio::downmix_to_mono(&interleaved, channels);
            let pcm_16k = resample_linear(&mono, src_rate, STT_SAMPLE_RATE);
            let total_ms = ((pcm_16k.len() as f64 / STT_SAMPLE_RATE as f64) * 1000.0).round() as u64;

            let t0 = Instant::now();
            let out = engine
                .transcribe_16k(&pcm_16k, total_ms)
                .expect("transcribe failed");
            let infer_ms = t0.elapsed().as_millis();
            let rtf = infer_ms as f64 / total_ms.max(1) as f64;
            let res = verify_spoken_quote(&quote.text, Some(total_ms), &out, &cfg);

            println!(
                "[{qid}] dur={}ms speech={}ms vad={:.2?} infer={}ms RTF={:.3} match={:.1}% passed={}\n  EXP: {}\n  GOT: {}",
                total_ms,
                out.speech_duration_ms,
                out.vad_speech_ratio,
                infer_ms,
                rtf,
                res.matched_ratio * 100.0,
                res.passed,
                quote.text,
                out.transcript
            );
            assert!(res.passed, "[{qid}] expected verification pass, got {res:?}");
        }
    }
}

//! On-demand Ogg Vorbis quote audio player with single-clip async prefetch and
//! SHA-256 verification.
//!
//! Architectural guarantees:
//! - Never loads the entire `challenges/audio/` pack into RAM.
//! - Holds at most the currently active quote clip (~100-200 KB compressed) plus
//!   one asynchronously prefetched next-quote clip, dropping both when advancing
//!   or leaving the challenge view.
//! - Fails safely to visual-only display if a file is missing, fails SHA-256
//!   verification, or no audio output device is available (never soft-locks).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioState {
    Idle,
    Playing { quote_id: String },
    Finished { quote_id: String },
    Fallback { quote_id: String, reason: String },
}

struct PrefetchSlot {
    quote_id: String,
    audio_file: String,
    bytes: Result<Vec<u8>, String>,
}

pub struct QuoteAudioPlayer {
    sink_handle: Option<MixerDeviceSink>,
    player: Option<Player>,
    active_quote_id: Option<String>,
    active_bytes: Option<Vec<u8>>,
    state: AudioState,
    prefetch: Arc<Mutex<Option<PrefetchSlot>>>,
    prefetch_target: Option<String>,
}

impl Default for QuoteAudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl QuoteAudioPlayer {
    pub fn new() -> Self {
        Self {
            sink_handle: None,
            player: None,
            active_quote_id: None,
            active_bytes: None,
            state: AudioState::Idle,
            prefetch: Arc::new(Mutex::new(None)),
            prefetch_target: None,
        }
    }

    pub fn state(&mut self) -> AudioState {
        if let (AudioState::Playing { quote_id }, Some(player)) = (&self.state, &self.player) {
            if player.empty() {
                self.state = AudioState::Finished {
                    quote_id: quote_id.clone(),
                };
            }
        }
        self.state.clone()
    }

    /// Stops active playback only without dropping cached/prefetched buffers.
    /// Used when recording starts (anti-cheat) or when switching tabs temporarily.
    pub fn stop_playback_only(&mut self) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        if let AudioState::Playing { quote_id } = &self.state {
            self.state = AudioState::Finished {
                quote_id: quote_id.clone(),
            };
        }
    }

    /// Stops playback and drops all active and prefetched audio buffers + device handle.
    pub fn clear(&mut self) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.sink_handle = None;
        self.active_quote_id = None;
        self.active_bytes = None;
        self.prefetch_target = None;
        if let Ok(mut guard) = self.prefetch.lock() {
            *guard = None;
        }
        self.state = AudioState::Idle;
    }

    /// Starts async background read + SHA-256 verification for the next quote's
    /// audio clip during the current quote's typing/cooldown window.
    pub fn prefetch_next(
        &mut self,
        quote_id: Option<&str>,
        audio_file: Option<&str>,
        expected_sha256: Option<&str>,
    ) {
        let (Some(qid), Some(file)) = (quote_id, audio_file) else {
            return;
        };
        if self.prefetch_target.as_deref() == Some(qid) {
            return;
        }
        self.prefetch_target = Some(qid.to_string());
        let qid_owned = qid.to_string();
        let file_owned = file.to_string();
        let sha_owned = expected_sha256.map(ToOwned::to_owned);
        let slot = Arc::clone(&self.prefetch);

        thread::spawn(move || {
            let bytes = load_and_verify_clip(&file_owned, sha_owned.as_deref());
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(PrefetchSlot {
                    quote_id: qid_owned,
                    audio_file: file_owned,
                    bytes,
                });
            }
        });
    }

    /// Plays (or replays) a specific quote's Ogg Vorbis audio clip on demand.
    /// Releases any prior quote's compressed buffer immediately.
    pub fn play_quote(
        &mut self,
        quote_id: &str,
        audio_file: &str,
        expected_sha256: Option<&str>,
    ) {
        // Stop any current sound first.
        if let Some(old_player) = self.player.take() {
            old_player.stop();
        }

        // Reuse active compressed bytes on replay, or consume prefetched slot, or read on demand.
        let bytes_res: Result<Vec<u8>, String> = if self.active_quote_id.as_deref() == Some(quote_id)
        {
            if let Some(buf) = self.active_bytes.as_ref() {
                Ok(buf.clone())
            } else {
                load_and_verify_clip(audio_file, expected_sha256)
            }
        } else {
            // Release previous clip buffer immediately.
            self.active_bytes = None;
            self.active_quote_id = None;

            let prefetched = self.prefetch.lock().ok().and_then(|mut g| {
                if g.as_ref()
                    .is_some_and(|s| s.quote_id == quote_id && s.audio_file == audio_file)
                {
                    g.take()
                } else {
                    None
                }
            });
            match prefetched {
                Some(slot) => slot.bytes,
                None => load_and_verify_clip(audio_file, expected_sha256),
            }
        };

        let bytes = match bytes_res {
            Ok(b) => b,
            Err(reason) => {
                self.state = AudioState::Fallback {
                    quote_id: quote_id.to_string(),
                    reason,
                };
                return;
            }
        };

        if self.sink_handle.is_none() {
            match DeviceSinkBuilder::open_default_sink() {
                Ok(handle) => self.sink_handle = Some(handle),
                Err(e) => {
                    self.state = AudioState::Fallback {
                        quote_id: quote_id.to_string(),
                        reason: format!("No audio output device available ({e}) — visual fallback active."),
                    };
                    return;
                }
            }
        }

        let handle = self.sink_handle.as_ref().unwrap();
        let decoder = match Decoder::new(Cursor::new(bytes.clone())) {
            Ok(d) => d,
            Err(e) => {
                self.state = AudioState::Fallback {
                    quote_id: quote_id.to_string(),
                    reason: format!("Could not decode Ogg Vorbis audio ({e}) — visual fallback active."),
                };
                return;
            }
        };

        let player = Player::connect_new(&handle.mixer());
        player.append(decoder);
        self.player = Some(player);
        self.active_quote_id = Some(quote_id.to_string());
        self.active_bytes = Some(bytes);
        self.state = AudioState::Playing {
            quote_id: quote_id.to_string(),
        };
    }

    /// Ensures the given quote plays automatically once when entering a new quote
    /// (does not restart if already playing/finished/fallback for the same quote).
    pub fn ensure_started_for_quote(
        &mut self,
        quote_id: &str,
        audio_file: &str,
        expected_sha256: Option<&str>,
    ) {
        let already = match &self.state {
            AudioState::Playing { quote_id: cur }
            | AudioState::Finished { quote_id: cur }
            | AudioState::Fallback { quote_id: cur, .. } => cur == quote_id,
            AudioState::Idle => false,
        };
        if !already {
            self.play_quote(quote_id, audio_file, expected_sha256);
        }
    }
}

impl Drop for QuoteAudioPlayer {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Locates `challenges/<relative_audio_file>` across install and dev layouts.
pub fn resolve_audio_path(relative_audio_file: &str) -> Option<PathBuf> {
    let rel = Path::new(relative_audio_file);
    // Reject path traversal attempts cleanly.
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }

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
        let cand = root.join(rel);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn load_and_verify_clip(
    relative_audio_file: &str,
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, String> {
    let Some(path) = resolve_audio_path(relative_audio_file) else {
        return Err(format!(
            "Audio file not found ('challenges/{relative_audio_file}') — visual fallback active."
        ));
    };
    let bytes = fs::read(&path)
        .map_err(|e| format!("Could not read audio file ({e}) — visual fallback active."))?;
    if bytes.is_empty() {
        return Err("Audio file is empty — visual fallback active.".to_string());
    }
    if let Some(expected) = expected_sha256 {
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(
                "Audio checksum mismatch (SHA-256 verification failed) — visual fallback active."
                    .to_string(),
            );
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_traversal_in_audio_path() {
        assert!(resolve_audio_path("../secret.ogg").is_none());
        assert!(resolve_audio_path(r"C:\Windows\System32\cmd.exe").is_none());
    }

    #[test]
    fn missing_audio_clip_fails_safely_without_panicking() {
        let err = load_and_verify_clip("audio/does-not-exist-xyz.ogg", None).unwrap_err();
        assert!(err.contains("visual fallback"));
    }

    #[test]
    fn sha256_helper_matches_known_digest() {
        assert_eq!(
            sha256_hex(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }
}

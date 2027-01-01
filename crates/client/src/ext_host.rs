//! Native Messaging host (`guard-ext-host.exe`) for Desktop Guardian's
//! Italian Learning Subtitles browser extension.
//!
//! Speaks standard Chrome/Firefox Native Messaging 4-byte little-endian
//! length-prefixed UTF-8 JSON on stdin/stdout and bridges validated requests
//! directly to `guard-service.exe` over `\\.\pipe\DesktopGuardian` (zero open
//! TCP ports).

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use shared::ipc::{Request, RequestEnvelope, Response, DEFAULT_PIPE_NAME};
use shared::pipe::send_request;
use shared::subtitles::{
    CaptionTrackMeta, SubtitleSentenceInput, SubtitleSettings, MAX_SAMPLE_TEXT_CHARS,
    MAX_SENTENCES_PER_BATCH, MAX_SENTENCE_CHARS,
};
use shared::youtube::is_valid_youtube_video_id;

/// Maximum incoming Native Messaging payload (64 KB, matching Named Pipe cap).
pub const MAX_NATIVE_MSG_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostRequest {
    Ping {
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        video_id: Option<String>,
        #[serde(default)]
        extension_version: Option<String>,
    },
    GetStatus,
    UpdateSettings {
        settings: SubtitleSettings,
    },
    Reshuffle,
    CheckVideo {
        video_id: String,
        #[serde(default)]
        caption_tracks: Vec<CaptionTrackMeta>,
        #[serde(default)]
        sample_text: Option<String>,
        #[serde(default)]
        browser: Option<String>,
    },
    GlossBatch {
        video_id: String,
        sentences: Vec<SubtitleSentenceInput>,
        #[serde(default)]
        context_prefix: Vec<String>,
        #[serde(default)]
        context_suffix: Vec<String>,
        #[serde(default)]
        session_seed_override: Option<u64>,
        #[serde(default)]
        prefer_content_words_override: Option<bool>,
        #[serde(default)]
        include_full_english: bool,
    },
    GlossWord {
        video_id: String,
        sentence_index: u32,
        sentence_text: String,
        char_start: u32,
        char_end: u32,
        #[serde(default)]
        context_before: Vec<String>,
        #[serde(default)]
        context_after: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostEnvelopeIn {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(flatten)]
    pub payload: HostRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostEnvelopeOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl HostEnvelopeOut {
    fn ok(id: Option<String>, data: serde_json::Value) -> Self {
        Self {
            id,
            ok: true,
            data: Some(data),
            error: None,
            error_code: None,
        }
    }

    fn err(id: Option<String>, code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            error: Some(msg.into()),
            error_code: Some(code.into()),
        }
    }
}

/// Reads one 4-byte little-endian length-prefixed Native Messaging JSON frame.
/// Returns `Ok(None)` cleanly on EOF.
pub fn read_native_message<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    let mut read_total = 0usize;
    while read_total < 4 {
        let n = reader.read(&mut len_buf[read_total..])?;
        if n == 0 {
            if read_total == 0 {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated native messaging length header",
            ));
        }
        read_total += n;
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_NATIVE_MSG_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid native message size: {len} bytes (cap {MAX_NATIVE_MSG_BYTES})"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

/// Writes one 4-byte little-endian length-prefixed Native Messaging JSON frame.
pub fn write_native_message<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_NATIVE_MSG_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "outgoing native message exceeded maximum size",
        ));
    }
    let len = (payload.len() as u32).to_le_bytes();
    writer.write_all(&len)?;
    writer.write_all(payload)?;
    writer.flush()
}

fn validate_and_translate_request(req: HostRequest) -> Result<Request, (String, String)> {
    match req {
        HostRequest::Ping { browser, video_id, extension_version } => {
            let valid_vid = video_id.filter(|v| is_valid_youtube_video_id(v));
            Ok(Request::ExtensionHeartbeat {
                browser: browser.map(|b| b.chars().take(64).collect()),
                video_id: valid_vid,
                extension_version: extension_version.map(|v| v.chars().take(24).collect()),
            })
        }
        HostRequest::GetStatus => Ok(Request::GetSubtitleStatus),
        HostRequest::UpdateSettings { mut settings } => {
            settings.normalize();
            Ok(Request::UpdateSubtitleSettings { settings })
        }
        HostRequest::Reshuffle => Ok(Request::ReshuffleSubtitleSeed),
        HostRequest::CheckVideo {
            video_id,
            caption_tracks,
            sample_text,
            browser,
        } => {
            if !is_valid_youtube_video_id(&video_id) {
                return Err((
                    "invalid_video_id".to_string(),
                    "video_id must be a valid 11-character YouTube ID".to_string(),
                ));
            }
            let tracks: Vec<CaptionTrackMeta> = caption_tracks
                .into_iter()
                .take(32)
                .map(|mut t| {
                    t.lang_code = t.lang_code.chars().take(16).collect();
                    t.name = t.name.chars().take(64).collect();
                    t
                })
                .collect();
            let sample = sample_text.map(|s| s.chars().take(MAX_SAMPLE_TEXT_CHARS).collect());
            Ok(Request::CheckItalianVideo {
                video_id,
                caption_tracks: tracks,
                sample_text: sample,
                browser: browser.map(|b| b.chars().take(64).collect()),
            })
        }
        HostRequest::GlossBatch {
            video_id,
            sentences,
            context_prefix,
            context_suffix,
            session_seed_override,
            prefer_content_words_override,
            include_full_english,
        } => {
            if !is_valid_youtube_video_id(&video_id) {
                return Err((
                    "invalid_video_id".to_string(),
                    "video_id must be a valid 11-character YouTube ID".to_string(),
                ));
            }
            if sentences.len() > MAX_SENTENCES_PER_BATCH {
                return Err((
                    "batch_too_large".to_string(),
                    format!("at most {MAX_SENTENCES_PER_BATCH} sentences allowed per batch"),
                ));
            }
            let clean: Vec<SubtitleSentenceInput> = sentences
                .into_iter()
                .map(|s| SubtitleSentenceInput {
                    sentence_index: s.sentence_index,
                    text: s.text.chars().take(MAX_SENTENCE_CHARS).collect(),
                })
                .collect();
            let clean_prefix: Vec<String> = context_prefix
                .into_iter()
                .take(2)
                .map(|s| s.chars().take(MAX_SENTENCE_CHARS).collect())
                .collect();
            let clean_suffix: Vec<String> = context_suffix
                .into_iter()
                .take(2)
                .map(|s| s.chars().take(MAX_SENTENCE_CHARS).collect())
                .collect();
            Ok(Request::GlossItalianSentences {
                video_id,
                sentences: clean,
                context_prefix: clean_prefix,
                context_suffix: clean_suffix,
                session_seed_override,
                prefer_content_words_override,
                include_full_english,
            })
        }
        HostRequest::GlossWord {
            video_id,
            sentence_index,
            sentence_text,
            char_start,
            char_end,
            context_before,
            context_after,
        } => {
            if !is_valid_youtube_video_id(&video_id) {
                return Err((
                    "invalid_video_id".to_string(),
                    "video_id must be a valid 11-character YouTube ID".to_string(),
                ));
            }
            Ok(Request::GlossWordInContext {
                video_id,
                sentence_index,
                sentence_text: sentence_text.chars().take(MAX_SENTENCE_CHARS).collect(),
                char_start,
                char_end,
                context_before: context_before
                    .into_iter()
                    .take(2)
                    .map(|s| s.chars().take(MAX_SENTENCE_CHARS).collect())
                    .collect(),
                context_after: context_after
                    .into_iter()
                    .take(2)
                    .map(|s| s.chars().take(MAX_SENTENCE_CHARS).collect())
                    .collect(),
            })
        }
    }
}

fn dispatch_host_frame(pipe_name: &str, raw_bytes: &[u8]) -> HostEnvelopeOut {
    let text = match std::str::from_utf8(raw_bytes) {
        Ok(s) => s,
        Err(e) => return HostEnvelopeOut::err(None, "invalid_utf8", format!("invalid UTF-8: {e}")),
    };
    let incoming: HostEnvelopeIn = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return HostEnvelopeOut::err(None, "invalid_json", format!("malformed request: {e}"))
        }
    };
    let id = incoming.id;
    let ipc_req = match validate_and_translate_request(incoming.payload) {
        Ok(r) => r,
        Err((code, msg)) => return HostEnvelopeOut::err(id, code, msg),
    };

    match send_request(pipe_name, &RequestEnvelope::new(ipc_req)) {
        Ok(env) => match env.response {
            Response::Error { code, message } => HostEnvelopeOut::err(id, code, message),
            other => match serde_json::to_value(&other) {
                Ok(val) => HostEnvelopeOut::ok(id, val),
                Err(e) => HostEnvelopeOut::err(id, "serialize_error", e.to_string()),
            },
        },
        Err(e) => HostEnvelopeOut::err(
            id,
            "service_unreachable",
            format!("Desktop Guardian service unavailable on '{pipe_name}': {e}"),
        ),
    }
}

fn resolve_pipe_name() -> String {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--pipe" {
            if let Some(val) = args.next() {
                return val;
            }
        }
    }
    std::env::var("DESKTOP_GUARDIAN_PIPE").unwrap_or_else(|_| DEFAULT_PIPE_NAME.to_string())
}

fn main() {
    let pipe_name = resolve_pipe_name();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    loop {
        match read_native_message(&mut reader) {
            Ok(Some(raw)) => {
                let out = dispatch_host_frame(&pipe_name, &raw);
                if let Ok(bytes) = serde_json::to_vec(&out) {
                    if write_native_message(&mut writer, &bytes).is_err() {
                        break;
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                let out = HostEnvelopeOut::err(None, "framing_error", e.to_string());
                if let Ok(bytes) = serde_json::to_vec(&out) {
                    let _ = write_native_message(&mut writer, &bytes);
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_messaging_4byte_length_prefix_round_trip() {
        let mut buf = Vec::new();
        let payload = br#"{"id":"1","type":"get_status"}"#;
        write_native_message(&mut buf, payload).unwrap();
        assert_eq!(buf.len(), 4 + payload.len());
        assert_eq!(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize, payload.len());

        let mut cursor = io::Cursor::new(buf);
        let decoded = read_native_message(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded, payload);
        assert!(read_native_message(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn rejects_oversized_frames_and_invalid_video_ids() {
        let mut oversized = Vec::new();
        oversized.extend_from_slice(&((MAX_NATIVE_MSG_BYTES as u32) + 1).to_le_bytes());
        let mut cur = io::Cursor::new(oversized);
        assert!(read_native_message(&mut cur).is_err());

        let bad = HostRequest::CheckVideo {
            video_id: "not-valid!".to_string(),
            caption_tracks: Vec::new(),
            sample_text: None,
            browser: None,
        };
        assert!(validate_and_translate_request(bad).is_err());
    }
}

//! Native Messaging host (`guard-ext-host.exe`) for Desktop Guardian's
//! Italian Learning Subtitles browser extension.
//!
//! Speaks standard Chrome/Firefox Native Messaging 4-byte little-endian
//! length-prefixed UTF-8 JSON on stdin/stdout and bridges validated requests
//! directly to `guard-service.exe` over `\\.\pipe\DesktopGuardian` (zero open
//! TCP ports).
//!
//! Translation requests can take seconds, so they run off the main loop: one worker
//! handles subtitle batches in order, while clicked words and video checks get their
//! own short-lived thread. Settings, status and ping requests stay on the main loop
//! and are therefore answered promptly and in order. The extension matches replies by
//! `id`, so they may be written out of order.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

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

/// Clicked-word / video-check requests handled at the same time; the pipe server
/// accepts 16 clients in total, shared with the tray, GUI and watchdog.
const MAX_PARALLEL_REQUESTS: usize = 6;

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

fn parse_host_frame(raw_bytes: &[u8]) -> Result<HostEnvelopeIn, HostEnvelopeOut> {
    #[derive(Deserialize)]
    struct IdOnly {
        #[serde(default)]
        id: Option<String>,
    }

    let text = std::str::from_utf8(raw_bytes).map_err(|e| {
        HostEnvelopeOut::err(None, "invalid_utf8", format!("invalid UTF-8: {e}"))
    })?;
    serde_json::from_str(text).map_err(|e| {
        // Echo the id when it is readable so the extension fails fast instead of timing out.
        let id = serde_json::from_str::<IdOnly>(text).ok().and_then(|v| v.id);
        HostEnvelopeOut::err(id, "invalid_json", format!("malformed request: {e}"))
    })
}

fn dispatch_host_request(pipe_name: &str, incoming: HostEnvelopeIn) -> HostEnvelopeOut {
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

/// Output side shared by the main loop and the worker threads.
struct HostOutput<W: Write> {
    writer: Mutex<W>,
    closed: AtomicBool,
}

impl<W: Write> HostOutput<W> {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn send(&self, out: &HostEnvelopeOut) {
        let mut bytes = match serde_json::to_vec(out) {
            Ok(b) => b,
            Err(_) => return,
        };
        if bytes.len() > MAX_NATIVE_MSG_BYTES {
            let too_big = HostEnvelopeOut::err(
                out.id.clone(),
                "response_too_large",
                "response exceeded the native messaging size limit",
            );
            bytes = match serde_json::to_vec(&too_big) {
                Ok(b) => b,
                Err(_) => return,
            };
        }
        let written = match self.writer.lock() {
            Ok(mut w) => write_native_message(&mut *w, &bytes).is_ok(),
            Err(_) => false,
        };
        if !written {
            self.closed.store(true, Ordering::SeqCst);
        }
    }
}

/// Reads frames until EOF, answering each one through `dispatch`. Requests accepted
/// before EOF are still answered unless the browser already closed its end.
fn run_host<R, W, D>(reader: &mut R, writer: W, dispatch: D)
where
    R: Read,
    W: Write + Send + 'static,
    D: Fn(HostEnvelopeIn) -> HostEnvelopeOut + Send + Sync + 'static,
{
    let output = Arc::new(HostOutput {
        writer: Mutex::new(writer),
        closed: AtomicBool::new(false),
    });
    let dispatch = Arc::new(dispatch);

    let (batch_tx, batch_rx) = mpsc::channel::<HostEnvelopeIn>();
    let batch_worker = {
        let output = Arc::clone(&output);
        let dispatch = Arc::clone(&dispatch);
        thread::spawn(move || {
            for req in batch_rx {
                if output.is_closed() {
                    break;
                }
                output.send(&dispatch(req));
            }
        })
    };
    let mut parallel: Vec<JoinHandle<()>> = Vec::new();

    while !output.is_closed() {
        let raw = match read_native_message(reader) {
            Ok(Some(raw)) => raw,
            Ok(None) => break,
            Err(e) => {
                output.send(&HostEnvelopeOut::err(None, "framing_error", e.to_string()));
                break;
            }
        };
        let req = match parse_host_frame(&raw) {
            Ok(req) => req,
            Err(reply) => {
                output.send(&reply);
                continue;
            }
        };
        match req.payload {
            HostRequest::GlossBatch { .. } => {
                if let Err(mpsc::SendError(req)) = batch_tx.send(req) {
                    output.send(&dispatch(req));
                }
            }
            HostRequest::GlossWord { .. } | HostRequest::CheckVideo { .. } => {
                parallel.retain(|h| !h.is_finished());
                if parallel.len() >= MAX_PARALLEL_REQUESTS {
                    output.send(&dispatch(req));
                    continue;
                }
                let output = Arc::clone(&output);
                let dispatch = Arc::clone(&dispatch);
                parallel.push(thread::spawn(move || output.send(&dispatch(req))));
            }
            _ => output.send(&dispatch(req)),
        }
    }

    drop(batch_tx);
    let _ = batch_worker.join();
    for handle in parallel {
        let _ = handle.join();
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
    run_host(&mut io::stdin().lock(), io::stdout(), move |req| {
        dispatch_host_request(&pipe_name, req)
    });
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

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn run_and_collect<D>(frames: &[&str], dispatch: D) -> Vec<HostEnvelopeOut>
    where
        D: Fn(HostEnvelopeIn) -> HostEnvelopeOut + Send + Sync + 'static,
    {
        let mut input = Vec::new();
        for f in frames {
            write_native_message(&mut input, f.as_bytes()).unwrap();
        }
        let out = SharedBuf::default();
        run_host(&mut io::Cursor::new(input), out.clone(), dispatch);
        let bytes = out.0.lock().unwrap().clone();
        let mut cursor = io::Cursor::new(bytes);
        let mut replies = Vec::new();
        while let Some(raw) = read_native_message(&mut cursor).unwrap() {
            replies.push(serde_json::from_slice(&raw).unwrap());
        }
        replies
    }

    const BATCH_1: &str =
        r#"{"id":"b1","type":"gloss_batch","video_id":"dQw4w9WgXcQ","sentences":[]}"#;
    const BATCH_2: &str =
        r#"{"id":"b2","type":"gloss_batch","video_id":"dQw4w9WgXcQ","sentences":[]}"#;
    const CLICK: &str = r#"{"id":"w","type":"gloss_word","video_id":"dQw4w9WgXcQ","sentence_index":0,"sentence_text":"Ciao","char_start":0,"char_end":4}"#;

    #[test]
    fn slow_batches_do_not_delay_clicks_or_settings() {
        // The first batch only finishes once the click and the status request were
        // dispatched, which can never happen if requests are handled one by one.
        let (tx, rx) = mpsc::channel::<()>();
        let rx = Mutex::new(rx);
        let tx = Mutex::new(tx);
        let replies = run_and_collect(
            &[BATCH_1, BATCH_2, CLICK, r#"{"id":"s","type":"get_status"}"#],
            move |req| {
                let id = req.id.clone();
                match req.payload {
                    HostRequest::GlossBatch { .. } if id.as_deref() == Some("b1") => {
                        for _ in 0..2 {
                            rx.lock()
                                .unwrap()
                                .recv_timeout(std::time::Duration::from_secs(10))
                                .expect("click/status were blocked behind the batch");
                        }
                    }
                    HostRequest::GlossBatch { .. } => {}
                    _ => tx.lock().unwrap().send(()).unwrap(),
                }
                HostEnvelopeOut::ok(id, serde_json::Value::Null)
            },
        );
        let ids: Vec<_> = replies.iter().filter_map(|r| r.id.as_deref()).collect();
        assert_eq!(ids.len(), 4, "every request must be answered: {ids:?}");
        let pos = |id: &str| ids.iter().position(|x| *x == id).unwrap();
        assert!(pos("b1") < pos("b2"), "batches must stay in order: {ids:?}");
    }

    #[test]
    fn malformed_and_oversized_replies_keep_their_id() {
        let replies = run_and_collect(
            &[r#"{"id":"x","type":"nope"}"#, r#"{"id":"big","type":"get_status"}"#],
            |req| {
                HostEnvelopeOut::ok(req.id, serde_json::Value::from("a".repeat(MAX_NATIVE_MSG_BYTES)))
            },
        );
        assert_eq!(replies[0].id.as_deref(), Some("x"));
        assert_eq!(replies[0].error_code.as_deref(), Some("invalid_json"));
        assert_eq!(replies[1].id.as_deref(), Some("big"));
        assert_eq!(replies[1].error_code.as_deref(), Some("response_too_large"));
    }
}

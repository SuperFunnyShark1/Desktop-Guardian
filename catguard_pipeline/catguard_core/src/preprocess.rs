//! Deterministic text cleaning, emoji stripping, WordPiece tokenization,
//! and thumbnail preprocessing (`224x224` letterbox/squash + ImageNet normalization).
//!
//! Every constant and transformation order in this module must match
//! `docs/EXPORT_SCHEMA.md` and the Python training/export pipeline byte-for-byte.

use std::path::Path;
use std::sync::LazyLock;

use image::imageops::{self, FilterType};
use image::{Rgb, RgbImage};
use regex::Regex;
use tokenizers::{
    EncodeOptions, Override, PaddingDirection, PaddingParams, PaddingStrategy, Tokenizer,
    TruncationDirection, TruncationParams, TruncationStrategy,
};

use crate::error::PipelineError;
use crate::models::{ImageLayout, PreprocessedImage, PreprocessingConfig, ResizeMode, TokenizedText};

/// Maximum Unicode scalar value length tried when performing longest-match emoji lookup.
const MAX_EMOJI_CHAR_LEN: usize = 12;

/// Step 1: Match `http://...`, `https://...`, `www....`, and bare domains with common TLDs
/// without clobbering version strings or decimals such as `3.14` or `v2.0`.
static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:",
        r"https?://[^\s<>]+",
        r"|\bwww\.[^\s<>]+",
        r"|\b(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+",
        r"(?:com|org|net|edu|gov|io|co|uk|de|fr|jp|br|ai|app|dev|tv|me|gg|be|info|biz|xyz|live|news|shop|site|tech|online|store|blog|cloud|link|wiki)",
        r"(?:/[^\s<>]*)?\b",
        r")",
    ))
    .expect("valid URL regex")
});

/// Step 2: Match timestamps like `1:23`, `12:34`, `01:02:03`.
static TIMESTAMP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,2}:\d{2}(?::\d{2})?\b").expect("valid timestamp regex"));

/// Step 3 helper: Word-hashtag token (must start at whitespace or string start, start with `#`,
/// and contain at least one letter so `#1` and `C#` are preserved).
static HASHTAG_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^#[\p{L}\p{N}_]*\p{L}[\p{L}\p{N}_]*$").expect("valid hashtag regex")
});

/// Step 5: Collapse consecutive whitespace.
static WHITESPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid whitespace regex"));

/// Horizontal whitespace only (used when preserving line breaks for sentence extraction).
static HSPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\S\r\n]+").expect("valid horizontal whitespace regex"));

/// Returns `true` if `c` is a leftover emoji glue / modifier / regional indicator codepoint.
#[inline]
pub fn is_emoji_glue(c: char) -> bool {
    matches!(
        c,
        '\u{FE0F}'
            | '\u{200D}'
            | '\u{20E3}'
            | '\u{1F3FB}'..='\u{1F3FF}'
            | '\u{1F1E6}'..='\u{1F1FF}'
    )
}

/// Step 1: Replace URLs with a single space.
pub fn replace_urls(text: &str) -> String {
    URL_RE.replace_all(text, " ").into_owned()
}

/// Step 2: Replace timestamps (`MM:SS`, `HH:MM:SS`) with a single space.
pub fn replace_timestamps(text: &str) -> String {
    TIMESTAMP_RE.replace_all(text, " ").into_owned()
}

/// Step 3: Remove runs of `>= min_run` consecutive word-hashtags and strip `#` from isolated
/// word-hashtags while preserving tokens like `C#`, `#1`, and standalone `#`.
///
/// If `preserve_newlines` is `true`, line boundaries are retained for downstream sentence splitting.
pub fn clean_hashtags(text: &str, min_run: usize, preserve_newlines: bool) -> String {
    let min_run = min_run.max(1);
    let process_line = |line: &str| -> String {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let mut out: Vec<String> = Vec::with_capacity(tokens.len());
        let mut i = 0;

        while i < tokens.len() {
            if is_word_hashtag(tokens[i]) {
                let start = i;
                while i < tokens.len() && is_word_hashtag(tokens[i]) {
                    i += 1;
                }
                let run_len = i - start;
                if run_len < min_run {
                    for tok in &tokens[start..i] {
                        let stripped = strip_hashtag_prefix(tok);
                        out.push(stripped.to_string());
                    }
                }
                // runs >= min_run are dropped completely (hashtag wall)
            } else {
                out.push(tokens[i].to_string());
                i += 1;
            }
        }
        out.join(" ")
    };

    if preserve_newlines {
        text.split('\n')
            .map(process_line)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        process_line(text)
    }
}

/// Checks if a whitespace-delimited token is a word-hashtag (ignoring trailing punctuation like `,`, `.`, `!`).
fn is_word_hashtag(token: &str) -> bool {
    let core = token.trim_end_matches(|c: char| matches!(c, ',' | '.' | '!' | '?' | ';' | ':' | ')'));
    HASHTAG_TOKEN_RE.is_match(core)
}

fn strip_hashtag_prefix(token: &str) -> &str {
    token.strip_prefix('#').unwrap_or(token)
}

/// Step 4: Strip all Unicode emojis (via `emojis::get`, longest match first) plus leftover
/// emoji glue codepoints, replacing each stripped match with `" "` while preserving
/// plain ASCII digits `0`–`9`, `#`, and `*`.
pub fn strip_emojis(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut byte_idx = 0;
    let bytes_len = text.len();

    while byte_idx < bytes_len {
        let rest = &text[byte_idx..];
        let Some(first_char) = rest.chars().next() else {
            break;
        };

        // Only attempt `emojis::get` lookup when the slice starts with a non-ASCII char
        // or a keycap base ASCII char ('0'-'9', '#', '*') followed by VS16/enclosing keycap.
        let maybe_keycap = matches!(first_char, '0'..='9' | '#' | '*')
            && rest
                .chars()
                .nth(1)
                .is_some_and(|next| next == '\u{FE0F}' || next == '\u{20E3}');

        if !first_char.is_ascii() || maybe_keycap {
            // Collect byte end offsets for up to MAX_EMOJI_CHAR_LEN chars.
            let mut offsets = Vec::with_capacity(MAX_EMOJI_CHAR_LEN);
            for (pos, ch) in rest.char_indices().take(MAX_EMOJI_CHAR_LEN) {
                offsets.push(pos + ch.len_utf8());
            }

            let mut matched_len = None;
            for &end in offsets.iter().rev() {
                let candidate = &rest[..end];
                if emojis::get(candidate).is_some() {
                    matched_len = Some(end);
                    break;
                }
            }

            if let Some(len) = matched_len {
                out.push(' ');
                byte_idx += len;
                continue;
            }
        }

        if is_emoji_glue(first_char) {
            out.push(' ');
            byte_idx += first_char.len_utf8();
        } else {
            out.push(first_char);
            byte_idx += first_char.len_utf8();
        }
    }

    out
}

/// Step 5: Collapse consecutive whitespace into single spaces and trim.
pub fn collapse_whitespace(text: &str) -> String {
    WHITESPACE_RE.replace_all(text, " ").trim().to_string()
}

/// Executes deterministic text cleaning steps 1–5 in the exact specified order:
/// 1. Replace URLs with `" "`
/// 2. Replace timestamps with `" "`
/// 3. Remove consecutive hashtag walls (`>= hashtag_wall_min_run`) and strip `#` from isolated hashtags
/// 4. Strip emojis & emoji glue codepoints, replacing each with `" "`
/// 5. Collapse consecutive whitespace and trim
pub fn clean_text(text: &str, hashtag_wall_min_run: usize) -> String {
    let s1 = replace_urls(text);
    let s2 = replace_timestamps(&s1);
    let s3 = clean_hashtags(&s2, hashtag_wall_min_run, false);
    let s4 = strip_emojis(&s3);
    collapse_whitespace(&s4)
}

/// Step 6: Format cleaned metadata fields into the canonical encoder input string:
/// `Title: {title} | Channel: {channel} | Description: {desc}`
///
/// This ordering guarantees fixed-length right truncation only ever trims trailing description text.
pub fn format_model_text(
    title: &str,
    channel_name: &str,
    description: &str,
    hashtag_wall_min_run: usize,
) -> String {
    let clean_title = clean_text(title, hashtag_wall_min_run);
    let clean_channel = clean_text(channel_name, hashtag_wall_min_run);
    let clean_desc = clean_text(description, hashtag_wall_min_run);
    format!("Title: {clean_title} | Channel: {clean_channel} | Description: {clean_desc}")
}

/// Extracts and cleans the first `max_sentences` sentences from a raw video description
/// (for Tier-1 allowlist scoping, avoiding boilerplate links/disclaimers buried later).
pub fn extract_first_sentences_cleaned(
    raw_description: &str,
    max_sentences: usize,
    hashtag_wall_min_run: usize,
) -> String {
    if max_sentences == 0 || raw_description.trim().is_empty() {
        return String::new();
    }

    let s1 = replace_urls(raw_description);
    let s2 = replace_timestamps(&s1);
    let s3 = clean_hashtags(&s2, hashtag_wall_min_run, true);
    let s4 = strip_emojis(&s3);

    let mut sentences: Vec<String> = Vec::with_capacity(max_sentences);
    for line in s4.lines() {
        if sentences.len() >= max_sentences {
            break;
        }
        let line_clean = HSPACE_RE.replace_all(line, " ").trim().to_string();
        if line_clean.is_empty() {
            continue;
        }

        let chars: Vec<char> = line_clean.chars().collect();
        let mut start = 0usize;
        let mut idx = 0usize;
        while idx < chars.len() && sentences.len() < max_sentences {
            let c = chars[idx];
            if matches!(c, '.' | '!' | '?') {
                let next_is_boundary = idx + 1 >= chars.len() || chars[idx + 1].is_whitespace();
                if next_is_boundary {
                    let seg: String = chars[start..=idx].iter().collect();
                    let seg = seg.trim();
                    if !seg.is_empty() {
                        sentences.push(seg.to_string());
                    }
                    idx += 1;
                    while idx < chars.len() && chars[idx].is_whitespace() {
                        idx += 1;
                    }
                    start = idx;
                    continue;
                }
            }
            idx += 1;
        }

        if start < chars.len() && sentences.len() < max_sentences {
            let seg: String = chars[start..].iter().collect();
            let seg = seg.trim();
            if !seg.is_empty() {
                sentences.push(seg.to_string());
            }
        }
    }

    sentences.join(" ")
}

/// Offline WordPiece tokenizer wrapper backed by Hugging Face `tokenizers` 1.0 (pure Rust).
pub struct TextTokenizer {
    tokenizer: Tokenizer,
    max_seq_len: usize,
    pad_id: u32,
    unk_id: u32,
}

impl std::fmt::Debug for TextTokenizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextTokenizer")
            .field("max_seq_len", &self.max_seq_len)
            .field("pad_id", &self.pad_id)
            .field("unk_id", &self.unk_id)
            .finish()
    }
}

impl TextTokenizer {
    /// Loads a `tokenizer.json` file (legacy v1.0 or canonical v2.0).
    pub fn from_file(path: impl AsRef<Path>, max_seq_len: usize) -> Result<Self, PipelineError> {
        let tokenizer = tokenizers::from_file(path.as_ref()).map_err(|e| {
            PipelineError::TokenizerError {
                reason: format!("failed to load tokenizer '{}': {e}", path.as_ref().display()),
            }
        })?;
        Self::from_inner(tokenizer, max_seq_len)
    }

    /// Loads a `tokenizer.json` string (legacy v1.0 or canonical v2.0).
    pub fn from_str_json(json: &str, max_seq_len: usize) -> Result<Self, PipelineError> {
        let tokenizer = tokenizers::from_str(json).map_err(|e| PipelineError::TokenizerError {
            reason: format!("failed to parse tokenizer JSON: {e}"),
        })?;
        Self::from_inner(tokenizer, max_seq_len)
    }

    fn from_inner(tokenizer: Tokenizer, max_seq_len: usize) -> Result<Self, PipelineError> {
        if max_seq_len == 0 {
            return Err(PipelineError::TokenizerError {
                reason: "max_seq_len must be > 0".to_string(),
            });
        }
        let pad_id = tokenizer.token_to_id("[PAD]").unwrap_or(0);
        let unk_id = tokenizer
            .token_to_id("[UNK]")
            .or_else(|| tokenizer.get_token_for_role("unk").and_then(|t| tokenizer.token_to_id(t)))
            .ok_or_else(|| PipelineError::TokenizerError {
                reason: "tokenizer vocabulary is missing [UNK] token".to_string(),
            })?;

        Ok(Self {
            tokenizer,
            max_seq_len,
            pad_id,
            unk_id,
        })
    }

    pub fn pad_id(&self) -> u32 {
        self.pad_id
    }

    pub fn unk_id(&self) -> u32 {
        self.unk_id
    }

    pub fn max_seq_len(&self) -> usize {
        self.max_seq_len
    }

    /// Tokenizes `text` with right truncation and right padding to `max_seq_len`,
    /// computing `unk_ratio = unk_count / non_pad_tokens` and `text_reliable`.
    pub fn tokenize(&self, text: &str, max_unk_ratio: f32) -> Result<TokenizedText, PipelineError> {
        let truncation = TruncationParams::new(self.max_seq_len)
            .with_direction(TruncationDirection::Right)
            .with_strategy(TruncationStrategy::LongestFirst);

        let padding = PaddingParams::default()
            .with_strategy(PaddingStrategy::Fixed(self.max_seq_len))
            .with_pad_id(self.pad_id)
            .with_pad_token("[PAD]");

        let mut options = EncodeOptions::default()
            .with_add_special_tokens(true)
            .with_truncation(Override::With(truncation))
            .with_padding(Override::With(padding));
        // Explicitly ensure right padding direction.
        if let Override::With(ref mut p) = options.padding {
            p.direction = PaddingDirection::Right;
        }

        let encodings = self
            .tokenizer
            .encode(text, &options)
            .wait()
            .map_err(|e| PipelineError::TokenizerError {
                reason: format!("tokenization failed: {e}"),
            })?;

        let encoding = encodings
            .into_iter()
            .next()
            .ok_or_else(|| PipelineError::TokenizerError {
                reason: "tokenizer returned empty encodings list".to_string(),
            })?;

        let raw_ids = encoding.ids();
        let raw_attn = encoding.attention_mask();
        let raw_types = encoding.type_ids();

        let input_ids: Vec<i64> = raw_ids.iter().map(|&id| id as i64).collect();
        let attention_mask: Vec<i64> = match raw_attn {
            Some(mask) => mask.iter().map(|&m| m as i64).collect(),
            None => raw_ids
                .iter()
                .map(|&id| if id == self.pad_id { 0 } else { 1 })
                .collect(),
        };
        let token_type_ids: Vec<i64> = match raw_types {
            Some(t) => t.iter().map(|&v| v as i64).collect(),
            None => vec![0_i64; input_ids.len()],
        };

        let mut non_pad_tokens = 0_usize;
        let mut unk_count = 0_usize;
        for (&id, &attn) in raw_ids.iter().zip(attention_mask.iter()) {
            if attn != 0 && id != self.pad_id {
                non_pad_tokens += 1;
                if id == self.unk_id {
                    unk_count += 1;
                }
            }
        }

        let unk_ratio = if non_pad_tokens == 0 {
            1.0
        } else {
            unk_count as f32 / non_pad_tokens as f32
        };
        let text_reliable = non_pad_tokens > 0 && unk_ratio <= max_unk_ratio;

        Ok(TokenizedText {
            input_ids,
            attention_mask,
            token_type_ids,
            non_pad_tokens,
            unk_count,
            unk_ratio,
            text_reliable,
        })
    }
}

/// Decodes raw thumbnail bytes (JPEG/WebP), resizes to `cfg.image_size x cfg.image_size`
/// using `letterbox` or `squash` mode with bilinear filtering, applies ImageNet normalization
/// `(px / 255.0 - mean) / std`, and packs into `NCHW` or `NHWC` layout.
pub fn preprocess_thumbnail(
    bytes: &[u8],
    cfg: &PreprocessingConfig,
) -> Result<PreprocessedImage, String> {
    if bytes.is_empty() {
        return Err("thumbnail bytes are empty".to_string());
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|e| format!("failed to decode thumbnail image: {e}"))?;
    let rgb = decoded.to_rgb8();
    preprocess_rgb_image(&rgb, cfg)
}

/// Lower-level helper operating directly on an [`RgbImage`] (useful for unit tests and parity checks).
pub fn preprocess_rgb_image(
    rgb: &RgbImage,
    cfg: &PreprocessingConfig,
) -> Result<PreprocessedImage, String> {
    let orig_width = rgb.width();
    let orig_height = rgb.height();
    let target = cfg.image_size;

    if orig_width == 0 || orig_height == 0 || target == 0 {
        return Err("image dimensions and target image_size must be > 0".to_string());
    }

    let (canvas, resized_width, resized_height, pad_top, pad_bottom, pad_left, pad_right) =
        match cfg.resize_mode {
            ResizeMode::Letterbox => {
                let scale =
                    (target as f32 / orig_width as f32).min(target as f32 / orig_height as f32);
                let new_w = ((orig_width as f32 * scale).round() as u32).clamp(1, target);
                let new_h = ((orig_height as f32 * scale).round() as u32).clamp(1, target);
                let pad_left = (target - new_w) / 2;
                let pad_right = target - new_w - pad_left;
                let pad_top = (target - new_h) / 2;
                let pad_bottom = target - new_h - pad_top;

                let resized = imageops::resize(rgb, new_w, new_h, FilterType::Triangle);
                let mut canvas = RgbImage::from_pixel(target, target, Rgb(cfg.pad_rgb));
                imageops::replace(&mut canvas, &resized, pad_left as i64, pad_top as i64);
                (
                    canvas,
                    new_w,
                    new_h,
                    pad_top,
                    pad_bottom,
                    pad_left,
                    pad_right,
                )
            }
            ResizeMode::Squash => {
                let resized = imageops::resize(rgb, target, target, FilterType::Triangle);
                (resized, target, target, 0, 0, 0, 0)
            }
        };

    let s = target as usize;
    let plane = s * s;
    let mut data = vec![0.0_f32; 3 * plane];
    let mean = cfg.imagenet_mean;
    let std = cfg.imagenet_std;

    match cfg.image_layout {
        ImageLayout::Nchw => {
            for y in 0..s {
                for x in 0..s {
                    let p = canvas.get_pixel(x as u32, y as u32).0;
                    let idx = y * s + x;
                    data[idx] = (p[0] as f32 / 255.0 - mean[0]) / std[0];
                    data[plane + idx] = (p[1] as f32 / 255.0 - mean[1]) / std[1];
                    data[2 * plane + idx] = (p[2] as f32 / 255.0 - mean[2]) / std[2];
                }
            }
        }
        ImageLayout::Nhwc => {
            for y in 0..s {
                for x in 0..s {
                    let p = canvas.get_pixel(x as u32, y as u32).0;
                    let base = (y * s + x) * 3;
                    data[base] = (p[0] as f32 / 255.0 - mean[0]) / std[0];
                    data[base + 1] = (p[1] as f32 / 255.0 - mean[1]) / std[1];
                    data[base + 2] = (p[2] as f32 / 255.0 - mean[2]) / std[2];
                }
            }
        }
    }

    Ok(PreprocessedImage {
        data,
        layout: cfg.image_layout,
        size: target,
        orig_width,
        orig_height,
        resized_width,
        resized_height,
        pad_top,
        pad_bottom,
        pad_left,
        pad_right,
    })
}

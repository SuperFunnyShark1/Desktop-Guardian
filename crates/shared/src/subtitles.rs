use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub const SUBTITLE_SETTINGS_SCHEMA_VERSION: u32 = 1;
pub const MAX_SENTENCES_PER_BATCH: usize = 20;
pub const MAX_SENTENCE_CHARS: usize = 420;
pub const MAX_SAMPLE_TEXT_CHARS: usize = 1_200;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubtitlePreset {
    DefaultClean,
    HighContrastStudy,
    CinemaSoft,
    Custom,
}

impl SubtitlePreset {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::DefaultClean => "Default Clean",
            Self::HighContrastStudy => "High-Contrast Study",
            Self::CinemaSoft => "Cinema Soft",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GlossCountMode {
    FixedCount,
    Percentage,
}

impl Default for GlossCountMode {
    fn default() -> Self {
        Self::FixedCount
    }
}

impl GlossCountMode {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::FixedCount => "Fixed word count",
            Self::Percentage => "Percentage of phrase",
        }
    }
}

/// Persisted user configuration for Phase 17 Italian Learning Subtitles.
/// Stored in HMAC-signed `subtitle_settings.json` (no quote challenge required).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleSettings {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub prefer_manual_it_track: bool,
    #[serde(default = "default_true")]
    pub prefer_content_words: bool,
    #[serde(default)]
    pub show_full_sentence_on_hover: bool,
    #[serde(default = "default_true")]
    pub contextual_ai_translation: bool,
    #[serde(default)]
    pub gloss_count_mode: GlossCountMode,
    #[serde(default = "default_gloss_words_per_sentence")]
    pub gloss_words_per_sentence: u8,
    #[serde(default = "default_gloss_percentage")]
    pub gloss_percentage: u8,
    #[serde(default = "default_session_seed")]
    pub session_seed: u64,

    // Timing & segmentation
    #[serde(default)]
    pub timing_offset_ms: i32,
    #[serde(default = "default_min_cue_duration_ms")]
    pub min_cue_duration_ms: u32,
    #[serde(default = "default_max_cue_duration_ms")]
    pub max_cue_duration_ms: u32,
    #[serde(default = "default_max_chars_per_line")]
    pub max_chars_per_line: u16,

    // Typography & styling
    #[serde(default = "default_preset")]
    pub preset: SubtitlePreset,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_font_size_px")]
    pub font_size_px: u16,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    #[serde(default = "default_line_height_pct")]
    pub line_height_pct: u16,
    #[serde(default = "default_letter_spacing_tenths_px")]
    pub letter_spacing_tenths_px: i16,
    #[serde(default = "default_text_color")]
    pub text_color: String,
    #[serde(default = "default_gloss_color")]
    pub gloss_color: String,
    #[serde(default = "default_true")]
    pub highlight_glossed_word: bool,
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    #[serde(default = "default_bg_opacity_pct")]
    pub bg_opacity_pct: u8,
    #[serde(default = "default_border_radius_px")]
    pub border_radius_px: u16,
    #[serde(default = "default_padding_x_px")]
    pub padding_x_px: u16,
    #[serde(default = "default_padding_y_px")]
    pub padding_y_px: u16,
    #[serde(default = "default_true")]
    pub text_shadow_enabled: bool,
    #[serde(default)]
    pub text_outline_px: u8,
    #[serde(default = "default_bottom_offset_pct")]
    pub bottom_offset_pct: u8,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_schema_version() -> u32 {
    SUBTITLE_SETTINGS_SCHEMA_VERSION
}
fn default_true() -> bool {
    true
}
fn default_gloss_words_per_sentence() -> u8 {
    1
}
fn default_gloss_percentage() -> u8 {
    20
}
fn default_session_seed() -> u64 {
    1
}
fn default_min_cue_duration_ms() -> u32 {
    1200
}
fn default_max_cue_duration_ms() -> u32 {
    6500
}
fn default_max_chars_per_line() -> u16 {
    62
}
fn default_preset() -> SubtitlePreset {
    SubtitlePreset::DefaultClean
}
fn default_font_family() -> String {
    "Segoe UI, Inter, system-ui, -apple-system, sans-serif".to_string()
}
fn default_font_size_px() -> u16 {
    26
}
fn default_font_weight() -> u16 {
    500
}
fn default_line_height_pct() -> u16 {
    135
}
fn default_letter_spacing_tenths_px() -> i16 {
    2
}
fn default_text_color() -> String {
    "#FFFFFF".to_string()
}
fn default_gloss_color() -> String {
    "#FFD166".to_string()
}
fn default_bg_color() -> String {
    "#0B1018".to_string()
}
fn default_bg_opacity_pct() -> u8 {
    78
}
fn default_border_radius_px() -> u16 {
    10
}
fn default_padding_x_px() -> u16 {
    16
}
fn default_padding_y_px() -> u16 {
    8
}
fn default_bottom_offset_pct() -> u8 {
    9
}

pub const FONT_STACK_OPTIONS: &[(&str, &str)] = &[
    (
        "Clean Sans (Segoe UI)",
        "Segoe UI, Inter, system-ui, -apple-system, sans-serif",
    ),
    (
        "Classic Serif (Georgia)",
        "Georgia, Cambria, Times New Roman, serif",
    ),
    (
        "Readable Sans (Verdana)",
        "Verdana, Tahoma, Geneva, sans-serif",
    ),
    (
        "Neutral Grotesque (Arial)",
        "Arial, Helvetica Neue, Helvetica, sans-serif",
    ),
    (
        "Study Mono (Consolas)",
        "Consolas, Cascadia Mono, ui-monospace, monospace",
    ),
];

/// Largest word-picking seed. The browser extension handles the seed as a JavaScript
/// number, which is only exact up to 2^53 - 1.
pub const MAX_SESSION_SEED: u64 = (1 << 53) - 1;

impl Default for SubtitleSettings {
    fn default() -> Self {
        Self::from_preset(SubtitlePreset::DefaultClean)
    }
}

impl SubtitleSettings {
    pub fn from_preset(preset: SubtitlePreset) -> Self {
        let mut s = Self {
            schema_version: SUBTITLE_SETTINGS_SCHEMA_VERSION,
            enabled: true,
            prefer_manual_it_track: true,
            prefer_content_words: true,
            show_full_sentence_on_hover: false,
            contextual_ai_translation: true,
            gloss_count_mode: GlossCountMode::FixedCount,
            gloss_words_per_sentence: 1,
            gloss_percentage: 20,
            session_seed: 1,
            timing_offset_ms: 0,
            min_cue_duration_ms: 1200,
            max_cue_duration_ms: 6500,
            max_chars_per_line: 62,
            preset,
            font_family: default_font_family(),
            font_size_px: 26,
            font_weight: 500,
            line_height_pct: 135,
            letter_spacing_tenths_px: 2,
            text_color: "#FFFFFF".to_string(),
            gloss_color: "#FFD166".to_string(),
            highlight_glossed_word: true,
            bg_color: "#0B1018".to_string(),
            bg_opacity_pct: 78,
            border_radius_px: 10,
            padding_x_px: 16,
            padding_y_px: 8,
            text_shadow_enabled: true,
            text_outline_px: 0,
            bottom_offset_pct: 9,
            updated_at: 0,
        };

        match preset {
            SubtitlePreset::DefaultClean | SubtitlePreset::Custom => {}
            SubtitlePreset::HighContrastStudy => {
                s.font_family = "Verdana, Tahoma, Geneva, sans-serif".to_string();
                s.font_size_px = 30;
                s.font_weight = 600;
                s.line_height_pct = 140;
                s.letter_spacing_tenths_px = 4;
                s.text_color = "#FFFFFF".to_string();
                s.gloss_color = "#5CE1E6".to_string();
                s.highlight_glossed_word = true;
                s.bg_color = "#000000".to_string();
                s.bg_opacity_pct = 92;
                s.border_radius_px = 6;
                s.padding_x_px = 20;
                s.padding_y_px = 10;
                s.text_shadow_enabled = false;
                s.text_outline_px = 1;
                s.bottom_offset_pct = 10;
            }
            SubtitlePreset::CinemaSoft => {
                s.font_family = "Georgia, Cambria, Times New Roman, serif".to_string();
                s.font_size_px = 28;
                s.font_weight = 400;
                s.line_height_pct = 138;
                s.letter_spacing_tenths_px = 3;
                s.text_color = "#F4EFE6".to_string();
                s.gloss_color = "#F4B942".to_string();
                s.highlight_glossed_word = false;
                s.bg_color = "#10131A".to_string();
                s.bg_opacity_pct = 45;
                s.border_radius_px = 14;
                s.padding_x_px = 18;
                s.padding_y_px = 7;
                s.text_shadow_enabled = true;
                s.text_outline_px = 1;
                s.bottom_offset_pct = 8;
            }
        }
        s
    }

    pub fn apply_preset_visuals(&mut self, preset: SubtitlePreset) {
        let p = Self::from_preset(preset);
        self.preset = preset;
        self.font_family = p.font_family;
        self.font_size_px = p.font_size_px;
        self.font_weight = p.font_weight;
        self.line_height_pct = p.line_height_pct;
        self.letter_spacing_tenths_px = p.letter_spacing_tenths_px;
        self.text_color = p.text_color;
        self.gloss_color = p.gloss_color;
        self.highlight_glossed_word = p.highlight_glossed_word;
        self.bg_color = p.bg_color;
        self.bg_opacity_pct = p.bg_opacity_pct;
        self.border_radius_px = p.border_radius_px;
        self.padding_x_px = p.padding_x_px;
        self.padding_y_px = p.padding_y_px;
        self.text_shadow_enabled = p.text_shadow_enabled;
        self.text_outline_px = p.text_outline_px;
        self.bottom_offset_pct = p.bottom_offset_pct;
    }

    /// Clamps numeric settings and sanitizes color strings and font family.
    pub fn normalize(&mut self) {
        self.schema_version = SUBTITLE_SETTINGS_SCHEMA_VERSION;
        self.timing_offset_ms = self.timing_offset_ms.clamp(-3000, 3000);
        self.min_cue_duration_ms = self.min_cue_duration_ms.clamp(400, 5000);
        self.max_cue_duration_ms = self
            .max_cue_duration_ms
            .clamp(self.min_cue_duration_ms.max(2000), 15000);
        self.max_chars_per_line = self.max_chars_per_line.clamp(24, 120);
        self.font_size_px = self.font_size_px.clamp(14, 56);
        self.font_weight = ((self.font_weight.clamp(300, 900) + 50) / 100) * 100;
        self.line_height_pct = self.line_height_pct.clamp(100, 200);
        self.letter_spacing_tenths_px = self.letter_spacing_tenths_px.clamp(-10, 40);
        self.bg_opacity_pct = self.bg_opacity_pct.min(100);
        self.border_radius_px = self.border_radius_px.min(24);
        self.padding_x_px = self.padding_x_px.clamp(4, 36);
        self.padding_y_px = self.padding_y_px.clamp(2, 24);
        self.text_outline_px = self.text_outline_px.min(4);
        self.bottom_offset_pct = self.bottom_offset_pct.min(85);
        self.gloss_words_per_sentence = self.gloss_words_per_sentence.clamp(1, 10);
        self.gloss_percentage = self.gloss_percentage.clamp(5, 100);
        if self.session_seed > MAX_SESSION_SEED {
            self.session_seed = (self.session_seed & MAX_SESSION_SEED).max(1);
        }
        self.text_color = sanitize_hex_color(&self.text_color, "#FFFFFF");
        self.gloss_color = sanitize_hex_color(&self.gloss_color, "#FFD166");
        self.bg_color = sanitize_hex_color(&self.bg_color, "#0B1018");
        self.font_family = sanitize_font_family(&self.font_family);
    }

    /// Computes how many words should be randomly glossed for a sentence with
    /// `candidate_count` eligible words.
    pub fn target_gloss_count(&self, candidate_count: usize) -> usize {
        if candidate_count == 0 {
            return 0;
        }
        match self.gloss_count_mode {
            GlossCountMode::FixedCount => {
                (self.gloss_words_per_sentence as usize).clamp(1, candidate_count)
            }
            GlossCountMode::Percentage => {
                let pct = self.gloss_percentage.clamp(5, 100) as usize;
                ((candidate_count * pct + 50) / 100).clamp(1, candidate_count)
            }
        }
    }

    pub fn options_fingerprint(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        h = fnv1a_mix(h, u64::from(self.prefer_content_words));
        h = fnv1a_mix(h, u64::from(self.show_full_sentence_on_hover));
        h = fnv1a_mix(h, u64::from(self.contextual_ai_translation));
        h = fnv1a_mix(
            h,
            match self.gloss_count_mode {
                GlossCountMode::FixedCount => 1,
                GlossCountMode::Percentage => 2,
            },
        );
        h = fnv1a_mix(h, u64::from(self.gloss_words_per_sentence));
        h = fnv1a_mix(h, u64::from(self.gloss_percentage));
        h = fnv1a_mix(h, self.session_seed);
        h
    }
}

pub fn sanitize_hex_color(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let hex_part = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex_part.len() == 6 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{}", hex_part.to_ascii_uppercase())
    } else {
        fallback.to_string()
    }
}

pub fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let clean = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return (r, g, b);
        }
    }
    (255, 255, 255)
}

fn sanitize_font_family(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ',' | '-' | '_' | '\''))
        .take(120)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        default_font_family()
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// IPC Models for Italian Learning Subtitles
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CaptionTrackMeta {
    pub lang_code: String,
    #[serde(default)]
    pub is_asr: bool,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ItalianVideoStatus {
    Active { source: String },
    NotItalian { detected_language: Option<String> },
    NoItalianSubtitles,
    Disabled,
    PausedOrError { reason: String },
}

impl ItalianVideoStatus {
    pub fn display_label(&self) -> String {
        match self {
            Self::Active { source } => format!("Italian detected — subtitles active ({source})"),
            Self::NotItalian { detected_language } => match detected_language {
                Some(lang) => format!("Not Italian (detected: {lang})"),
                None => "Not Italian".to_string(),
            },
            Self::NoItalianSubtitles => "No Italian subtitles available".to_string(),
            Self::Disabled => "Disabled".to_string(),
            Self::PausedOrError { reason } => format!("Paused/Error ({reason})"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckItalianVideoResult {
    pub video_id: String,
    pub is_italian: bool,
    pub video_status: ItalianVideoStatus,
    #[serde(default)]
    pub detected_language: Option<String>,
    pub settings: SubtitleSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleSentenceInput {
    pub sentence_index: u32,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossedWordSpan {
    pub word: String,
    pub char_start: u32,
    pub char_end: u32,
    pub gloss: String,
    #[serde(default)]
    pub lemma: Option<String>,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossedSentenceResult {
    pub sentence_index: u32,
    pub original_text: String,
    #[serde(default)]
    pub glossed_words: Vec<GlossedWordSpan>,
    #[serde(default)]
    pub chosen_word: Option<String>,
    #[serde(default)]
    pub chosen_char_start: Option<u32>,
    #[serde(default)]
    pub chosen_char_end: Option<u32>,
    #[serde(default)]
    pub gloss: Option<String>,
    #[serde(default)]
    pub lemma: Option<String>,
    pub rendered_text: String,
    #[serde(default)]
    pub full_english: Option<String>,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SubtitleRuntimeStatus {
    pub settings: SubtitleSettings,
    #[serde(default)]
    pub lexicon_loaded: bool,
    #[serde(default)]
    pub lexicon_lemmas: usize,
    #[serde(default)]
    pub lexicon_forms: usize,
    #[serde(default)]
    pub lexicon_path: Option<String>,
    #[serde(default)]
    pub opus_mt_available: bool,
    #[serde(default)]
    pub cache_entries: usize,
    #[serde(default)]
    pub cache_hits: u64,
    #[serde(default)]
    pub cache_misses: u64,
    #[serde(default)]
    pub last_extension_heartbeat_at: Option<u64>,
    #[serde(default)]
    pub last_extension_browser: Option<String>,
    #[serde(default)]
    pub last_extension_version: Option<String>,
    #[serde(default)]
    pub last_video_id: Option<String>,
    #[serde(default)]
    pub last_video_status: Option<String>,
}

// ============================================================================
// Italian Tokenization, Elision Handling & Deterministic Word Picking
// ============================================================================

/// High-frequency Italian function words skipped when `prefer_content_words == true`.
pub const ITALIAN_FUNCTION_WORDS: &[&str] = &[
    "il", "lo", "la", "i", "gli", "le", "un", "uno", "una",
    "di", "a", "da", "in", "con", "su", "per", "tra", "fra",
    "del", "dello", "della", "dei", "degli", "delle",
    "al", "allo", "alla", "ai", "agli", "alle",
    "dal", "dallo", "dalla", "dai", "dagli", "dalle",
    "nel", "nello", "nella", "nei", "negli", "nelle",
    "sul", "sullo", "sulla", "sui", "sugli", "sulle",
    "col", "coi",
    "e", "ed", "o", "od", "ma", "però", "che", "chi", "cui", "se", "non",
    "mi", "ti", "si", "ci", "vi", "ne", "me", "te", "sé", "ce", "ve",
    "io", "tu", "lui", "lei", "noi", "voi", "loro", "essi", "esse",
    "questo", "questa", "questi", "queste", "quello", "quella", "quelli", "quelle",
    "mio", "mia", "miei", "mie", "tuo", "tua", "tuoi", "tue", "suo", "sua", "suoi", "sue",
    "è", "sono", "sei", "siamo", "siete", "ho", "hai", "ha", "abbiamo", "avete", "hanno",
    "sì", "no", "oh", "eh", "ah", "boh", "beh", "cioè", "ecco",
];

/// Elision prefixes where the meaningful word follows the apostrophe (e.g., `l'acqua` -> `acqua`).
const ELISION_PREFIXES: &[&str] = &[
    "dell'", "nell'", "sull'", "dall'", "all'", "quell'", "quest'",
    "anch'", "tutt'", "senz'", "sott'", "com'", "dov'", "quant'", "nessun'",
    "un'", "l'", "d'", "m'", "t'", "s'", "v'", "n'", "gl'",
];

/// Whole contracted expressions kept intact for glossing rather than stripping the prefix.
const WHOLE_CONTRACTIONS: &[&str] = &["c'è", "c'era", "c'erano", "c'èra", "po'", "d'accordo"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItalianWordToken {
    /// Original surface substring in the sentence (e.g., `l'acqua` or `chiavi`).
    pub surface: String,
    /// Normalized lowercase word to look up in the lexicon (e.g., `acqua`, `chiavi`, `c'è`).
    pub lookup_word: String,
    /// Optional elision prefix stripped for lookup (e.g., `l'`, `dell'`).
    pub elision_prefix: String,
    /// Byte offsets into the sentence string covering `surface`.
    pub byte_start: usize,
    pub byte_end: usize,
    /// UTF-16/Unicode scalar char offsets covering `surface` (for JS DOM splitting).
    pub char_start: usize,
    pub char_end: usize,
    /// Whether this token is a content word (not a function/stop word).
    pub is_content_word: bool,
}

pub fn is_italian_function_word(word_lower: &str) -> bool {
    ITALIAN_FUNCTION_WORDS.contains(&word_lower)
}

fn is_italian_letter(c: char) -> bool {
    c.is_alphabetic()
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '\u{02BC}')
}

/// Computes byte ranges of sound tags (`[Musica]`, `[Applausi]`, `(risate)`, `♪...♪`)
/// and URLs (`http://...`, `https://...`, `www....`) to exclude from word picking.
fn find_excluded_byte_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if ch == '[' {
            if let Some(rel_end) = text[i..].find(']') {
                ranges.push((i, i + rel_end + 1));
                i += rel_end + 1;
                continue;
            }
        } else if ch == '(' {
            if let Some(rel_end) = text[i..].find(')') {
                let inside = text[i + 1..i + rel_end].trim().to_lowercase();
                if is_sound_stage_cue(&inside) {
                    ranges.push((i, i + rel_end + 1));
                    i += rel_end + 1;
                    continue;
                }
            }
        } else if ch == '♪' || ch == '♫' {
            let start = i;
            i += ch.len_utf8();
            if let Some(rel_end) = text[i..].find(|c| c == '♪' || c == '♫') {
                let end = i + rel_end + text[i + rel_end..].chars().next().unwrap().len_utf8();
                ranges.push((start, end));
                i = end;
                continue;
            }
        }
        i += ch.len_utf8();
    }

    // Exclude URLs and email-like tokens
    let mut tok_start = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = tok_start.take() {
                if looks_like_url_or_handle(&text[s..idx]) {
                    ranges.push((s, idx));
                }
            }
        } else if tok_start.is_none() {
            tok_start = Some(idx);
        }
    }
    if let Some(s) = tok_start {
        if looks_like_url_or_handle(&text[s..]) {
            ranges.push((s, text.len()));
        }
    }

    ranges
}

fn is_sound_stage_cue(lower_inside: &str) -> bool {
    matches!(
        lower_inside,
        "musica"
            | "music"
            | "applausi"
            | "applause"
            | "risate"
            | "laughter"
            | "sospiro"
            | "rumore"
            | "silenzio"
            | "canto"
            | "sigla"
    )
}

fn looks_like_url_or_handle(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("www.")
        || lower.contains("://")
        || lower.contains('@')
        || (lower.contains(".com") || lower.contains(".it/") || lower.contains(".org"))
}

fn in_excluded_range(byte_start: usize, byte_end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(rs, re)| byte_start < re && byte_end > rs)
}

/// Tokenizes an Italian sentence into candidate words eligible for glossing,
/// skipping sound tags, URLs, numbers, symbols, and punctuation, and cleanly
/// splitting Italian elisions (`l'acqua` -> `acqua`, `dell'amico` -> `amico`,
/// while keeping `c'è` / `c'era` whole).
pub fn tokenize_italian_candidates(sentence: &str) -> Vec<ItalianWordToken> {
    let excluded = find_excluded_byte_ranges(sentence);
    let mut out = Vec::new();

    // Precompute byte -> char index lookup (sentences are <= 420 chars).
    let char_offsets: Vec<(usize, char)> = sentence.char_indices().collect();
    let byte_to_char = |b: usize| -> usize {
        char_offsets
            .binary_search_by_key(&b, |&(off, _)| off)
            .unwrap_or(char_offsets.len())
    };

    let mut i = 0usize;
    while i < char_offsets.len() {
        let (b_start, ch) = char_offsets[i];
        if !is_italian_letter(ch) {
            i += 1;
            continue;
        }

        // Scan maximal word sequence containing letters, internal apostrophes, or internal hyphens
        let mut j = i + 1;
        while j < char_offsets.len() {
            let c = char_offsets[j].1;
            if is_italian_letter(c) {
                j += 1;
            } else if is_apostrophe(c) {
                // Allow internal apostrophe (l'acqua, c'è) or trailing apostrophe in `po'`
                let next_is_letter = j + 1 < char_offsets.len() && is_italian_letter(char_offsets[j + 1].1);
                if next_is_letter {
                    j += 1;
                } else {
                    // Check trailing apostrophe like `po'`
                    let seg_end = char_offsets[j].0 + c.len_utf8();
                    let seg_lower = sentence[b_start..seg_end].to_lowercase().replace(['\u{2019}', '\u{02BC}'], "'");
                    if seg_lower == "po'" {
                        j += 1;
                    }
                    break;
                }
            } else if c == '-' && j + 1 < char_offsets.len() && is_italian_letter(char_offsets[j + 1].1) {
                j += 1;
            } else {
                break;
            }
        }

        let b_end = if j < char_offsets.len() {
            char_offsets[j].0
        } else {
            sentence.len()
        };

        // Skip if adjacent to digits (e.g., "14a", "v2")
        let adj_digit_left = i > 0 && char_offsets[i - 1].1.is_ascii_digit();
        let adj_digit_right = j < char_offsets.len() && char_offsets[j].1.is_ascii_digit();

        if !adj_digit_left && !adj_digit_right && !in_excluded_range(b_start, b_end, &excluded) {
            let surface = &sentence[b_start..b_end];
            let norm = surface
                .to_lowercase()
                .replace(['\u{2019}', '\u{02BC}'], "'");

            let (elision_prefix, lookup_word) = split_italian_elision(&norm);
            let alpha_chars = lookup_word.chars().filter(|c| c.is_alphabetic()).count();
            if alpha_chars >= 1 && !lookup_word.is_empty() {
                let is_content = if WHOLE_CONTRACTIONS.contains(&norm.as_str()) {
                    true
                } else {
                    alpha_chars >= 3
                        && !is_italian_function_word(&lookup_word)
                        && !is_italian_function_word(&norm)
                };
                out.push(ItalianWordToken {
                    surface: surface.to_string(),
                    lookup_word,
                    elision_prefix,
                    byte_start: b_start,
                    byte_end: b_end,
                    char_start: byte_to_char(b_start),
                    char_end: byte_to_char(b_end),
                    is_content_word: is_content,
                });
            }
        }

        i = j;
    }

    out
}

pub fn split_italian_elision(norm_lower: &str) -> (String, String) {
    if WHOLE_CONTRACTIONS.contains(&norm_lower) {
        return (String::new(), norm_lower.to_string());
    }
    for &pref in ELISION_PREFIXES {
        if let Some(rest) = norm_lower.strip_prefix(pref) {
            if !rest.is_empty() && rest.chars().any(char::is_alphabetic) {
                return (pref.to_string(), rest.to_string());
            }
        }
    }
    // Generic fallback for rare elisions like `c'ho` or `gliel'ha`
    if let Some((left, right)) = norm_lower.split_once('\'') {
        if !left.is_empty() && right.chars().count() >= 2 && right.chars().any(char::is_alphabetic) {
            return (format!("{left}'"), right.to_string());
        }
    }
    (String::new(), norm_lower.to_string())
}

fn fnv1a_mix(mut state: u64, value: u64) -> u64 {
    for b in value.to_le_bytes() {
        state ^= u64::from(b);
        state = state.wrapping_mul(0x100000001b3);
    }
    state
}

fn fnv1a_str(mut state: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        state ^= u64::from(b);
        state = state.wrapping_mul(0x100000001b3);
    }
    state
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

/// Computes a deterministic PRNG value seeded strictly by
/// `(video_id, sentence_index, session_seed)` so word choice stays locked while
/// on screen and across seeking/pausing/resizing, and reshuffles cleanly when
/// `session_seed` is incremented.
pub fn deterministic_word_seed(video_id: &str, sentence_index: u32, session_seed: u64) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    h = fnv1a_str(h, video_id);
    h = fnv1a_mix(h, u64::from(sentence_index));
    h = fnv1a_mix(h, session_seed);
    splitmix64(h)
}

/// Selects a deterministic candidate token order for glossing (returns the
/// preferred indices in fallback order so if the first word somehow cannot be
/// translated, the caller can try the next candidate cleanly).
pub fn choose_candidate_order(
    tokens: &[ItalianWordToken],
    video_id: &str,
    sentence_index: u32,
    session_seed: u64,
    prefer_content_words: bool,
) -> Vec<usize> {
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut primary: Vec<usize> = if prefer_content_words {
        tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_content_word)
            .map(|(i, _)| i)
            .collect()
    } else {
        (0..tokens.len()).collect()
    };

    let mut fallback: Vec<usize> = if prefer_content_words {
        tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_content_word)
            .map(|(i, _)| i)
            .collect()
    } else {
        Vec::new()
    };

    let mut rng = deterministic_word_seed(video_id, sentence_index, session_seed);
    let mut shuffle = |list: &mut [usize]| {
        for i in (1..list.len()).rev() {
            rng = splitmix64(rng);
            let j = (rng as usize) % (i + 1);
            list.swap(i, j);
        }
    };

    shuffle(&mut primary);
    shuffle(&mut fallback);
    primary.extend(fallback);
    primary
}

/// Inserts ` (<gloss>)` right after the chosen Italian word in `sentence`,
/// keeping trailing punctuation attached cleanly after the parentheses.
///
/// Example: `Ho dimenticato le chiavi (keys) sul tavolo.`
pub fn render_glossed_sentence(
    sentence: &str,
    token: &ItalianWordToken,
    gloss: &str,
) -> String {
    render_multi_glossed_sentence(sentence, &[(token, gloss)])
}

/// Inserts ` (<gloss>)` right after each chosen Italian word in `sentence`,
/// preserving punctuation cleanly even when multiple words per sentence are glossed.
pub fn render_multi_glossed_sentence(
    sentence: &str,
    chosen: &[(&ItalianWordToken, &str)],
) -> String {
    if chosen.is_empty() {
        return sentence.to_string();
    }
    let mut sorted: Vec<(&ItalianWordToken, &str)> = chosen
        .iter()
        .copied()
        .filter(|(tok, g)| {
            !g.trim().is_empty() && tok.byte_end <= sentence.len() && tok.byte_start <= tok.byte_end
        })
        .collect();
    if sorted.is_empty() {
        return sentence.to_string();
    }
    sorted.sort_by_key(|(tok, _)| tok.byte_start);

    let mut out = String::with_capacity(sentence.len() + sorted.len() * 16);
    let mut cursor = 0usize;
    for (tok, gloss) in sorted {
        if tok.byte_end < cursor {
            continue;
        }
        out.push_str(&sentence[cursor..tok.byte_end]);
        out.push_str(" (");
        out.push_str(gloss.trim());
        out.push(')');
        cursor = tok.byte_end;
    }
    out.push_str(&sentence[cursor..]);
    out
}

// ============================================================================
// YouTube TimedText JSON3 Cue Normalization & Sentence Segmentation
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimedWordSegment {
    pub text: String,
    pub start_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RawCaptionEvent {
    pub start_ms: u64,
    pub duration_ms: u64,
    pub segments: Vec<TimedWordSegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NormalizedSentenceCue {
    pub sentence_index: u32,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Parses a YouTube `timedtext?fmt=json3` JSON payload into normalized raw events.
pub fn parse_youtube_json3(raw_json: &str) -> Result<Vec<RawCaptionEvent>, String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid json3: {e}"))?;
    let events = root
        .get("events")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "json3 missing events array".to_string())?;

    let mut out = Vec::new();
    for ev in events {
        let Some(t_start) = ev.get("tStartMs").and_then(|v| v.as_u64()) else {
            continue;
        };
        let duration = ev.get("dDurationMs").and_then(|v| v.as_u64()).unwrap_or(2000);
        let Some(segs) = ev.get("segs").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut word_segs = Vec::new();
        for seg in segs {
            let Some(utf8) = seg.get("utf8").and_then(|v| v.as_str()) else {
                continue;
            };
            let cleaned = utf8.replace('\n', " ");
            if cleaned.trim().is_empty() {
                continue;
            }
            let offset = seg.get("tOffsetMs").and_then(|v| v.as_u64()).unwrap_or(0);
            word_segs.push(TimedWordSegment {
                text: cleaned,
                start_ms: t_start.saturating_add(offset),
            });
        }
        if !word_segs.is_empty() {
            out.push(RawCaptionEvent {
                start_ms: t_start,
                duration_ms: duration,
                segments: word_segs,
            });
        }
    }
    Ok(out)
}

/// Merges rolling/overlapping YouTube ASR or manual caption events into clean,
/// non-stuttering sentences with smoothed timing windows and user offset applied.
pub fn build_sentences_from_events(
    events: &[RawCaptionEvent],
    timing_offset_ms: i32,
    min_duration_ms: u32,
    max_duration_ms: u32,
    max_words_per_sentence: usize,
) -> Vec<NormalizedSentenceCue> {
    let max_words = max_words_per_sentence.clamp(6, 36);
    let min_dur = u64::from(min_duration_ms.clamp(400, 5000));
    let max_dur = u64::from(max_duration_ms.clamp(2000, 15000)).max(min_dur);

    // Flatten into deduplicated timed word tokens (handles YouTube's rolling ASR overlap).
    let mut flat_words: Vec<(String, u64, u64)> = Vec::new(); // (word, start_ms, event_end_ms)
    let mut prev_event_words: Vec<String> = Vec::new();

    for ev in events {
        let ev_end = ev.start_ms.saturating_add(ev.duration_ms.max(400));
        let mut cur_tokens: Vec<(String, u64)> = Vec::new();
        for seg in &ev.segments {
            for w in seg.text.split_whitespace() {
                if !w.is_empty() {
                    cur_tokens.push((w.to_string(), seg.start_ms));
                }
            }
        }
        if cur_tokens.is_empty() {
            continue;
        }

        // Detect rolling suffix/prefix overlap with the previous event (common in a.it ASR).
        let cur_lower: Vec<String> = cur_tokens.iter().map(|(w, _)| w.to_lowercase()).collect();
        let mut skip = 0usize;
        if !prev_event_words.is_empty() {
            let max_overlap = prev_event_words.len().min(cur_lower.len());
            for k in (1..=max_overlap).rev() {
                if prev_event_words[prev_event_words.len() - k..] == cur_lower[..k] {
                    skip = k;
                    break;
                }
            }
            // Also skip exact duplicate rolling lines
            if skip == 0 && prev_event_words == cur_lower {
                skip = cur_lower.len();
            }
        }

        for (w, ts) in cur_tokens.iter().skip(skip) {
            // Avoid repeating the exact same word at nearly the same timestamp
            if let Some((last_w, last_ts, _)) = flat_words.last() {
                if last_w.eq_ignore_ascii_case(w) && ts.saturating_sub(*last_ts) <= 250 {
                    continue;
                }
            }
            flat_words.push((w.clone(), *ts, ev_end));
        }

        prev_event_words = cur_lower;
    }

    // Group words into natural sentences using terminal punctuation, silence gaps, or max length.
    let mut sentences: Vec<NormalizedSentenceCue> = Vec::new();
    let mut buf_words: Vec<String> = Vec::new();
    let mut sent_start: u64 = 0;
    let mut sent_end: u64 = 0;
    let mut last_word_ts: u64 = 0;

    let flush = |buf: &mut Vec<String>,
                 start: u64,
                 end: u64,
                 out: &mut Vec<NormalizedSentenceCue>| {
        if buf.is_empty() {
            return;
        }
        let text = buf.join(" ");
        buf.clear();
        if text.trim().is_empty() {
            return;
        }
        let shifted_start = apply_timing_offset(start, timing_offset_ms);
        let raw_end = apply_timing_offset(end.max(start.saturating_add(600)), timing_offset_ms);
        let clamped_end = raw_end
            .max(shifted_start.saturating_add(min_dur))
            .min(shifted_start.saturating_add(max_dur));
        out.push(NormalizedSentenceCue {
            sentence_index: out.len() as u32,
            text,
            start_ms: shifted_start,
            end_ms: clamped_end,
        });
    };

    for (word, w_start, ev_end) in flat_words {
        // Silence gap >= 1100 ms splits unpunctuated ASR streams naturally
        if !buf_words.is_empty() && w_start.saturating_sub(last_word_ts) >= 1100 {
            flush(&mut buf_words, sent_start, sent_end, &mut sentences);
        }

        if buf_words.is_empty() {
            sent_start = w_start;
        }
        sent_end = sent_end.max(ev_end).max(w_start.saturating_add(500));
        last_word_ts = w_start;

        let ends_sentence = word.ends_with('.')
            || word.ends_with('?')
            || word.ends_with('!')
            || word.ends_with('…');
        buf_words.push(word);

        let too_long = buf_words.len() >= max_words
            || (buf_words.len() >= 10 && sent_end.saturating_sub(sent_start) >= max_dur);

        if ends_sentence || too_long {
            flush(&mut buf_words, sent_start, sent_end, &mut sentences);
        }
    }
    flush(&mut buf_words, sent_start, sent_end, &mut sentences);

    // Prevent overlapping consecutive sentences on screen while respecting min display window
    for i in 0..sentences.len().saturating_sub(1) {
        let next_start = sentences[i + 1].start_ms;
        if sentences[i].end_ms > next_start {
            sentences[i].end_ms = next_start.max(sentences[i].start_ms.saturating_add(300));
        }
    }

    sentences
}

pub fn apply_timing_offset(ms: u64, offset_ms: i32) -> u64 {
    if offset_ms >= 0 {
        ms.saturating_add(offset_ms as u64)
    } else {
        ms.saturating_sub(offset_ms.unsigned_abs() as u64)
    }
}

/// Normalizes a sentence for cache key hashing (lowercased, collapsed whitespace).
pub fn normalize_sentence_for_cache(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Returns a stable 64-bit hash of a sentence + options fingerprint.
pub fn sentence_cache_key(
    video_id: &str,
    sentence_index: u32,
    normalized_sentence: &str,
    options_fp: u64,
) -> String {
    let mut h = 0xcbf29ce484222325u64;
    h = fnv1a_str(h, video_id);
    h = fnv1a_mix(h, u64::from(sentence_index));
    h = fnv1a_str(h, normalized_sentence);
    h = fnv1a_mix(h, options_fp);
    format!("{h:016x}")
}

/// Deduplicates caption track metadata by language + ASR flag.
pub fn has_italian_caption_track(tracks: &[CaptionTrackMeta]) -> (bool, bool) {
    let mut has_manual = false;
    let mut has_asr = false;
    let mut seen = HashSet::new();
    for t in tracks {
        let code = t.lang_code.trim().to_ascii_lowercase();
        let is_it = code == "it" || code.starts_with("it-") || code == "a.it";
        if !is_it {
            continue;
        }
        if seen.insert((code.clone(), t.is_asr)) {
            if t.is_asr || code == "a.it" {
                has_asr = true;
            } else {
                has_manual = true;
            }
        }
    }
    (has_manual, has_asr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_keeps_session_seed_exact_in_javascript() {
        let mut s = SubtitleSettings::default();
        s.session_seed = u64::MAX;
        s.normalize();
        assert_eq!(s.session_seed, MAX_SESSION_SEED);
        assert_eq!(s.session_seed as f64 as u64, s.session_seed);
        s.session_seed = 1 << 60; // all low bits zero
        s.normalize();
        assert_eq!(s.session_seed, 1);
        s.session_seed = 42;
        s.normalize();
        assert_eq!(s.session_seed, 42);
    }

    #[test]
    fn tokenizes_elisions_and_skips_sound_tags_and_numbers() {
        let s = "[Musica] Ho dimenticato l'acqua, dell'amico e un'idea nel 2026! https://example.it";
        let toks = tokenize_italian_candidates(s);
        let lookup: Vec<&str> = toks.iter().map(|t| t.lookup_word.as_str()).collect();
        assert!(!lookup.contains(&"musica"));
        assert!(!lookup.contains(&"2026"));
        assert!(!lookup.iter().any(|w| w.contains("example")));
        assert!(lookup.contains(&"dimenticato"));
        assert!(lookup.contains(&"acqua"));
        assert!(lookup.contains(&"amico"));
        assert!(lookup.contains(&"idea"));

        let acqua = toks.iter().find(|t| t.lookup_word == "acqua").unwrap();
        assert_eq!(acqua.surface, "l'acqua");
        assert_eq!(acqua.elision_prefix, "l'");
        assert!(acqua.is_content_word);
    }

    #[test]
    fn keeps_ce_contraction_whole() {
        let s = "Oggi c'è molto sole in piazza.";
        let toks = tokenize_italian_candidates(s);
        let ce = toks.iter().find(|t| t.lookup_word == "c'è").unwrap();
        assert_eq!(ce.surface, "c'è");
        assert!(ce.is_content_word);
    }

    #[test]
    fn content_word_preference_skips_articles_and_prepositions() {
        let s = "Il gatto è sul tavolo di legno.";
        let toks = tokenize_italian_candidates(s);
        let content: Vec<&str> = toks
            .iter()
            .filter(|t| t.is_content_word)
            .map(|t| t.lookup_word.as_str())
            .collect();
        assert_eq!(content, vec!["gatto", "tavolo", "legno"]);

        // Chosen word must be one of the 3 content words when prefer_content_words = true
        for seed in 1..20 {
            let order = choose_candidate_order(&toks, "dQw4w9WgXcQ", 0, seed, true);
            assert!(toks[order[0]].is_content_word);
        }
    }

    #[test]
    fn deterministic_word_selection_locks_and_reshuffles() {
        let s = "Domani mattina andremo insieme al mercato centrale a comprare frutta fresca.";
        let toks = tokenize_italian_candidates(s);
        let first = choose_candidate_order(&toks, "abc123XYZ99", 4, 1, true);
        let repeat = choose_candidate_order(&toks, "abc123XYZ99", 4, 1, true);
        assert_eq!(first, repeat, "same seed must yield identical choice");

        // Across several seeds, different words should be selected
        let mut distinct = HashSet::new();
        for seed in 1..25 {
            let ord = choose_candidate_order(&toks, "abc123XYZ99", 4, seed, true);
            distinct.insert(toks[ord[0]].lookup_word.clone());
        }
        assert!(distinct.len() >= 3, "reshuffling should pick different words");
    }

    #[test]
    fn renders_gloss_right_after_chosen_word_preserving_punctuation() {
        let s = "Ho dimenticato le chiavi sul tavolo.";
        let toks = tokenize_italian_candidates(s);
        let chiavi = toks.iter().find(|t| t.lookup_word == "chiavi").unwrap();
        assert_eq!(
            render_glossed_sentence(s, chiavi, "keys"),
            "Ho dimenticato le chiavi (keys) sul tavolo."
        );

        let tavolo = toks.iter().find(|t| t.lookup_word == "tavolo").unwrap();
        assert_eq!(
            render_glossed_sentence(s, tavolo, "table"),
            "Ho dimenticato le chiavi sul tavolo (table)."
        );
    }

    #[test]
    fn merges_rolling_json3_asr_cues_and_applies_timing_offset() {
        let json3 = r#"{
            "events": [
                {"tStartMs": 1000, "dDurationMs": 2000, "segs": [{"utf8": "Ciao"}, {"utf8": " a", "tOffsetMs": 200}, {"utf8": " tutti", "tOffsetMs": 400}]},
                {"tStartMs": 1600, "dDurationMs": 2000, "segs": [{"utf8": "a tutti"}, {"utf8": " oggi.", "tOffsetMs": 300}]},
                {"tStartMs": 4000, "dDurationMs": 2000, "segs": [{"utf8": "Parliamo di cucina italiana.", "tOffsetMs": 0}]}
            ]
        }"#;
        let events = parse_youtube_json3(json3).unwrap();
        let sents = build_sentences_from_events(&events, -250, 1200, 6500, 18);
        assert_eq!(sents.len(), 2);
        assert_eq!(sents[0].text, "Ciao a tutti oggi.");
        assert_eq!(sents[0].start_ms, 750); // 1000 - 250
        assert_eq!(sents[1].text, "Parliamo di cucina italiana.");
        assert_eq!(sents[1].start_ms, 3750); // 4000 - 250
        assert!(sents[0].end_ms <= sents[1].start_ms);
    }

    #[test]
    fn settings_normalize_clamps_bounds_and_colors() {
        let mut s = SubtitleSettings::default();
        s.timing_offset_ms = 99_999;
        s.font_size_px = 5;
        s.bg_opacity_pct = 200;
        s.text_color = "not-a-color".to_string();
        s.gloss_color = "aabbcc".to_string();
        s.normalize();
        assert_eq!(s.timing_offset_ms, 3000);
        assert_eq!(s.font_size_px, 14);
        assert_eq!(s.bg_opacity_pct, 100);
        assert_eq!(s.text_color, "#FFFFFF");
        assert_eq!(s.gloss_color, "#AABBCC");
    }
}

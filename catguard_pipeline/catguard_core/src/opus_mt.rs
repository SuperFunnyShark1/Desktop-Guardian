//! Pure-Rust Unigram SentencePiece tokenizer/detokenizer, repetition guard, and
//! lazy-loading ONNX Runtime `OpusMtTranslator` (`opus-mt` feature).
//!
//! All Marian token IDs (`decoder_start_token_id`, `eos_token_id`, `pad_token_id`,
//! `unk_token_id`, `vocab_size`) are read strictly from `opus_config.json`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::bundle::compute_file_sha256;
use crate::traits::TranslationError;

/// SentencePiece `piece_type` values from `sentencepiece_model_pb2.ModelProto.SentencePiece.Type`.
const SP_TYPE_NORMAL: u8 = 1;
const SP_TYPE_UNKNOWN: u8 = 2;
const SP_TYPE_USER_DEFINED: u8 = 4;
const UNK_PENALTY: f64 = 10.0;
const SPIECE_UNDERLINE: char = '\u{2581}';

/// Metadata loaded from `<bundle_dir>/translation/<pair>/opus_config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpusConfig {
    pub model_name: String,
    pub decoder_start_token_id: i64,
    pub eos_token_id: i64,
    pub pad_token_id: i64,
    pub unk_token_id: i64,
    pub vocab_size: usize,
    #[serde(default = "default_max_source_tokens")]
    pub max_source_tokens: usize,
    #[serde(default = "default_max_new_tokens")]
    pub max_new_tokens: usize,
    #[serde(default)]
    pub quantized: bool,
    pub num_layers: usize,
    #[serde(default)]
    pub sha256: BTreeMap<String, String>,
}

fn default_max_source_tokens() -> usize {
    512
}
fn default_max_new_tokens() -> usize {
    128
}

impl OpusConfig {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, TranslationError> {
        let p = path.as_ref();
        let raw = fs::read_to_string(p).map_err(|e| {
            TranslationError::ConfigError(format!("failed to read '{}': {e}", p.display()))
        })?;
        let cfg: Self = serde_json::from_str(&raw).map_err(|e| {
            TranslationError::ConfigError(format!("invalid opus_config.json '{}': {e}", p.display()))
        })?;
        if cfg.max_source_tokens < 2 {
            return Err(TranslationError::ConfigError(
                "max_source_tokens must be >= 2".to_string(),
            ));
        }
        if cfg.num_layers == 0 {
            return Err(TranslationError::ConfigError(
                "num_layers must be > 0".to_string(),
            ));
        }
        Ok(cfg)
    }

    pub fn verify_directory(&self, pair_dir: &Path) -> Result<(), TranslationError> {
        for (rel, expected) in &self.sha256 {
            let file_path = pair_dir.join(rel);
            if !file_path.exists() {
                return Err(TranslationError::ModelNotFound(file_path.display().to_string()));
            }
            let actual = compute_file_sha256(&file_path)
                .map_err(|e| TranslationError::ConfigError(e.to_string()))?;
            let exp_lower = expected.trim().to_ascii_lowercase();
            if actual != exp_lower {
                return Err(TranslationError::ChecksumMismatch {
                    file: rel.clone(),
                    expected: exp_lower,
                    actual,
                });
            }
        }
        Ok(())
    }
}

/// Piece record stored in `source_unigram.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnigramPiece {
    pub piece: String,
    pub score: f64,
    pub id: i64,
    #[serde(default = "default_piece_type")]
    pub piece_type: u8,
}

fn default_piece_type() -> u8 {
    SP_TYPE_NORMAL
}

/// JSON schema for `source_unigram.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceUnigramData {
    #[serde(default = "default_true")]
    pub add_dummy_prefix: bool,
    #[serde(default = "default_true")]
    pub remove_extra_whitespaces: bool,
    #[serde(default = "default_true")]
    pub escape_whitespaces: bool,
    #[serde(default)]
    pub treat_whitespace_as_suffix: bool,
    pub unk_id: i64,
    pub eos_id: i64,
    pub pad_id: i64,
    pub pieces: Vec<UnigramPiece>,
}

fn default_true() -> bool {
    true
}

/// Character trie stored as one shared edge table: a vocabulary has far more nodes than
/// branches, so a separate `HashMap` per node would waste most of its memory.
#[derive(Debug, Clone)]
struct PieceTrie {
    edges: HashMap<(u32, char), u32>,
    /// `(marian_id, score)` of the piece ending at each node.
    entries: Vec<Option<(i64, f64)>>,
}

impl PieceTrie {
    const ROOT: u32 = 0;

    fn new() -> Self {
        Self {
            edges: HashMap::new(),
            entries: vec![None],
        }
    }

    fn child(&self, node: u32, ch: char) -> Option<u32> {
        self.edges.get(&(node, ch)).copied()
    }

    fn insert_path(&mut self, piece: &str) -> u32 {
        let mut cur = Self::ROOT;
        for ch in piece.chars() {
            let fresh = self.entries.len() as u32;
            cur = *self.edges.entry((cur, ch)).or_insert(fresh);
            if cur == fresh {
                self.entries.push(None);
            }
        }
        cur
    }
}

/// Pure-Rust Viterbi Unigram SentencePiece encoder matching `MarianTokenizer` (`source.spm` + `vocab.json`).
#[derive(Debug, Clone)]
pub struct UnigramTokenizer {
    add_dummy_prefix: bool,
    remove_extra_whitespaces: bool,
    escape_whitespaces: bool,
    treat_whitespace_as_suffix: bool,
    unk_id: i64,
    eos_id: i64,
    pad_id: i64,
    min_score: f64,
    trie: PieceTrie,
}

impl UnigramTokenizer {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, TranslationError> {
        let p = path.as_ref();
        let raw = fs::read_to_string(p).map_err(|e| {
            TranslationError::TokenizerError(format!("failed to read '{}': {e}", p.display()))
        })?;
        let data: SourceUnigramData = serde_json::from_str(&raw).map_err(|e| {
            TranslationError::TokenizerError(format!("invalid source_unigram.json: {e}"))
        })?;
        Ok(Self::from_data(data))
    }

    pub fn from_data(data: SourceUnigramData) -> Self {
        let mut trie = PieceTrie::new();
        let mut user_defined_nodes: HashSet<u32> = HashSet::new();
        let mut min_score = 0.0_f64;

        for p in &data.pieces {
            if p.piece_type == SP_TYPE_NORMAL || p.piece_type == SP_TYPE_USER_DEFINED {
                if p.score < min_score {
                    min_score = p.score;
                }
                if p.piece.is_empty() {
                    continue;
                }
                let node = trie.insert_path(&p.piece);
                let is_user_defined = p.piece_type == SP_TYPE_USER_DEFINED;
                let score = if is_user_defined { 0.0 } else { p.score };
                // Keep highest-scoring piece on rare duplicate strings.
                let keep_previous = trie.entries[node as usize].is_some_and(|(_, prev_score)| {
                    user_defined_nodes.contains(&node) || (!is_user_defined && prev_score >= score)
                });
                if !keep_previous {
                    trie.entries[node as usize] = Some((p.id, score));
                    if is_user_defined {
                        user_defined_nodes.insert(node);
                    }
                }
            } else if p.piece_type == SP_TYPE_UNKNOWN && p.score < min_score {
                min_score = p.score;
            }
        }

        trie.edges.shrink_to_fit();
        trie.entries.shrink_to_fit();

        Self {
            add_dummy_prefix: data.add_dummy_prefix,
            remove_extra_whitespaces: data.remove_extra_whitespaces,
            escape_whitespaces: data.escape_whitespaces,
            treat_whitespace_as_suffix: data.treat_whitespace_as_suffix,
            unk_id: data.unk_id,
            eos_id: data.eos_id,
            pad_id: data.pad_id,
            min_score,
            trie,
        }
    }

    pub fn unk_id(&self) -> i64 {
        self.unk_id
    }

    pub fn eos_id(&self) -> i64 {
        self.eos_id
    }

    pub fn pad_id(&self) -> i64 {
        self.pad_id
    }

    /// Normalizes input text to match SentencePiece `nmt_nfkc` / `nfkc` defaults.
    pub fn normalize(&self, text: &str) -> String {
        let mut s: String = text
            .chars()
            .filter(|&c| c != '\u{0000}' && c != '\u{FEFF}')
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .collect::<String>()
            .nfkc()
            .collect();

        if self.remove_extra_whitespaces {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            s = collapsed;
        }

        if s.is_empty() {
            return String::new();
        }

        if self.escape_whitespaces {
            let mut out = String::with_capacity(s.len() + 4);
            if self.add_dummy_prefix && !self.treat_whitespace_as_suffix {
                out.push(SPIECE_UNDERLINE);
            }
            for ch in s.chars() {
                if ch == ' ' {
                    out.push(SPIECE_UNDERLINE);
                } else {
                    out.push(ch);
                }
            }
            if self.add_dummy_prefix && self.treat_whitespace_as_suffix {
                out.push(SPIECE_UNDERLINE);
            }
            out
        } else {
            s
        }
    }

    /// Encodes `text` using exact Viterbi Unigram DP, truncating to `max_source_tokens - 1`
    /// and appending `eos_id`.
    pub fn encode(&self, text: &str, max_source_tokens: usize) -> Vec<i64> {
        let max_source_tokens = max_source_tokens.max(1);
        let norm = self.normalize(text);
        if norm.is_empty() {
            return vec![self.eos_id];
        }

        let chars: Vec<char> = norm.chars().collect();
        let n = chars.len();
        let unk_score = self.min_score - UNK_PENALTY;

        // Best path score ending at char index `pos` and backpointer `(prev_pos, token_id, is_unk)`.
        let mut best_score = vec![f64::NEG_INFINITY; n + 1];
        let mut prev_pos = vec![0usize; n + 1];
        let mut prev_id = vec![self.unk_id; n + 1];
        let mut prev_is_unk = vec![false; n + 1];
        best_score[0] = 0.0;

        for start in 0..n {
            let base = best_score[start];
            if !base.is_finite() {
                continue;
            }

            let mut node = PieceTrie::ROOT;
            let mut has_single_char = false;

            for end in start..n {
                let Some(next) = self.trie.child(node, chars[end]) else {
                    break;
                };
                node = next;
                if let Some((id, score)) = self.trie.entries[node as usize] {
                    if end == start {
                        has_single_char = true;
                    }
                    let cand = base + score;
                    if cand > best_score[end + 1] {
                        best_score[end + 1] = cand;
                        prev_pos[end + 1] = start;
                        prev_id[end + 1] = id;
                        prev_is_unk[end + 1] = false;
                    }
                }
            }

            if !has_single_char {
                let cand = base + unk_score;
                if cand > best_score[start + 1] {
                    best_score[start + 1] = cand;
                    prev_pos[start + 1] = start;
                    prev_id[start + 1] = self.unk_id;
                    prev_is_unk[start + 1] = true;
                }
            }
        }

        // Backtrack and collapse consecutive `<unk>` tokens (SentencePiece behavior).
        let mut rev: Vec<(i64, bool)> = Vec::new();
        let mut cur = n;
        while cur > 0 {
            rev.push((prev_id[cur], prev_is_unk[cur]));
            cur = prev_pos[cur];
        }
        rev.reverse();

        let mut ids = Vec::with_capacity(rev.len() + 1);
        let mut last_was_unk = false;
        for (id, is_unk) in rev {
            if is_unk && last_was_unk {
                continue;
            }
            ids.push(id);
            last_was_unk = is_unk;
        }

        let max_body = max_source_tokens.saturating_sub(1);
        if ids.len() > max_body {
            ids.truncate(max_body);
        }
        ids.push(self.eos_id);
        ids
    }
}

/// Loads `target_vocab.json` (`{ "<id>": "<piece>" }`) into a fast ID->piece map.
pub fn load_target_vocab(path: impl AsRef<Path>) -> Result<HashMap<i64, String>, TranslationError> {
    let p = path.as_ref();
    let raw = fs::read_to_string(p).map_err(|e| {
        TranslationError::TokenizerError(format!("failed to read '{}': {e}", p.display()))
    })?;
    let str_map: HashMap<String, String> = serde_json::from_str(&raw).map_err(|e| {
        TranslationError::TokenizerError(format!("invalid target_vocab.json: {e}"))
    })?;
    let mut out = HashMap::with_capacity(str_map.len());
    for (k, v) in str_map {
        if let Ok(id) = k.parse::<i64>() {
            out.insert(id, v);
        }
    }
    Ok(out)
}

/// Detokenizes generated Marian token IDs using `target_vocab` and token IDs from `opus_config.json`.
pub fn detokenize_ids(
    ids: &[i64],
    target_vocab: &HashMap<i64, String>,
    eos_token_id: i64,
    pad_token_id: i64,
    decoder_start_token_id: i64,
) -> String {
    let mut buf = String::new();
    for &id in ids {
        if id == eos_token_id {
            break;
        }
        if id == pad_token_id || id == decoder_start_token_id {
            continue;
        }
        if let Some(piece) = target_vocab.get(&id) {
            buf.push_str(piece);
        }
    }
    buf.replace(SPIECE_UNDERLINE, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns `true` when the last `repeat_limit` generated tokens are identical and
/// represent a non-whitespace piece (prevents runaway greedy decoding loops).
pub fn should_stop_repetition(
    generated_ids: &[i64],
    repeat_limit: usize,
    target_vocab: &HashMap<i64, String>,
) -> bool {
    if repeat_limit == 0 || generated_ids.len() < repeat_limit {
        return false;
    }
    let tail = &generated_ids[generated_ids.len() - repeat_limit..];
    let first = tail[0];
    if !tail.iter().all(|&id| id == first) {
        return false;
    }
    target_vocab
        .get(&first)
        .is_some_and(|piece| !piece.replace(SPIECE_UNDERLINE, "").trim().is_empty())
}

// ============================================================================
// ONNX Runtime `OpusMtTranslator` (`--features opus-mt`)
// ============================================================================

#[cfg(feature = "opus-mt")]
mod ort_impl {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use ort::environment::Environment;
    use ort::session::builder::GraphOptimizationLevel;
    use ort::session::Session;
    use ort::value::{DynValue, Tensor};

    use crate::models::TranslationConfig;
    use crate::opus_mt::{
        detokenize_ids, load_target_vocab, should_stop_repetition, OpusConfig, UnigramTokenizer,
    };
    use crate::traits::{DetectedLanguage, TextTranslator, TranslationError};
    use std::collections::HashMap;

    struct KvSlotNames {
        /// Output name on `decoder_model.onnx` (`present.<i>.decoder.key`, etc.)
        init_output_name: String,
        /// Input name on `decoder_with_past_model.onnx` (`past_key_values.<i>.decoder.key`, etc.)
        past_input_name: String,
        /// Output name on `decoder_with_past_model.onnx` (present only for decoder self-attn K/V)
        step_output_name: Option<String>,
        is_encoder_kv: bool,
    }

    pub(super) struct LoadedOpusPair {
        config: OpusConfig,
        tokenizer: UnigramTokenizer,
        target_vocab: HashMap<i64, String>,
        encoder: Session,
        decoder_init: Session,
        decoder_past: Session,
        kv_slots: Vec<KvSlotNames>,
    }

    fn build_session(
        env: &Environment,
        path: &Path,
        intra_op_threads: usize,
    ) -> Result<Session, TranslationError> {
        let threads = intra_op_threads.max(1);
        Session::builder(env)
            .map_err(|e| {
                TranslationError::InferenceError(format!("ORT session builder failed: {e}"))
            })?
            .with_optimization_level(GraphOptimizationLevel::All)
            .unwrap_or_else(|e| e.recover())
            .with_intra_threads(threads)
            .unwrap_or_else(|e| e.recover())
            .commit_from_file(path)
            .map_err(|e| {
                TranslationError::InferenceError(format!(
                    "failed to load ONNX model '{}': {e}",
                    path.display()
                ))
            })
    }

    /// Maps dynamic `present.*` / `past_key_values.*` names from loaded sessions so we
    /// never guess ONNX tensor ordering.
    fn discover_kv_slots(
        decoder_init: &Session,
        decoder_past: &Session,
    ) -> Result<Vec<KvSlotNames>, TranslationError> {
        let init_outs: Vec<String> = decoder_init
            .outputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();
        let past_ins: Vec<String> = decoder_past
            .inputs()
            .iter()
            .map(|i| i.name().to_string())
            .collect();
        let past_outs: Vec<String> = decoder_past
            .outputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();

        let mut slots = Vec::new();
        for out_name in &init_outs {
            if !out_name.starts_with("present.") {
                continue;
            }
            let suffix = &out_name["present.".len()..];
            let expected_past_in = format!("past_key_values.{suffix}");
            if !past_ins.iter().any(|n| n == &expected_past_in) {
                return Err(TranslationError::ConfigError(format!(
                    "decoder_with_past_model.onnx is missing expected input '{expected_past_in}' for '{out_name}'"
                )));
            }
            let is_encoder_kv = suffix.contains(".encoder.");
            let step_output_name = if !is_encoder_kv && past_outs.iter().any(|n| n == out_name) {
                Some(out_name.clone())
            } else {
                None
            };
            slots.push(KvSlotNames {
                init_output_name: out_name.clone(),
                past_input_name: expected_past_in,
                step_output_name,
                is_encoder_kv,
            });
        }

        if slots.is_empty() {
            return Err(TranslationError::ConfigError(
                "no present.* KV cache outputs discovered on decoder_model.onnx".to_string(),
            ));
        }
        Ok(slots)
    }

    fn argmax_last_token(logits_val: &DynValue) -> Result<i64, TranslationError> {
        let (shape, data) = logits_val.try_extract_tensor::<f32>().map_err(|e| {
            TranslationError::InferenceError(format!("failed to extract logits tensor: {e}"))
        })?;
        let dims: Vec<usize> = shape.iter().map(|&d| d.max(0) as usize).collect();
        if dims.len() != 3 || dims[2] == 0 {
            return Err(TranslationError::InferenceError(format!(
                "unexpected logits shape: {dims:?}"
            )));
        }
        let seq_len = dims[1];
        let vocab_size = dims[2];
        let start = seq_len.saturating_sub(1) * vocab_size;
        let row = data.get(start..start + vocab_size).ok_or_else(|| {
            TranslationError::InferenceError("logits slice out of bounds".to_string())
        })?;

        let mut best_id = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (idx, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_id = idx;
            }
        }
        Ok(best_id as i64)
    }

    fn clone_f32_tensor(val: &DynValue) -> Result<Tensor<f32>, TranslationError> {
        let (shape, data) = val.try_extract_tensor::<f32>().map_err(|e| {
            TranslationError::InferenceError(format!("failed to extract KV tensor: {e}"))
        })?;
        let dims: Vec<usize> = shape.iter().map(|&d| d.max(0) as usize).collect();
        Tensor::from_array((dims, data.to_vec())).map_err(|e| {
            TranslationError::InferenceError(format!("failed to clone KV tensor: {e}"))
        })
    }

    impl LoadedOpusPair {
        fn load(
            env: &Environment,
            pair_dir: &Path,
            cfg: &TranslationConfig,
        ) -> Result<Self, TranslationError> {
            if !pair_dir.is_dir() {
                return Err(TranslationError::ModelNotFound(pair_dir.display().to_string()));
            }
            let opus_cfg = OpusConfig::from_file(pair_dir.join("opus_config.json"))?;
            if cfg.verify_checksums {
                opus_cfg.verify_directory(pair_dir)?;
            }

            let tokenizer = UnigramTokenizer::from_file(pair_dir.join("source_unigram.json"))?;
            let target_vocab = load_target_vocab(pair_dir.join("target_vocab.json"))?;

            let encoder = build_session(
                env,
                &pair_dir.join("encoder_model.onnx"),
                cfg.intra_op_threads,
            )?;
            let decoder_init = build_session(
                env,
                &pair_dir.join("decoder_model.onnx"),
                cfg.intra_op_threads,
            )?;
            let decoder_past = build_session(
                env,
                &pair_dir.join("decoder_with_past_model.onnx"),
                cfg.intra_op_threads,
            )?;

            let kv_slots = discover_kv_slots(&decoder_init, &decoder_past)?;

            Ok(Self {
                config: opus_cfg,
                tokenizer,
                target_vocab,
                encoder,
                decoder_init,
                decoder_past,
                kv_slots,
            })
        }

        fn translate(
            &mut self,
            text: &str,
            cfg: &TranslationConfig,
        ) -> Result<String, TranslationError> {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(String::new());
            }

            let src_ids = self.tokenizer.encode(trimmed, self.config.max_source_tokens);
            let src_len = src_ids.len();
            let enc_shape = [1_usize, src_len];
            let mask_data = vec![1_i64; src_len];

            let enc_ids_tensor = Tensor::from_array((enc_shape, src_ids)).map_err(|e| {
                TranslationError::InferenceError(format!("encoder input_ids tensor error: {e}"))
            })?;
            let enc_mask_tensor = Tensor::from_array((enc_shape, mask_data.clone())).map_err(|e| {
                TranslationError::InferenceError(format!(
                    "encoder attention_mask tensor error: {e}"
                ))
            })?;

            let enc_hidden_tensor = {
                let enc_outputs = self
                    .encoder
                    .run(ort::inputs![
                        "input_ids" => enc_ids_tensor,
                        "attention_mask" => enc_mask_tensor
                    ])
                    .map_err(|e| {
                        TranslationError::InferenceError(format!("encoder run failed: {e}"))
                    })?;
                clone_f32_tensor(&enc_outputs[0])?
            };

            let dec_start = self.config.decoder_start_token_id;
            let eos_id = self.config.eos_token_id;
            let pad_id = self.config.pad_token_id;
            let max_new = cfg
                .max_new_tokens
                .min(self.config.max_new_tokens)
                .min((src_len * 3 / 2) + 16)
                .max(1);

            // Step 0: decoder_model.onnx
            let dec_in_tensor = Tensor::from_array(([1_usize, 1_usize], vec![dec_start]))
                .map_err(|e| {
                    TranslationError::InferenceError(format!("decoder input tensor error: {e}"))
                })?;
            let enc_mask_init = Tensor::from_array((enc_shape, mask_data.clone())).map_err(|e| {
                TranslationError::InferenceError(format!("decoder mask tensor error: {e}"))
            })?;

            let mut kv_tensors: Vec<Tensor<f32>> = Vec::with_capacity(self.kv_slots.len());
            let mut next_tok: i64;
            {
                let init_outputs = self
                    .decoder_init
                    .run(ort::inputs![
                        "input_ids" => dec_in_tensor,
                        "encoder_hidden_states" => enc_hidden_tensor,
                        "encoder_attention_mask" => enc_mask_init
                    ])
                    .map_err(|e| {
                        TranslationError::InferenceError(format!("decoder_init run failed: {e}"))
                    })?;

                next_tok = argmax_last_token(&init_outputs["logits"])?;
                for slot in &self.kv_slots {
                    kv_tensors.push(clone_f32_tensor(&init_outputs[slot.init_output_name.as_str()])?);
                }
            }

            let mut generated = vec![next_tok];

            // Steps 1..max_new: decoder_with_past_model.onnx
            for _ in 1..max_new {
                if next_tok == eos_id {
                    break;
                }
                if should_stop_repetition(&generated, cfg.repeat_stop_count, &self.target_vocab) {
                    break;
                }

                let step_in = Tensor::from_array(([1_usize, 1_usize], vec![next_tok]))
                    .map_err(|e| {
                        TranslationError::InferenceError(format!("step input tensor error: {e}"))
                    })?;
                let step_mask =
                    Tensor::from_array((enc_shape, mask_data.clone())).map_err(|e| {
                        TranslationError::InferenceError(format!("step mask tensor error: {e}"))
                    })?;

                let mut named_inputs: Vec<(String, ort::session::SessionInputValue<'_>)> =
                    Vec::with_capacity(2 + self.kv_slots.len());
                named_inputs.push(("input_ids".to_string(), step_in.into()));
                named_inputs.push(("encoder_attention_mask".to_string(), step_mask.into()));
                for (idx, slot) in self.kv_slots.iter().enumerate() {
                    named_inputs.push((slot.past_input_name.clone(), (&kv_tensors[idx]).into()));
                }

                let step_outputs = self.decoder_past.run(named_inputs).map_err(|e| {
                    TranslationError::InferenceError(format!("decoder_with_past run failed: {e}"))
                })?;

                next_tok = argmax_last_token(&step_outputs["logits"])?;
                generated.push(next_tok);

                // Replace only decoder self-attention KV; encoder cross-attention KV stays constant.
                for (idx, slot) in self.kv_slots.iter().enumerate() {
                    if !slot.is_encoder_kv
                        && let Some(out_name) = slot.step_output_name.as_deref()
                    {
                        kv_tensors[idx] = clone_f32_tensor(&step_outputs[out_name])?;
                    }
                }
            }

            Ok(detokenize_ids(
                &generated,
                &self.target_vocab,
                eos_id,
                pad_id,
                dec_start,
            ))
        }
    }

    /// Lazy-loading CPU ONNX Runtime translator supporting `es_en` and `it_en` Opus-MT models.
    pub struct OpusMtTranslator {
        ort_env: Environment,
        models_root: PathBuf,
        config: TranslationConfig,
        es_en: Mutex<Option<LoadedOpusPair>>,
        it_en: Mutex<Option<LoadedOpusPair>>,
    }

    impl OpusMtTranslator {
        pub fn new(
            ort_env: Environment,
            models_root: impl Into<PathBuf>,
            config: TranslationConfig,
        ) -> Self {
            Self {
                ort_env,
                models_root: models_root.into(),
                config,
                es_en: Mutex::new(None),
                it_en: Mutex::new(None),
            }
        }

        pub fn models_root(&self) -> &Path {
            &self.models_root
        }

        pub fn config(&self) -> &TranslationConfig {
            &self.config
        }

        fn translate_slot(
            &self,
            pair_name: &str,
            slot_mutex: &Mutex<Option<LoadedOpusPair>>,
            text: &str,
        ) -> Result<String, TranslationError> {
            let mut slot = slot_mutex.lock().map_err(|_| {
                TranslationError::InferenceError(format!("translator mutex poisoned for {pair_name}"))
            })?;

            if slot.is_none() {
                let pair_dir = self.models_root.join(pair_name);
                let loaded = LoadedOpusPair::load(&self.ort_env, &pair_dir, &self.config)?;
                *slot = Some(loaded);
            }

            let res = slot
                .as_mut()
                .expect("loaded above")
                .translate(text, &self.config);

            if !self.config.keep_loaded {
                *slot = None;
            }
            res
        }
    }

    impl TextTranslator for OpusMtTranslator {
        fn translate_to_en(
            &self,
            text: &str,
            source_lang: DetectedLanguage,
        ) -> Result<String, TranslationError> {
            match source_lang {
                DetectedLanguage::Spanish => {
                    self.translate_slot("es_en", &self.es_en, text)
                }
                DetectedLanguage::Italian => {
                    self.translate_slot("it_en", &self.it_en, text)
                }
                DetectedLanguage::English => Ok(text.to_string()),
                other => Err(TranslationError::UnsupportedLanguage(other)),
            }
        }
    }
}

#[cfg(feature = "opus-mt")]
pub use ort_impl::OpusMtTranslator;

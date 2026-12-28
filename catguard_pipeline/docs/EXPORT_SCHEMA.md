# CatGuard Model & Bundle Export Schema

This document specifies the exact contract between your Python training/export scripts and `catguard_core` so real trained models (`MobileNetV3-Small` and `all-MiniLM-L6-v2`) can be dropped into `bundle/` without changing Rust code.

## 1. Sign Convention (Mandatory)

Every logit inside `catguard_core` uses **one unambiguous sign convention**:

- **`positive_class = "unproductive"`**
- **Higher logit = more unproductive (`block = true`)**
- `p_unproductive = sigmoid(z_final) = 1 / (1 + exp(-z_final))`
- `block = p_unproductive >= decision_threshold`

If your Python training code used **`1 = productive`**, **negate the final linear head's weight and bias before exporting**:

```python
with torch.no_grad():
    head.weight.mul_(-1.0)
    if head.bias is not None:
        head.bias.mul_(-1.0)
```

Also double-check `bundle.json` sets `"positive_class": "unproductive"`. `BundleLoader` rejects any other value.

## 2. Exported Model Tensor Specs

### Thumbnail CNN (`MobileNetV3-Small`)
- **ONNX (`thumbnail_cnn.onnx`, Windows / optional Android):**
  - Input: `pixel_values` (float32), shape `[1, 3, 224, 224]` (`image_layout = "nchw"`)
  - Output: `logit` (float32), shape `[1, 1]` or `[1]` (single scalar logit for `unproductive`)
- **LiteRT / TFLite (`thumbnail_cnn.tflite`, Android):**
  - Input: float32, shape `[1, 224, 224, 3]` (`image_layout = "nhwc"`)
  - Output: float32, shape `[1, 1]` or `[1]`

### Text Encoder (`all-MiniLM-L6-v2` + classification head)
- **ONNX (`text_encoder.onnx`) / LiteRT (`text_encoder.tflite`):**
  - Inputs:
    - `input_ids` (int64), shape `[1, max_seq_len]` (default `128`)
    - `attention_mask` (int64), shape `[1, max_seq_len]`
    - `token_type_ids` (int64), shape `[1, max_seq_len]` (optional; all zeros for single sequence)
  - Output: `logit` (float32), shape `[1, 1]` or `[1]` (single scalar logit for `unproductive`)
- **Tokenizer (`tokenizer.json`):**
  - Hugging Face `tokenizers` JSON format (v1.0 or canonical v2.0), WordPiece model with `[PAD]`, `[UNK]`, `[CLS]`, `[SEP]`.

## 3. Deterministic Preprocessing Constants

### Text Cleaning (Exact Order)
1. **Replace URLs** (`http://`, `https://`, `www.`, bare domains with common TLDs) with `" "`. Do not strip decimals like `3.14` or version strings like `v2.0`.
2. **Replace timestamps** (`\b\d{1,2}:\d{2}(?::\d{2})?\b`) with `" "`.
3. **Hashtag walls:** remove consecutive runs of `>= hashtag_wall_min_run` (default `3`) word-hashtags (`#word` with at least one letter). Strip leading `#` from isolated word-hashtags (runs `< 3`), leaving the word. Preserve `C#`, `#1`, and standalone `#`.
4. **Strip emojis & glue codepoints:** match Unicode emojis (longest sequence first, including ZWJ sequences, skin tones, flags, and keycaps like `1️⃣`) plus leftover glue codepoints (`\u{FE0F}`, `\u{200D}`, `\u{20E3}`, `\u{1F3FB}..=\u{1F3FF}`, `\u{1F1E6}..=\u{1F1FF}`). Replace each removed emoji/codepoint with `" "` so `python🔥guide` becomes `python guide`. Preserve plain ASCII digits `0`–`9`, `#`, and `*`.
5. **Collapse whitespace & trim.**
6. **Canonical encoder string format:**
   ```text
   Title: {cleaned_title} | Channel: {cleaned_channel} | Description: {cleaned_desc}
   ```
   Right-truncate to `max_seq_len` (default `128`) and right-pad with `[PAD]` so truncation only ever drops trailing description text.

### `[UNK]` Ratio Check
- `unk_ratio = unk_count / non_pad_tokens`
- `text_reliable = (non_pad_tokens > 0) and (unk_ratio <= max_unk_ratio)` (default `0.25`)

### Thumbnail Preprocessing
- Decode JPEG or WebP to 8-bit RGB.
- **Resize mode (`bundle.json: preprocessing.resize_mode`):**
  - `"letterbox"` (default): `scale = min(S / w, S / h)`, `new_w = round(w * scale)`, `new_h = round(h * scale)`, bilinear resize (`FilterType::Triangle` / `PIL.Image.BILINEAR`), center on `S x S` canvas filled with `pad_rgb = [128, 128, 128]`.
    - Example: `320x180 -> 224x126` with `49` px top pad and `49` px bottom pad.
  - `"squash"`: direct bilinear resize to `S x S`.
- **Normalization:** `(pixel_u8 / 255.0 - mean[c]) / std[c]`
  - `imagenet_mean = [0.485, 0.456, 0.406]`
  - `imagenet_std = [0.229, 0.224, 0.225]`
- **Layout:** `"nchw"` (`[1, 3, H, W]`) or `"nhwc"` (`[1, H, W, 3]`).
- **Missing/corrupt thumbnail:** never pass zero-filled pixels; set `thumbnail_available = false` and fall back to metadata-only scoring.

## 4. `bundle.json` Schema

```json
{
  "bundle_version": "1.0.0",
  "positive_class": "unproductive",
  "verify_checksums": true,
  "files": {
    "rules.toml": "<lowercase-sha256-hex>",
    "tokenizer.json": "<lowercase-sha256-hex>",
    "thumbnail_cnn.onnx": "<lowercase-sha256-hex>",
    "text_encoder.onnx": "<lowercase-sha256-hex>"
  },
  "preprocessing": {
    "max_seq_len": 128,
    "resize_mode": "letterbox",
    "image_size": 224,
    "pad_rgb": [128, 128, 128],
    "imagenet_mean": [0.485, 0.456, 0.406],
    "imagenet_std": [0.229, 0.224, 0.225],
    "image_layout": "nchw",
    "max_unk_ratio": 0.25,
    "allowlist_description_sentences": 2,
    "hashtag_wall_min_run": 3
  },
  "fusion": {
    "mode": "late_logit",
    "w_vis": 0.5,
    "w_text": 0.5,
    "b": 0.0,
    "w_text_only": 1.0,
    "b_text_only": 0.0,
    "w_vis_only": 1.0,
    "b_vis_only": 0.0,
    "w_curr": 0.6,
    "decision_threshold": 0.5,
    "max_soft_boost": 2.0
  },
  "runtime": {
    "context_sample_count": 10,
    "cache_ttl_secs": 604800,
    "metadata_retry_delay_ms": 300,
    "abort_on_channel_list_failure": true,
    "short_max_duration_sec": 60
  }
}
```

> **Note:** Tune `decision_threshold` asymmetrically on a held-out precision-recall curve rather than leaving it at `0.50`.

## 5. `parity_tests.json` Schema

Your Python export script should emit `tests/fixtures/parity_tests.json` matching:

```json
{
  "schema_version": "1.0",
  "positive_class": "unproductive",
  "text_cleaning_cases": [
    { "name": "...", "raw": "...", "hashtag_wall_min_run": 3, "expected_cleaned": "..." }
  ],
  "formatted_text_cases": [
    { "name": "...", "title": "...", "channel_name": "...", "description": "...", "hashtag_wall_min_run": 3, "expected_formatted": "..." }
  ],
  "decision_cases": [
    {
      "name": "...",
      "fusion": { ... },
      "z_vis": 2.0,
      "z_text": 1.0,
      "channel_mean_logit": 0.5,
      "soft_boost_sum": 0.0,
      "expected_z_video": 1.7,
      "expected_z_agg": 1.34,
      "expected_z_final": 1.34,
      "expected_prob": 0.79248995,
      "expected_block": true
    }
  ]
}
```

Run `cargo test --workspace` after overwriting `bundle/` and `tests/fixtures/parity_tests.json` to confirm byte-for-byte preprocessing and numerical parity before shipping to Windows or Android.

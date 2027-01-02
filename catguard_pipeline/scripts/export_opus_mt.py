#!/usr/bin/env python3
"""
Export, dynamically quantize (QUInt8), verify, and bundle Helsinki-NLP Opus-MT
Spanish->English and Italian->English models for `catguard_core`.

Usage:
    python catguard_pipeline/scripts/export_opus_mt.py

Environment hygiene:
  - Uses existing `productivity_cat_guard` Conda env (PyTorch, transformers, onnx, onnxruntime).
  - Never modifies PyTorch / CUDA / transformers versions.
  - Requires `sentencepiece` (e.g., via a disposable temp PYTHONPATH folder) to parse `source.spm`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np
import onnx
import onnxruntime as ort
from onnxruntime.quantization import QuantType, quantize_dynamic
import torch
from transformers import MarianMTModel, MarianTokenizer
from transformers.cache_utils import DynamicCache, EncoderDecoderCache

SCRIPT_DIR = Path(__file__).resolve().parent
PIPELINE_ROOT = SCRIPT_DIR.parent
DEFAULT_OUT_ROOT = PIPELINE_ROOT / "bundle" / "translation"
DEFAULT_PARITY_PATH = PIPELINE_ROOT / "tests" / "fixtures" / "translation_parity.json"

PAIRS = [
    ("es_en", "es", "Helsinki-NLP/opus-mt-es-en"),
    ("it_en", "it", "Helsinki-NLP/opus-mt-it-en"),
]

# 15 realistic Spanish & Italian YouTube-style snippets (tutorials, medical/emergency,
# gaming/clickbait, mixed EN+ES/IT technical terms).
PARITY_SNIPPETS: List[Tuple[str, str]] = [
    ("es", "Tutorial de Rust y ESP32 paso a paso"),
    ("es", "Cómo arreglar un enchufe eléctrico en casa sin riesgos"),
    ("es", "Primeros auxilios para un ataque de asma en niños"),
    ("es", "24 HORAS EN UNA MANSION ABANDONADA!! SALE MAL"),
    ("es", "Explicación completa de redes neuronales con Python y PyTorch"),
    ("es", "Los mejores memes de gatos divertidos compilación 2026"),
    ("es", "Cambio de aceite del coche guía rápida para principiantes"),
    ("es", "Mi reacción épica jugando Minecraft con amigos en directo"),
    ("it", "Tutorial di Rust e ESP32 passo dopo passo"),
    ("it", "Primo soccorso per un attacco d'asma improvviso"),
    ("it", "Come riparare una perdita d'acqua sotto il lavandino"),
    ("it", "24 ORE DENTRO UN BUNKER SEGRETO!! FINISCE MALE"),
    ("it", "Introduzione al machine learning e algoritmi in Python"),
    ("it", "Sintomi di una reazione allergica grave e cosa fare subito"),
    ("it", "I momenti più divertenti della settimana gameplay epico"),
]


class EncoderWrapper(torch.nn.Module):
    def __init__(self, model: MarianMTModel):
        super().__init__()
        self.encoder = model.get_encoder()

    def forward(self, input_ids: torch.Tensor, attention_mask: torch.Tensor) -> torch.Tensor:
        out = self.encoder(input_ids=input_ids, attention_mask=attention_mask)
        return out.last_hidden_state


class DecoderInitWrapper(torch.nn.Module):
    def __init__(self, model: MarianMTModel):
        super().__init__()
        self.model = model

    def forward(
        self,
        input_ids: torch.Tensor,
        encoder_hidden_states: torch.Tensor,
        encoder_attention_mask: torch.Tensor,
    ):
        out = self.model(
            encoder_outputs=(encoder_hidden_states,),
            attention_mask=encoder_attention_mask,
            decoder_input_ids=input_ids,
            use_cache=True,
        )
        pkv = out.past_key_values
        outputs = [out.logits]
        num_layers = len(pkv.self_attention_cache)
        for i in range(num_layers):
            outputs.append(pkv.self_attention_cache.layers[i].keys)
            outputs.append(pkv.self_attention_cache.layers[i].values)
            outputs.append(pkv.cross_attention_cache.layers[i].keys)
            outputs.append(pkv.cross_attention_cache.layers[i].values)
        return tuple(outputs)


class DecoderWithPastWrapper(torch.nn.Module):
    def __init__(self, model: MarianMTModel, num_layers: int):
        super().__init__()
        self.model = model
        self.num_layers = num_layers
        self.d_model = model.config.d_model

    def forward(
        self,
        input_ids: torch.Tensor,
        encoder_attention_mask: torch.Tensor,
        *past_flat: torch.Tensor,
    ):
        self_cache = DynamicCache()
        cross_cache = DynamicCache()
        for i in range(self.num_layers):
            self_cache.update(past_flat[4 * i], past_flat[4 * i + 1], i)
            cross_cache.update(past_flat[4 * i + 2], past_flat[4 * i + 3], i)
        pkv = EncoderDecoderCache(self_cache, cross_cache)
        dummy_enc = torch.zeros(
            (input_ids.shape[0], encoder_attention_mask.shape[1], self.d_model),
            dtype=past_flat[0].dtype,
            device=input_ids.device,
        )
        out = self.model(
            encoder_outputs=(dummy_enc,),
            attention_mask=encoder_attention_mask,
            decoder_input_ids=input_ids,
            past_key_values=pkv,
            use_cache=True,
        )
        npkv = out.past_key_values
        outputs = [out.logits]
        for i in range(self.num_layers):
            outputs.append(npkv.self_attention_cache.layers[i].keys)
            outputs.append(npkv.self_attention_cache.layers[i].values)
        return tuple(outputs)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_source_spm(spm_path: Path, vocab: Dict[str, int], unk_id: int, eos_id: int, pad_id: int) -> Dict:
    """Extract pure-Rust Unigram Viterbi metadata directly from `source.spm` + `vocab.json`."""
    from sentencepiece import sentencepiece_model_pb2 as sp_pb2  # type: ignore

    proto = sp_pb2.ModelProto()
    proto.ParseFromString(spm_path.read_bytes())

    norm_spec = proto.normalizer_spec
    pieces = []
    # piece_type enum in sentencepiece_model_pb2:
    # NORMAL=1, UNKNOWN=2, CONTROL=3, USER_DEFINED=4, UNUSED=5, BYTE=6
    for sp in proto.pieces:
        marian_id = vocab.get(sp.piece, unk_id)
        pieces.append(
            {
                "piece": sp.piece,
                "score": float(sp.score),
                "id": int(marian_id),
                "piece_type": int(sp.type),
            }
        )

    return {
        "add_dummy_prefix": bool(norm_spec.add_dummy_prefix),
        "remove_extra_whitespaces": bool(norm_spec.remove_extra_whitespaces),
        "escape_whitespaces": bool(norm_spec.escape_whitespaces),
        "treat_whitespace_as_suffix": bool(proto.trainer_spec.treat_whitespace_as_suffix),
        "unk_id": int(unk_id),
        "eos_id": int(eos_id),
        "pad_id": int(pad_id),
        "pieces": pieces,
    }


def ort_greedy_decode(
    pair_dir: Path,
    opus_cfg: Dict,
    source_ids: List[int],
) -> Tuple[List[int], str]:
    enc_sess = ort.InferenceSession(str(pair_dir / "encoder_model.onnx"), providers=["CPUExecutionProvider"])
    dec_sess = ort.InferenceSession(str(pair_dir / "decoder_model.onnx"), providers=["CPUExecutionProvider"])
    dec_past_sess = ort.InferenceSession(
        str(pair_dir / "decoder_with_past_model.onnx"), providers=["CPUExecutionProvider"]
    )
    target_vocab: Dict[str, str] = json.loads((pair_dir / "target_vocab.json").read_text(encoding="utf-8"))

    ids_np = np.array([source_ids], dtype=np.int64)
    mask_np = np.ones_like(ids_np, dtype=np.int64)
    enc_hidden = enc_sess.run(None, {"input_ids": ids_np, "attention_mask": mask_np})[0]

    dec_start = int(opus_cfg["decoder_start_token_id"])
    eos_id = int(opus_cfg["eos_token_id"])
    pad_id = int(opus_cfg["pad_token_id"])
    num_layers = int(opus_cfg["num_layers"])
    max_new = min(int(opus_cfg["max_new_tokens"]), (len(source_ids) * 3 // 2) + 16)

    dec_in = np.array([[dec_start]], dtype=np.int64)
    first_outs = dec_sess.run(
        None,
        {
            "input_ids": dec_in,
            "encoder_hidden_states": enc_hidden,
            "encoder_attention_mask": mask_np,
        },
    )
    logits = first_outs[0]
    next_tok = int(np.argmax(logits[0, -1, :]))

    # Track decoder self-attn KV and constant encoder cross-attn KV
    self_k = [first_outs[1 + 4 * i] for i in range(num_layers)]
    self_v = [first_outs[1 + 4 * i + 1] for i in range(num_layers)]
    enc_k = [first_outs[1 + 4 * i + 2] for i in range(num_layers)]
    enc_v = [first_outs[1 + 4 * i + 3] for i in range(num_layers)]

    generated: List[int] = [next_tok]
    for _ in range(max_new - 1):
        if next_tok == eos_id:
            break
        feed = {
            "input_ids": np.array([[next_tok]], dtype=np.int64),
            "encoder_attention_mask": mask_np,
        }
        for i in range(num_layers):
            feed[f"past_key_values.{i}.decoder.key"] = self_k[i]
            feed[f"past_key_values.{i}.decoder.value"] = self_v[i]
            feed[f"past_key_values.{i}.encoder.key"] = enc_k[i]
            feed[f"past_key_values.{i}.encoder.value"] = enc_v[i]
        step_outs = dec_past_sess.run(None, feed)
        logits = step_outs[0]
        next_tok = int(np.argmax(logits[0, -1, :]))
        generated.append(next_tok)
        for i in range(num_layers):
            self_k[i] = step_outs[1 + 2 * i]
            self_v[i] = step_outs[1 + 2 * i + 1]

        # Repetition guard (6 consecutive identical non-space tokens)
        if len(generated) >= 6 and len(set(generated[-6:])) == 1:
            piece = target_vocab.get(str(next_tok), "")
            if piece.replace("\u2581", "").strip():
                break

    pieces = []
    for tid in generated:
        if tid == eos_id:
            break
        if tid in (pad_id, dec_start):
            continue
        pieces.append(target_vocab.get(str(tid), ""))
    text = " ".join("".join(pieces).replace("\u2581", " ").split())
    return generated, text


def export_pair(pair_name: str, src_lang: str, model_id: str, out_root: Path) -> Tuple[Dict, List[Dict]]:
    print(f"\n=== Exporting {pair_name} ({model_id}) ===")
    out_dir = out_root / pair_name
    out_dir.mkdir(parents=True, exist_ok=True)

    tokenizer = MarianTokenizer.from_pretrained(model_id)
    # Official Helsinki-NLP Opus-MT checkpoints on HF use legacy pre-1.6 pytorch_model.bin
    # (no safetensors on main). Temporarily allow weights_only=False just for this load.
    orig_torch_load = torch.load

    def _legacy_load(*args, **kwargs):
        kwargs["weights_only"] = False
        return orig_torch_load(*args, **kwargs)

    torch.load = _legacy_load
    try:
        model = MarianMTModel.from_pretrained(model_id, attn_implementation="eager").eval()
    finally:
        torch.load = orig_torch_load

    cfg = model.config
    num_layers = int(cfg.decoder_layers)
    decoder_start_token_id = int(cfg.decoder_start_token_id)
    eos_token_id = int(cfg.eos_token_id)
    pad_token_id = int(cfg.pad_token_id)
    unk_token_id = int(tokenizer.unk_token_id if tokenizer.unk_token_id is not None else 1)
    vocab_size = int(cfg.vocab_size)
    print(
        f"Config: layers={num_layers}, d_model={cfg.d_model}, vocab={vocab_size}, "
        f"dec_start={decoder_start_token_id}, eos={eos_token_id}, pad={pad_token_id}, unk={unk_token_id}"
    )

    with tempfile.TemporaryDirectory(prefix=f"opus_{pair_name}_") as tmp:
        tmp_dir = Path(tmp)
        enc_fp32 = tmp_dir / "encoder_model.onnx"
        dec_fp32 = tmp_dir / "decoder_model.onnx"
        decp_fp32 = tmp_dir / "decoder_with_past_model.onnx"

        dummy_src = tokenizer("Hola mundo como estas hoy", return_tensors="pt")
        dummy_ids = dummy_src["input_ids"]
        dummy_mask = dummy_src["attention_mask"]

        enc_wrap = EncoderWrapper(model).eval()
        dec_init_wrap = DecoderInitWrapper(model).eval()
        dec_past_wrap = DecoderWithPastWrapper(model, num_layers).eval()

        with torch.no_grad():
            enc_hidden = enc_wrap(dummy_ids, dummy_mask)
            dec_in = torch.tensor([[decoder_start_token_id]], dtype=torch.long)
            dec_init_outs = dec_init_wrap(dec_in, enc_hidden, dummy_mask)

            print("  Exporting encoder_model.onnx (FP32)...")
            torch.onnx.export(
                enc_wrap,
                (dummy_ids, dummy_mask),
                str(enc_fp32),
                dynamo=False,
                opset_version=17,
                input_names=["input_ids", "attention_mask"],
                output_names=["last_hidden_state"],
                dynamic_axes={
                    "input_ids": {0: "batch", 1: "src_len"},
                    "attention_mask": {0: "batch", 1: "src_len"},
                    "last_hidden_state": {0: "batch", 1: "src_len"},
                },
                do_constant_folding=True,
            )

            dec_out_names = ["logits"]
            dec_dyn = {
                "input_ids": {0: "batch", 1: "dec_len"},
                "encoder_hidden_states": {0: "batch", 1: "src_len"},
                "encoder_attention_mask": {0: "batch", 1: "src_len"},
                "logits": {0: "batch", 1: "dec_len"},
            }
            for i in range(num_layers):
                for name, axis2 in [
                    (f"present.{i}.decoder.key", "dec_len"),
                    (f"present.{i}.decoder.value", "dec_len"),
                    (f"present.{i}.encoder.key", "src_len"),
                    (f"present.{i}.encoder.value", "src_len"),
                ]:
                    dec_out_names.append(name)
                    dec_dyn[name] = {0: "batch", 2: axis2}

            print("  Exporting decoder_model.onnx (FP32)...")
            torch.onnx.export(
                dec_init_wrap,
                (dec_in, enc_hidden, dummy_mask),
                str(dec_fp32),
                dynamo=False,
                opset_version=17,
                input_names=["input_ids", "encoder_hidden_states", "encoder_attention_mask"],
                output_names=dec_out_names,
                dynamic_axes=dec_dyn,
                do_constant_folding=True,
            )

            decp_in_names = ["input_ids", "encoder_attention_mask"]
            decp_out_names = ["logits"]
            decp_dyn = {
                "input_ids": {0: "batch", 1: "dec_len"},
                "encoder_attention_mask": {0: "batch", 1: "src_len"},
                "logits": {0: "batch", 1: "dec_len"},
            }
            for i in range(num_layers):
                for kind, axis2 in [
                    ("decoder.key", "past_len"),
                    ("decoder.value", "past_len"),
                    ("encoder.key", "src_len"),
                    ("encoder.value", "src_len"),
                ]:
                    n = f"past_key_values.{i}.{kind}"
                    decp_in_names.append(n)
                    decp_dyn[n] = {0: "batch", 2: axis2}
                for kind in ("decoder.key", "decoder.value"):
                    n = f"present.{i}.{kind}"
                    decp_out_names.append(n)
                    decp_dyn[n] = {0: "batch", 2: "new_len"}

            print("  Exporting decoder_with_past_model.onnx (FP32)...")
            torch.onnx.export(
                dec_past_wrap,
                (dec_in, dummy_mask, *dec_init_outs[1:]),
                str(decp_fp32),
                dynamo=False,
                opset_version=17,
                input_names=decp_in_names,
                output_names=decp_out_names,
                dynamic_axes=decp_dyn,
                do_constant_folding=True,
            )

        for fname, src_fp32 in [
            ("encoder_model.onnx", enc_fp32),
            ("decoder_model.onnx", dec_fp32),
            ("decoder_with_past_model.onnx", decp_fp32),
        ]:
            dst_q = out_dir / fname
            print(f"  Quantizing {fname} -> QUInt8 (MatMul)...")
            # Run shape inference? Skip strict pre-processing errors on dynamic KV cache graphs.
            quantize_dynamic(
                model_input=str(src_fp32),
                model_output=str(dst_q),
                op_types_to_quantize=["MatMul"],
                weight_type=QuantType.QUInt8,
            )
            onnx.checker.check_model(str(dst_q))
            fp32_mb = src_fp32.stat().st_size / (1024 * 1024)
            q_mb = dst_q.stat().st_size / (1024 * 1024)
            print(f"    {fname}: {fp32_mb:.1f} MB FP32 -> {q_mb:.1f} MB QUInt8")

    # Extract source_unigram.json & target_vocab.json directly from HF cache files
    from huggingface_hub import hf_hub_download

    spm_path = Path(hf_hub_download(model_id, "source.spm"))
    vocab_path = Path(hf_hub_download(model_id, "vocab.json"))
    vocab: Dict[str, int] = json.loads(vocab_path.read_text(encoding="utf-8"))

    unigram_data = parse_source_spm(spm_path, vocab, unk_token_id, eos_token_id, pad_token_id)
    (out_dir / "source_unigram.json").write_text(
        json.dumps(unigram_data, ensure_ascii=False), encoding="utf-8"
    )

    id_to_piece = {str(v): k for k, v in vocab.items()}
    (out_dir / "target_vocab.json").write_text(
        json.dumps(id_to_piece, ensure_ascii=False), encoding="utf-8"
    )

    opus_cfg = {
        "model_name": model_id,
        "decoder_start_token_id": decoder_start_token_id,
        "eos_token_id": eos_token_id,
        "pad_token_id": pad_token_id,
        "unk_token_id": unk_token_id,
        "vocab_size": vocab_size,
        "max_source_tokens": 512,
        "max_new_tokens": 128,
        "quantized": True,
        "num_layers": num_layers,
        "sha256": {
            fn: sha256_file(out_dir / fn)
            for fn in [
                "encoder_model.onnx",
                "decoder_model.onnx",
                "decoder_with_past_model.onnx",
                "source_unigram.json",
                "target_vocab.json",
            ]
        },
    }
    (out_dir / "opus_config.json").write_text(
        json.dumps(opus_cfg, indent=2), encoding="utf-8"
    )

    # Verify against PyTorch MarianMTModel.generate(..., do_sample=False, num_beams=1)
    parity_cases: List[Dict] = []
    for lang, text in PARITY_SNIPPETS:
        if lang != src_lang:
            continue
        enc = tokenizer(text, return_tensors="pt")
        src_ids = enc["input_ids"][0].tolist()
        with torch.no_grad():
            gen = model.generate(
                **enc,
                do_sample=False,
                num_beams=1,
                max_new_tokens=min(128, (len(src_ids) * 3 // 2) + 16),
            )
        pt_text = tokenizer.decode(gen[0], skip_special_tokens=True).strip()
        _, ort_text = ort_greedy_decode(out_dir, opus_cfg, src_ids)
        print(f"  [{lang}] {text!r}")
        print(f"       PyTorch: {pt_text!r}")
        print(f"       ORT q8 : {ort_text!r}")
        parity_cases.append(
            {
                "source_lang": lang,
                "raw_text": text,
                "expected_source_ids": src_ids,
                "expected_translation": pt_text,
                "expected_onnx_translation": ort_text,
            }
        )

    return opus_cfg, parity_cases


def maybe_pack_assets(no_pack: bool) -> None:
    if no_pack:
        return
    repo_root = PIPELINE_ROOT.parent
    pack_script = repo_root / "scripts" / "pack_assets.ps1"
    if not pack_script.is_file():
        return
    print("\nUpdating cloud asset backup via pack_assets.ps1 (pass --no-pack to skip)...", flush=True)
    try:
        res = subprocess.run(
            ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(pack_script)],
            check=False,
        )
        if res.returncode != 0:
            print(f"WARNING: pack_assets.ps1 exited with code {res.returncode} (non-fatal).", file=sys.stderr)
    except Exception as exc:
        print(f"WARNING: Could not invoke pack_assets.ps1 (non-fatal): {exc}", file=sys.stderr)


def main() -> None:
    ap = argparse.ArgumentParser(description="Export and quantize Helsinki-NLP Opus-MT models for catguard_core.")
    ap.add_argument("--no-pack", action="store_true", help="Skip automatic pack_assets.ps1 cloud backup hook.")
    args = ap.parse_args()
    os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")
    all_cases: List[Dict] = []
    for pair_name, src_lang, model_id in PAIRS:
        _, cases = export_pair(pair_name, src_lang, model_id, DEFAULT_OUT_ROOT)
        all_cases.extend(cases)

    DEFAULT_PARITY_PATH.parent.mkdir(parents=True, exist_ok=True)
    DEFAULT_PARITY_PATH.write_text(
        json.dumps(
            {
                "schema_version": "1.0",
                "cases": all_cases,
            },
            ensure_ascii=False,
            indent=2,
        ),
        encoding="utf-8",
    )
    print(f"\nWrote {len(all_cases)} parity cases to {DEFAULT_PARITY_PATH}")
    maybe_pack_assets(args.no_pack)


if __name__ == "__main__":
    main()

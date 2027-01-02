#!/usr/bin/env python3
"""Pre-render Desktop Guardian quote bank audio using Supertonic 3 ("James", M2.json).

Runs offline in an isolated Python venv (e.g. `models/supertonic3/.venv`).
Never modifies `productivity_cat_guard` or `catguard_pipeline`.

Model:
  supertone-oss-archive/supertonic-3 (full-precision ONNX, non-quantized)
  Pinned revision: aafc6e32416a594460b32413efc49d7fe4ce6d46
  Voice style: M2.json ("James")
  Language: "en", speed: 0.9, native 44.1 kHz mono
  License: BigScience OpenRAIL-M (see downloaded LICENSE file)

Codec:
  Ogg Vorbis (native 44.1 kHz mono, libvorbis -q:a 5 / ~96 kbps VBR max, zero resampling).
  Chosen for pure-Rust offline decoding in `guard-gui.exe` via `rodio` + `symphonia`
  (no native libopus/cmake MSVC toolchain required) and native Android playback support.

Usage:
  models/supertonic3/.venv/Scripts/python.exe scripts/build_quote_audio.py --sample-only
  models/supertonic3/.venv/Scripts/python.exe scripts/build_quote_audio.py --total-step 16 --resume
  models/supertonic3/.venv/Scripts/python.exe scripts/build_quote_audio.py --verify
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
import time
from pathlib import Path
from typing import Dict, List, Optional, Tuple

import numpy as np
import soundfile as sf

REPO_ROOT = Path(__file__).resolve().parent.parent
CHALLENGES_JSON = REPO_ROOT / "challenges" / "challenges.json"
AUDIO_DIR = REPO_ROOT / "challenges" / "audio"
SAMPLES_DIR = AUDIO_DIR / "samples"
MANIFEST_PATH = REPO_ROOT / "challenges" / "audio_manifest.json"
DEFAULT_MODEL_DIR = REPO_ROOT / "models" / "supertonic3" / "weights"

MODEL_REPO = "supertone-oss-archive/supertonic-3"
MODEL_REVISION = "aafc6e32416a594460b32413efc49d7fe4ce6d46"
VOICE_NAME = "M2"
VOICE_LABEL = "James (M2.json)"
LANG = "en"
SPEED = 0.9
SAMPLE_RATE = 44100
VORBIS_QUALITY = "5"
TARGET_LUFS = -16.0
TARGET_TP = -1.0


def file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def ensure_ffmpeg() -> str:
    ff = shutil.which("ffmpeg")
    if not ff:
        raise RuntimeError("ffmpeg not found on PATH; required for EBU R128 loudnorm + Ogg Vorbis encoding.")
    return ff


def ensure_model_weights(model_dir: Path) -> Path:
    required = [
        model_dir / "onnx" / "duration_predictor.onnx",
        model_dir / "onnx" / "text_encoder.onnx",
        model_dir / "onnx" / "vector_estimator.onnx",
        model_dir / "onnx" / "vocoder.onnx",
        model_dir / "onnx" / "tts.json",
        model_dir / "onnx" / "unicode_indexer.json",
        model_dir / "voice_styles" / f"{VOICE_NAME}.json",
    ]
    if all(p.exists() for p in required):
        return model_dir

    from huggingface_hub import snapshot_download

    print(f"Downloading {MODEL_REPO} @ {MODEL_REVISION} -> {model_dir} ...")
    model_dir.mkdir(parents=True, exist_ok=True)
    snapshot_download(
        repo_id=MODEL_REPO,
        revision=MODEL_REVISION,
        local_dir=str(model_dir),
        allow_patterns=[
            "config.json",
            "LICENSE",
            "README.md",
            "onnx/*.onnx",
            "onnx/tts.json",
            "onnx/unicode_indexer.json",
            f"voice_styles/{VOICE_NAME}.json",
        ],
    )
    missing = [str(p) for p in required if not p.exists()]
    if missing:
        raise FileNotFoundError(f"Missing required Supertonic 3 files after download: {missing}")
    return model_dir


def wav_metrics(wav: np.ndarray, sr: int) -> Dict[str, float]:
    mono = np.asarray(wav, dtype=np.float32).reshape(-1)
    if mono.size == 0:
        return {"duration_s": 0.0, "peak_dbfs": -999.0, "rms_dbfs": -999.0, "has_nan": 1.0, "clipped": 0.0}
    has_nan = float(not np.all(np.isfinite(mono)))
    peak = float(np.max(np.abs(mono))) if np.all(np.isfinite(mono)) else 1.0
    rms = float(np.sqrt(np.mean(np.square(mono)))) if np.all(np.isfinite(mono)) else 0.0
    peak_dbfs = 20.0 * np.log10(max(peak, 1e-9))
    rms_dbfs = 20.0 * np.log10(max(rms, 1e-9))
    clipped = float(np.sum(np.abs(mono) >= 0.999))
    return {
        "duration_s": mono.size / float(sr),
        "peak_dbfs": peak_dbfs,
        "rms_dbfs": rms_dbfs,
        "has_nan": has_nan,
        "clipped": clipped,
    }


def encode_normalized_vorbis(ffmpeg: str, wav_in: Path, ogg_out: Path) -> None:
    """Two-step safe EBU R128 loudness normalization (-16 LUFS, -1 dBFS TP) -> Ogg Vorbis 44.1 kHz mono."""
    ogg_out.parent.mkdir(parents=True, exist_ok=True)
    tmp_out = ogg_out.with_suffix(".ogg.tmp")
    cmd = [
        ffmpeg,
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        str(wav_in),
        "-af",
        f"loudnorm=I={TARGET_LUFS}:TP={TARGET_TP}:LRA=11",
        "-ar",
        str(SAMPLE_RATE),
        "-ac",
        "1",
        "-c:a",
        "libvorbis",
        "-q:a",
        VORBIS_QUALITY,
        "-f",
        "ogg",
        str(tmp_out),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        if tmp_out.exists():
            tmp_out.unlink()
        raise RuntimeError(f"ffmpeg failed for {ogg_out.name}: {res.stderr.strip()}")
    tmp_out.replace(ogg_out)


def check_ogg_metrics(ogg_path: Path) -> Dict[str, float]:
    data, sr = sf.read(str(ogg_path), dtype="float32", always_2d=False)
    m = wav_metrics(data, sr)
    m["sample_rate"] = float(sr)
    m["bytes"] = float(ogg_path.stat().st_size)
    return m


def pick_sample_quotes(quotes: List[dict]) -> List[dict]:
    picks: List[dict] = []
    # 1 Bible, 1 Meditations (stoic), 1 Dostoevsky — prefer medium length (~24-34 words)
    for cat in ("bible", "stoic", "dostoevsky"):
        candidates = [q for q in quotes if q["category"] == cat]
        medium = [q for q in candidates if 22 <= q["word_count"] <= 35]
        pool = medium if medium else candidates
        if pool:
            picks.append(pool[0])
    return picks


def load_tts(model_dir: Path, intra_op_threads: int = 2):
    from supertonic import TTS

    ensure_model_weights(model_dir)
    tts = TTS(
        model="supertonic-3",
        model_dir=model_dir,
        auto_download=False,
        intra_op_num_threads=intra_op_threads,
        inter_op_num_threads=1,
    )
    style = tts.get_voice_style(voice_name=VOICE_NAME)
    return tts, style


def synthesize_one(tts, style, text: str, total_step: int, tmp_wav: Path) -> Tuple[float, Dict[str, float]]:
    t0 = time.perf_counter()
    wav, _dur = tts.synthesize(
        text=text,
        voice_style=style,
        total_steps=total_step,
        speed=SPEED,
        lang=LANG,
    )
    elapsed = time.perf_counter() - t0
    mono = np.asarray(wav, dtype=np.float32).reshape(-1)
    # Trim excessive silence only if completely silent tail > 0.3s? Keep model padding cleanly,
    # just ensure 1D float32 at native 44.1 kHz.
    raw_m = wav_metrics(mono, SAMPLE_RATE)
    sf.write(str(tmp_wav), mono, SAMPLE_RATE, subtype="FLOAT")
    return elapsed, raw_m


def run_samples(quotes: List[dict], model_dir: Path, ffmpeg: str) -> int:
    samples = pick_sample_quotes(quotes)
    if not samples:
        print("No sample quotes found!", file=sys.stderr)
        return 1
    SAMPLES_DIR.mkdir(parents=True, exist_ok=True)
    tts, style = load_tts(model_dir)
    print(f"\n=== Supertonic 3 A/B Sample Generation (Voice: {VOICE_LABEL}, speed={SPEED}, lang={LANG}) ===")
    with tempfile.TemporaryDirectory() as td:
        tmp_wav = Path(td) / "raw.wav"
        for q in samples:
            print(f"\n[{q['category']}] {q['id']} — {q['author']} ({q['reference']}, {q['word_count']}w)")
            print(f"  Text: {q['text']}")
            for step in (10, 12, 16):
                out_ogg = SAMPLES_DIR / f"{q['id']}_step{step}.ogg"
                out_wav = SAMPLES_DIR / f"{q['id']}_step{step}.wav"
                elapsed, raw_m = synthesize_one(tts, style, q["text"], step, tmp_wav)
                shutil.copy2(tmp_wav, out_wav)
                encode_normalized_vorbis(ffmpeg, tmp_wav, out_ogg)
                ogg_m = check_ogg_metrics(out_ogg)
                rtf = elapsed / max(ogg_m["duration_s"], 1e-6)
                print(
                    f"  step={step:2d} | synth={elapsed:5.2f}s (RTF={rtf:.2f}) "
                    f"| dur={ogg_m['duration_s']:5.2f}s | ogg={ogg_m['bytes']/1024:5.1f} KB "
                    f"| raw_peak={raw_m['peak_dbfs']:+5.1f} dBFS | ogg_peak={ogg_m['peak_dbfs']:+5.1f} dBFS "
                    f"| ogg_rms={ogg_m['rms_dbfs']:+5.1f} dBFS | nan={int(raw_m['has_nan'])} | clip={int(ogg_m['clipped'])}"
                )
    print(f"\nSamples saved to: {SAMPLES_DIR}")
    return 0


def load_existing_manifest(path: Path) -> Dict[str, dict]:
    if not path.exists():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data.get("clips", {})
    except Exception:
        return {}


def save_manifest(
    path: Path,
    clips: Dict[str, dict],
    total_step: int,
    total_quotes: int,
) -> None:
    total_bytes = sum(int(c["bytes"]) for c in clips.values())
    total_dur = sum(float(c["duration_s"]) for c in clips.values())
    manifest = {
        "schema_version": 1,
        "codec": "ogg_vorbis",
        "container": "ogg",
        "sample_rate_hz": SAMPLE_RATE,
        "channels": 1,
        "vorbis_quality": f"q{VORBIS_QUALITY}",
        "loudness_target_lufs": TARGET_LUFS,
        "true_peak_dbfs": TARGET_TP,
        "model": MODEL_REPO,
        "model_revision": MODEL_REVISION,
        "model_license": "BigScience OpenRAIL-M",
        "voice": VOICE_LABEL,
        "voice_style_id": VOICE_NAME,
        "lang": LANG,
        "speed": SPEED,
        "total_step": total_step,
        "total_quotes_in_bank": total_quotes,
        "rendered_clips": len(clips),
        "total_bytes": total_bytes,
        "total_duration_s": round(total_dur, 2),
        "clips": dict(sorted(clips.items())),
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(manifest, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")
    tmp.replace(path)


_WORKER_TTS = None
_WORKER_STYLE = None
_WORKER_FFMPEG = None
_WORKER_STEP = None


def _init_worker(model_dir_str: str, ffmpeg_path: str, total_step: int, intra_op: int) -> None:
    global _WORKER_TTS, _WORKER_STYLE, _WORKER_FFMPEG, _WORKER_STEP
    _WORKER_TTS, _WORKER_STYLE = load_tts(Path(model_dir_str), intra_op_threads=intra_op)
    _WORKER_FFMPEG = ffmpeg_path
    _WORKER_STEP = total_step


def _render_worker_item(q: dict) -> Tuple[str, dict, float]:
    qid = q["id"]
    out_ogg = REPO_ROOT / "challenges" / q["audio_file"]
    with tempfile.TemporaryDirectory() as td:
        tmp_wav = Path(td) / "raw.wav"
        elapsed, raw_m = synthesize_one(_WORKER_TTS, _WORKER_STYLE, q["text"], _WORKER_STEP, tmp_wav)
        if raw_m["has_nan"] > 0 or raw_m["duration_s"] <= 0.5:
            raise RuntimeError(f"{qid}: invalid synthesized waveform {raw_m}")
        encode_normalized_vorbis(_WORKER_FFMPEG, tmp_wav, out_ogg)
    ogg_m = check_ogg_metrics(out_ogg)
    if ogg_m["duration_s"] <= 0.5 or ogg_m["rms_dbfs"] < -60.0:
        raise RuntimeError(f"{qid}: invalid encoded Ogg Vorbis output {ogg_m}")
    digest = file_sha256(out_ogg)
    entry = {
        "file": q["audio_file"],
        "sha256": digest,
        "bytes": int(ogg_m["bytes"]),
        "duration_s": round(float(ogg_m["duration_s"]), 3),
        "sample_rate_hz": int(ogg_m["sample_rate"]),
        "peak_dbfs": round(float(ogg_m["peak_dbfs"]), 2),
        "rms_dbfs": round(float(ogg_m["rms_dbfs"]), 2),
        "text_sha256": q["text_sha256"],
        "codec": "ogg_vorbis",
        "voice_style_id": VOICE_NAME,
        "speed": SPEED,
        "total_step": _WORKER_STEP,
    }
    return qid, entry, elapsed


def _cleanup_stale_ogg(clips: Dict[str, dict]) -> int:
    """Removes stale `challenges/audio/*.ogg` files not referenced by `clips` (keeps `samples/`)."""
    keep = {
        (REPO_ROOT / "challenges" / c["file"]).resolve()
        for c in clips.values()
        if c.get("file")
    }
    removed = 0
    for p in AUDIO_DIR.glob("*.ogg"):
        if p.resolve() not in keep:
            try:
                p.unlink()
                removed += 1
            except OSError:
                pass
    return removed


def run_batch(
    quotes: List[dict],
    model_dir: Path,
    ffmpeg: str,
    total_step: int,
    limit: Optional[int],
    resume: bool,
    workers: int = 1,
    intra_op: int = 2,
) -> int:
    AUDIO_DIR.mkdir(parents=True, exist_ok=True)
    existing = load_existing_manifest(MANIFEST_PATH) if resume else {}
    targets = quotes[:limit] if limit else quotes
    clips: Dict[str, dict] = {}

    # Index verified existing clips by (text_sha256, voice, speed, total_step, codec)
    # so renamed quote IDs still reuse already-rendered Ogg Vorbis files instantly.
    reusable_by_key: Dict[Tuple[str, str, float, int, str], Tuple[Path, dict]] = {}
    if resume:
        for _old_id, prev in existing.items():
            rel = prev.get("file", "")
            src_path = REPO_ROOT / "challenges" / rel
            if not src_path.is_file():
                continue
            if prev.get("voice_style_id") != VOICE_NAME:
                continue
            if float(prev.get("speed", -1)) != SPEED:
                continue
            if int(prev.get("total_step", -1)) != total_step:
                continue
            if prev.get("codec") != "ogg_vorbis":
                continue
            key = (
                prev.get("text_sha256", ""),
                VOICE_NAME,
                SPEED,
                total_step,
                "ogg_vorbis",
            )
            if key[0] and key not in reusable_by_key:
                if file_sha256(src_path) == prev.get("sha256"):
                    reusable_by_key[key] = (src_path, prev)

    # First stage any reused files whose source path differs from destination so
    # ID swaps/shifts can never overwrite a source file before it is copied.
    todo: List[dict] = []
    reused_same = 0
    reused_copied = 0
    staged_copies: List[Tuple[str, dict, Path, dict]] = []
    for q in targets:
        qid = q["id"]
        out_ogg = REPO_ROOT / "challenges" / q["audio_file"]
        key = (q["text_sha256"], VOICE_NAME, SPEED, total_step, "ogg_vorbis")
        hit = reusable_by_key.get(key)
        if hit is not None:
            src_path, prev = hit
            if src_path.resolve() == out_ogg.resolve():
                entry = dict(prev)
                entry["file"] = q["audio_file"]
                clips[qid] = entry
                reused_same += 1
            else:
                staged_copies.append((qid, q, src_path, prev))
            continue
        todo.append(q)

    if staged_copies:
        with tempfile.TemporaryDirectory() as stage_dir:
            stage_root = Path(stage_dir)
            staged_paths: List[Tuple[str, dict, Path, dict]] = []
            for qid, q, src_path, prev in staged_copies:
                tmp_stage = stage_root / f"{qid}.ogg"
                shutil.copy2(src_path, tmp_stage)
                staged_paths.append((qid, q, tmp_stage, prev))
            for qid, q, tmp_stage, prev in staged_paths:
                out_ogg = REPO_ROOT / "challenges" / q["audio_file"]
                out_ogg.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(tmp_stage, out_ogg)
                entry = dict(prev)
                entry["file"] = q["audio_file"]
                clips[qid] = entry
                reused_copied += 1

    print(
        f"Batch render: total_targets={len(targets)}, reused_in_place={reused_same}, "
        f"reused_renamed={reused_copied}, to_render={len(todo)}, "
        f"total_step={total_step}, workers={workers}, intra_op={intra_op}",
        flush=True,
    )
    if not todo:
        save_manifest(MANIFEST_PATH, clips, total_step, len(quotes))
        removed = _cleanup_stale_ogg(clips) if limit is None else 0
        print(f"All target clips already up to date (cleaned {removed} stale .ogg file(s)).", flush=True)
        return 0

    ensure_model_weights(model_dir)
    t_start = time.perf_counter()

    if workers > 1:
        from concurrent.futures import ProcessPoolExecutor, as_completed

        with ProcessPoolExecutor(
            max_workers=workers,
            initializer=_init_worker,
            initargs=(str(model_dir), ffmpeg, total_step, intra_op),
        ) as ex:
            futs = [ex.submit(_render_worker_item, q) for q in todo]
            for idx, fut in enumerate(as_completed(futs), 1):
                qid, entry, elapsed = fut.result()
                clips[qid] = entry
                if idx == 1 or idx % 20 == 0 or idx == len(todo):
                    done_s = time.perf_counter() - t_start
                    avg = done_s / idx
                    eta = avg * (len(todo) - idx)
                    print(
                        f"  [{idx:3d}/{len(todo)}] {qid} | synth={elapsed:.2f}s "
                        f"| dur={entry['duration_s']:.2f}s | {entry['bytes']/1024:.1f} KB "
                        f"| peak={entry['peak_dbfs']:+.1f} dBFS | elapsed={done_s:.0f}s | ETA={eta:.0f}s",
                        flush=True,
                    )
                    save_manifest(MANIFEST_PATH, clips, total_step, len(quotes))
    else:
        _init_worker(str(model_dir), ffmpeg, total_step, intra_op)
        for idx, q in enumerate(todo, 1):
            qid, entry, elapsed = _render_worker_item(q)
            clips[qid] = entry
            if idx == 1 or idx % 20 == 0 or idx == len(todo):
                done_s = time.perf_counter() - t_start
                avg = done_s / idx
                eta = avg * (len(todo) - idx)
                print(
                    f"  [{idx:3d}/{len(todo)}] {qid} | synth={elapsed:.2f}s "
                    f"| dur={entry['duration_s']:.2f}s | {entry['bytes']/1024:.1f} KB "
                    f"| peak={entry['peak_dbfs']:+.1f} dBFS | elapsed={done_s:.0f}s | ETA={eta:.0f}s",
                    flush=True,
                )
                save_manifest(MANIFEST_PATH, clips, total_step, len(quotes))

    save_manifest(MANIFEST_PATH, clips, total_step, len(quotes))
    removed = _cleanup_stale_ogg(clips) if limit is None else 0
    total_mb = sum(int(c["bytes"]) for c in clips.values()) / (1024 * 1024)
    total_min = sum(float(c["duration_s"]) for c in clips.values()) / 60.0
    print(
        f"\nDone! Rendered={len(clips)}/{len(quotes)}, reused={reused_same + reused_copied}, "
        f"new={len(todo)}, cleaned_stale={removed}, size={total_mb:.2f} MB, audio_duration={total_min:.1f} min",
        flush=True,
    )
    print(f"Manifest: {MANIFEST_PATH}", flush=True)
    return 0


def run_verify(quotes: List[dict]) -> int:
    if not MANIFEST_PATH.exists():
        print(f"Missing manifest: {MANIFEST_PATH}", file=sys.stderr)
        return 1
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    clips = manifest.get("clips", {})
    errors: List[str] = []
    total_bytes = 0
    total_dur = 0.0

    for idx, q in enumerate(quotes, 1):
        qid = q["id"]
        c = clips.get(qid)
        if not c:
            errors.append(f"{qid}: missing from audio_manifest.json")
            continue
        if c.get("text_sha256") != q["text_sha256"]:
            errors.append(f"{qid}: text_sha256 mismatch vs challenges.json")
            continue
        ogg_path = REPO_ROOT / "challenges" / c["file"]
        if not ogg_path.exists():
            errors.append(f"{qid}: audio file missing: {ogg_path}")
            continue
        actual_sha = file_sha256(ogg_path)
        if actual_sha != c.get("sha256"):
            errors.append(f"{qid}: SHA-256 mismatch")
            continue
        try:
            m = check_ogg_metrics(ogg_path)
        except Exception as e:
            errors.append(f"{qid}: decode failed: {e}")
            continue
        if m["duration_s"] <= 0.5:
            errors.append(f"{qid}: duration <= 0.5s ({m['duration_s']:.2f}s)")
        if m["has_nan"] > 0:
            errors.append(f"{qid}: NaN/Inf samples")
        if m["rms_dbfs"] < -60.0:
            errors.append(f"{qid}: silent clip (rms={m['rms_dbfs']:.1f} dBFS)")
        if int(m["sample_rate"]) != SAMPLE_RATE:
            errors.append(f"{qid}: sample_rate {m['sample_rate']} != {SAMPLE_RATE}")
        total_bytes += int(m["bytes"])
        total_dur += float(m["duration_s"])

    if errors:
        print(f"VERIFY FAILED ({len(errors)} error(s)):", file=sys.stderr)
        for e in errors[:30]:
            print(f"  - {e}", file=sys.stderr)
        return 1

    print(
        f"VERIFY PASSED: {len(quotes)}/{len(quotes)} Ogg Vorbis clips verified "
        f"(SHA-256, decode, >0.5s, 44.1 kHz mono, non-silent). "
        f"Total size={total_bytes/(1024*1024):.2f} MB, duration={total_dur/60.0:.1f} min, "
        f"total_step={manifest.get('total_step')}, voice={manifest.get('voice')}."
    )
    return 0


def maybe_pack_assets(no_pack: bool) -> None:
    if no_pack:
        return
    pack_script = REPO_ROOT / "scripts" / "pack_assets.ps1"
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


def main() -> int:
    ap = argparse.ArgumentParser(description="Pre-render quote bank audio with Supertonic 3 (James / M2.json).")
    ap.add_argument("--sample-only", action="store_true", help="Generate 3 A/B sample clips at total_step 10, 12, 16.")
    ap.add_argument("--total-step", type=int, default=16, help="Supertonic 3 diffusion steps (default: 16).")
    ap.add_argument("--workers", type=int, default=1, help="Parallel worker processes (default: 1).")
    ap.add_argument("--intra-op-threads", type=int, default=2, help="ORT intra-op threads per worker (default: 2).")
    ap.add_argument("--limit", type=int, default=None, help="Limit batch rendering to first N quotes (smoke test).")
    ap.add_argument("--resume", action="store_true", help="Skip already-rendered clips matching hash + settings.")
    ap.add_argument("--verify", action="store_true", help="Verify all clips exist, decode, >0.5s, SHA-256 match.")
    ap.add_argument("--no-pack", action="store_true", help="Skip automatic pack_assets.ps1 cloud backup hook.")
    ap.add_argument("--model-dir", type=Path, default=DEFAULT_MODEL_DIR, help="Local directory for pinned model weights.")
    args = ap.parse_args()

    bank = json.loads(CHALLENGES_JSON.read_text(encoding="utf-8"))
    quotes = bank["quotes"]

    if args.verify:
        return run_verify(quotes)

    ffmpeg = ensure_ffmpeg()
    if args.sample_only:
        return run_samples(quotes, args.model_dir, ffmpeg)
    rc = run_batch(quotes, args.model_dir, ffmpeg, args.total_step, args.limit, args.resume, args.workers, args.intra_op_threads)
    if rc == 0 and args.limit is None:
        maybe_pack_assets(args.no_pack)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())

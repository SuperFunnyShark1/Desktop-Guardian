#!/usr/bin/env python3
"""Fetch and verify offline STT models for Desktop Guardian (`guard-gui.exe`).

Models (verified upstream `k2-fsa/sherpa-onnx` release tag `asr-models`):
  1. Moonshine v2 English (quantized `.ort`, MIT License):
     `sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2`
     Contains: encoder_model.ort, decoder_model_merged.ort, tokens.txt, LICENSE
     Note: k2-fsa/sherpa-onnx packages the larger quantized English Moonshine v2
     model under `base-en-quantized-2026-02-27`.
  2. Silero VAD v5 (MIT License):
     `silero_vad_v5.onnx` (16 kHz, 512-sample / 32 ms frames)

Writes/verifies `challenges/stt_manifest.json` with exact SHA-256 hashes and byte
sizes. Downloads into gitignored `challenges/stt_models/`. Never touches
`productivity_cat_guard` or `catguard_pipeline`.

Usage:
  python scripts/fetch_stt_models.py
  python scripts/fetch_stt_models.py --verify
  python scripts/fetch_stt_models.py --dir path/to/stt_models --manifest path/to/stt_manifest.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path
from typing import Dict, List

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_MODELS_DIR = REPO_ROOT / "challenges" / "stt_models"
DEFAULT_MANIFEST_PATH = REPO_ROOT / "challenges" / "stt_manifest.json"

MOONSHINE_URL = (
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/"
    "sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2"
)
MOONSHINE_ID = "sherpa-onnx-moonshine-base-en-quantized-2026-02-27"
MOONSHINE_SUBDIR = "moonshine-v2-en"
MOONSHINE_REQUIRED_FILES = (
    "encoder_model.ort",
    "decoder_model_merged.ort",
    "tokens.txt",
    "LICENSE",
)

SILERO_URL = (
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/"
    "silero_vad_v5.onnx"
)
SILERO_FILENAME = "silero_vad_v5.onnx"


def file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def download_file(url: str, dest: Path) -> None:
    tmp = dest.with_suffix(dest.suffix + ".part")
    if tmp.exists():
        tmp.unlink()
    req = urllib.request.Request(
        url, headers={"User-Agent": "DesktopGuardianSttFetcher/1.0"}
    )
    print(f"Downloading {url} ...", flush=True)
    try:
        with urllib.request.urlopen(req, timeout=180) as resp, tmp.open("wb") as out:
            total = int(resp.headers.get("Content-Length") or 0)
            read = 0
            last_pct = -1
            while True:
                chunk = resp.read(1 << 19)
                if not chunk:
                    break
                out.write(chunk)
                read += len(chunk)
                if total > 0:
                    pct = int((read * 100) / total)
                    if pct >= last_pct + 20:
                        last_pct = pct
                        print(
                            f"  {pct:3d}% ({read / (1024*1024):.1f} / {total / (1024*1024):.1f} MB)",
                            flush=True,
                        )
        tmp.replace(dest)
    except Exception:
        if tmp.exists():
            tmp.unlink()
        raise


def verify_against_manifest(models_dir: Path, manifest_path: Path) -> int:
    if not manifest_path.exists():
        print(f"Manifest not found: {manifest_path}", file=sys.stderr)
        return 1
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    files = manifest.get("files", [])
    if not files:
        print("Manifest contains no files.", file=sys.stderr)
        return 1

    errors: List[str] = []
    total_bytes = 0
    for entry in files:
        rel = entry["path"]
        p = models_dir / rel
        if not p.is_file():
            errors.append(f"missing file: {p}")
            continue
        actual_size = p.stat().st_size
        if actual_size != int(entry["bytes"]):
            errors.append(
                f"{rel}: size mismatch (expected {entry['bytes']}, got {actual_size})"
            )
            continue
        actual_sha = file_sha256(p)
        if actual_sha.lower() != entry["sha256"].lower():
            errors.append(
                f"{rel}: SHA-256 mismatch (expected {entry['sha256']}, got {actual_sha})"
            )
            continue
        total_bytes += actual_size
        print(f"  OK  {rel} ({actual_size / (1024*1024):.2f} MB) sha256={actual_sha[:16]}...")

    if errors:
        print(f"\nVERIFY FAILED ({len(errors)} error(s)):", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1

    print(
        f"\nVERIFY PASSED: {len(files)}/{len(files)} STT model files verified "
        f"({total_bytes / (1024*1024):.2f} MB total)."
    )
    return 0


def fetch_models(models_dir: Path, manifest_path: Path) -> int:
    models_dir.mkdir(parents=True, exist_ok=True)
    moonshine_dir = models_dir / MOONSHINE_SUBDIR
    silero_dst = models_dir / SILERO_FILENAME

    # If manifest already exists and everything verifies cleanly, skip download.
    if manifest_path.exists():
        print("Existing stt_manifest.json found; verifying local files...")
        if verify_against_manifest(models_dir, manifest_path) == 0:
            print("All STT models are already present and verified.")
            return 0
        print("Re-fetching missing or mismatched STT model files...")

    with tempfile.TemporaryDirectory() as td:
        tmp_dir = Path(td)

        # 1. Moonshine v2 English quantized archive
        need_moonshine = not all(
            (moonshine_dir / fn).is_file() for fn in MOONSHINE_REQUIRED_FILES
        )
        if need_moonshine:
            archive_path = tmp_dir / f"{MOONSHINE_ID}.tar.bz2"
            download_file(MOONSHINE_URL, archive_path)
            print(f"Extracting {archive_path.name} ...", flush=True)
            moonshine_dir.mkdir(parents=True, exist_ok=True)
            with tarfile.open(archive_path, mode="r:bz2") as tf:
                found: Dict[str, tarfile.TarInfo] = {}
                for member in tf.getmembers():
                    if not member.isfile():
                        continue
                    base = Path(member.name).name
                    if base in MOONSHINE_REQUIRED_FILES:
                        found[base] = member
                missing = [fn for fn in MOONSHINE_REQUIRED_FILES if fn not in found]
                if missing:
                    raise RuntimeError(
                        f"Archive {archive_path.name} missing expected files: {missing}"
                    )
                for fn, member in found.items():
                    src_f = tf.extractfile(member)
                    if src_f is None:
                        raise RuntimeError(f"Could not extract {fn}")
                    dst_f = moonshine_dir / fn
                    tmp_out = dst_f.with_suffix(dst_f.suffix + ".part")
                    with tmp_out.open("wb") as out:
                        shutil.copyfileobj(src_f, out)
                    tmp_out.replace(dst_f)
        else:
            print(f"Moonshine files already present in {moonshine_dir}")

        # 2. Silero VAD v5
        if not silero_dst.is_file():
            tmp_silero = tmp_dir / SILERO_FILENAME
            download_file(SILERO_URL, tmp_silero)
            shutil.copy2(tmp_silero, silero_dst)
        else:
            print(f"Silero VAD already present at {silero_dst}")

    # Build committed manifest from actual verified local files.
    files_list: List[dict] = []
    for fn in MOONSHINE_REQUIRED_FILES:
        p = moonshine_dir / fn
        files_list.append({
            "component": "moonshine_v2_en",
            "path": f"{MOONSHINE_SUBDIR}/{fn}",
            "bytes": p.stat().st_size,
            "sha256": file_sha256(p),
        })
    files_list.append({
        "component": "silero_vad_v5",
        "path": SILERO_FILENAME,
        "bytes": silero_dst.stat().st_size,
        "sha256": file_sha256(silero_dst),
    })

    total_bytes = sum(int(f["bytes"]) for f in files_list)
    manifest = {
        "schema_version": 1,
        "sherpa_onnx_crate_version": "2.0.4",
        "release_repo": "k2-fsa/sherpa-onnx",
        "release_tag": "asr-models",
        "models": {
            "moonshine_v2_en": {
                "model_id": MOONSHINE_ID,
                "upstream_url": MOONSHINE_URL,
                "license": "MIT",
                "subdir": MOONSHINE_SUBDIR,
                "encoder": f"{MOONSHINE_SUBDIR}/encoder_model.ort",
                "merged_decoder": f"{MOONSHINE_SUBDIR}/decoder_model_merged.ort",
                "tokens": f"{MOONSHINE_SUBDIR}/tokens.txt",
                "notes": (
                    "k2-fsa/sherpa-onnx packages the larger English Moonshine v2 quantized "
                    "model under base-en-quantized-2026-02-27."
                ),
            },
            "silero_vad_v5": {
                "model_id": "silero_vad_v5",
                "upstream_url": SILERO_URL,
                "license": "MIT",
                "file": SILERO_FILENAME,
                "sample_rate_hz": 16000,
                "window_samples": 512,
                "window_ms": 32,
            },
        },
        "total_bytes": total_bytes,
        "files": files_list,
    }
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_manifest = manifest_path.with_suffix(".json.tmp")
    tmp_manifest.write_text(
        json.dumps(manifest, indent=2, ensure_ascii=True) + "\n", encoding="utf-8"
    )
    tmp_manifest.replace(manifest_path)

    print(f"\nWrote manifest: {manifest_path}")
    return verify_against_manifest(models_dir, manifest_path)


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
    ap = argparse.ArgumentParser(
        description="Fetch and verify Moonshine v2 English + Silero VAD v5 models for guard-gui."
    )
    ap.add_argument("--dir", type=Path, default=DEFAULT_MODELS_DIR, help="Target models directory.")
    ap.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST_PATH, help="Manifest JSON path.")
    ap.add_argument("--verify", action="store_true", help="Verify existing files against manifest only.")
    ap.add_argument("--no-pack", action="store_true", help="Skip automatic pack_assets.ps1 cloud backup hook.")
    args = ap.parse_args()

    if args.verify:
        return verify_against_manifest(args.dir, args.manifest)
    rc = fetch_models(args.dir, args.manifest)
    if rc == 0:
        maybe_pack_assets(args.no_pack)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())

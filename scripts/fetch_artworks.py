#!/usr/bin/env python3
"""Fetch and verify 12 iconic public-domain inspirational artworks.

Uses the Wikimedia Commons API (with polite User-Agent) and converts each
painting to a compact WebP (falling back to PNG if libwebp is unavailable) via
ffmpeg on PATH. Outputs:
  - challenges/artworks/<id>.webp (gitignored)
  - challenges/artworks_manifest.json (committed)

Usage:
  python scripts/fetch_artworks.py
  python scripts/fetch_artworks.py --verify
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Dict, List, Optional, Tuple

REPO_ROOT = Path(__file__).resolve().parent.parent
ARTWORKS_DIR = REPO_ROOT / "challenges" / "artworks"
MANIFEST_PATH = REPO_ROOT / "challenges" / "artworks_manifest.json"

USER_AGENT = "DesktopGuardianArtworkFetcher/1.0 (https://github.com/desktop-guardian; local personal app)"
COMMONS_API = "https://commons.wikimedia.org/w/api.php"

ARTWORKS: List[Dict[str, object]] = [
    {
        "id": "wanderer_sea_of_fog",
        "title": "Wanderer above the Sea of Fog",
        "artist": "Caspar David Friedrich",
        "year": "1818",
        "significance": "Standing above the mist reminds us to face uncertainty with quiet resolve and a wider perspective.",
        "categories": ["stoic", "western_classic", "dostoevsky", "bible"],
        "commons_title": "File:Caspar David Friedrich - Wanderer above the sea of fog.jpg",
        "search_query": "Caspar David Friedrich Wanderer above the sea of fog",
    },
    {
        "id": "return_of_the_prodigal_son",
        "title": "The Return of the Prodigal Son",
        "artist": "Rembrandt van Rijn",
        "year": "c. 1669",
        "significance": "An enduring image of mercy and redemption: no matter how far we wander, a way back remains open.",
        "categories": ["bible", "dostoevsky", "western_classic"],
        "commons_title": "File:Rembrandt Harmensz van Rijn - Return of the Prodigal Son - Google Art Project.jpg",
        "search_query": "Return of the Prodigal Son Rembrandt",
    },
    {
        "id": "storm_sea_of_galilee",
        "title": "The Storm on the Sea of Galilee",
        "artist": "Rembrandt van Rijn",
        "year": "1633",
        "significance": "Even when the storm threatens to overwhelm the vessel, steadfast faith holds firm against the waves.",
        "categories": ["bible", "stoic"],
        "commons_title": "File:Rembrandt Christ in the Storm on the Lake of Galilee.jpg",
        "search_query": "Rembrandt Storm on the Sea of Galilee",
    },
    {
        "id": "the_ninth_wave",
        "title": "The Ninth Wave",
        "artist": "Ivan Aivazovsky",
        "year": "1850",
        "significance": "Warm dawn light breaking through towering waves captures the will to survive and keep holding on.",
        "categories": ["stoic", "dostoevsky", "western_classic", "bible"],
        "commons_title": "File:Hovhannes Aivazovsky - The Ninth Wave - Google Art Project.jpg",
        "search_query": "Ivan Aivazovsky The Ninth Wave",
    },
    {
        "id": "starry_night",
        "title": "The Starry Night",
        "artist": "Vincent van Gogh",
        "year": "1889",
        "significance": "Painted from a quiet window during hardship, it transforms a dark night into radiant wonder and hope.",
        "categories": ["western_classic", "dostoevsky", "bible"],
        "commons_title": "File:Van Gogh - Starry Night - Google Art Project.jpg",
        "search_query": "Van Gogh Starry Night Google Art Project",
    },
    {
        "id": "almond_blossoms",
        "title": "Almond Blossoms",
        "artist": "Vincent van Gogh",
        "year": "1890",
        "significance": "Fresh blossoms against a clear sky symbolize renewal, new beginnings, and quiet awakening.",
        "categories": ["bible", "western_classic"],
        "commons_title": "File:Vincent van Gogh - Almond blossom - Google Art Project.jpg",
        "search_query": "Van Gogh Almond Blossom Google Art Project",
    },
    {
        "id": "great_wave_kanagawa",
        "title": "The Great Wave off Kanagawa",
        "artist": "Katsushika Hokusai",
        "year": "c. 1831",
        "significance": "Against immense force, both the small boats and the distant peak teach humility, balance, and endurance.",
        "categories": ["stoic", "western_classic"],
        "commons_title": "File:Tsunami by hokusai 19th century.jpg",
        "search_query": "Great Wave off Kanagawa Hokusai",
    },
    {
        "id": "voyage_of_life_manhood",
        "title": "The Voyage of Life: Manhood",
        "artist": "Thomas Cole",
        "year": "1842",
        "significance": "Navigating rough rapids while a guardian watches from afar illustrates perseverance through life's trials.",
        "categories": ["bible", "western_classic", "dostoevsky"],
        "commons_title": "File:Thomas Cole - The Voyage of Life Manhood, 1842 (National Gallery of Art).jpg",
        "search_query": "Thomas Cole Voyage of Life Manhood",
    },
    {
        "id": "the_sower",
        "title": "The Sower",
        "artist": "Jean-Francois Millet",
        "year": "1850",
        "significance": "Every faithful act of discipline plants a seed whose harvest comes through patient, daily perseverance.",
        "categories": ["bible", "western_classic", "stoic"],
        "commons_title": "File:Jean-François Millet - The Sower - Google Art Project.jpg",
        "search_query": "Millet Sower painting",
    },
    {
        "id": "monk_by_the_sea",
        "title": "Monk by the Sea",
        "artist": "Caspar David Friedrich",
        "year": "1808-1810",
        "significance": "A lone figure before sky and ocean invites stillness, humility, and reflection on what endures.",
        "categories": ["stoic", "dostoevsky", "bible"],
        "commons_title": "File:Caspar David Friedrich - Der Mönch am Meer - Google Art Project.jpg",
        "search_query": "Caspar David Friedrich Monk by the Sea",
    },
    {
        "id": "sierra_nevada",
        "title": "Among the Sierra Nevada, California",
        "artist": "Albert Bierstadt",
        "year": "1868",
        "significance": "Light breaking across majestic peaks evokes clarity, awe, and the promise beyond hard climbs.",
        "categories": ["western_classic", "stoic", "bible"],
        "commons_title": "File:Albert Bierstadt - Among the Sierra Nevada, California - Google Art Project.jpg",
        "search_query": "Albert Bierstadt Among the Sierra Nevada California",
    },
    {
        "id": "fighting_temeraire",
        "title": "The Fighting Temeraire",
        "artist": "J. M. W. Turner",
        "year": "1839",
        "significance": "A noble vessel gliding through golden dusk honors duty completed and courage carried to the end.",
        "categories": ["stoic", "western_classic", "dostoevsky"],
        "commons_title": "File:The Fighting Temeraire, JMW Turner, National Gallery.jpg",
        "search_query": "JMW Turner The Fighting Temeraire",
    },
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def http_get_json(params: Dict[str, str]) -> dict:
    url = COMMONS_API + "?" + urllib.parse.urlencode(params)
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


def resolve_commons_image(commons_title: str, search_query: str) -> Tuple[str, str]:
    def query_title(title: str) -> Optional[Tuple[str, str]]:
        data = http_get_json({
            "action": "query",
            "format": "json",
            "titles": title,
            "prop": "imageinfo",
            "iiprop": "url|size|mime",
            "iiurlwidth": "1200",
        })
        pages = data.get("query", {}).get("pages", {})
        for page in pages.values():
            infos = page.get("imageinfo")
            if infos:
                info = infos[0]
                img_url = info.get("thumburl") or info.get("url")
                page_url = info.get("descriptionurl") or f"https://commons.wikimedia.org/wiki/{urllib.parse.quote(title.replace(' ', '_'))}"
                if img_url:
                    return img_url, page_url
        return None

    found = query_title(commons_title)
    if found:
        return found

    search_data = http_get_json({
        "action": "query",
        "format": "json",
        "list": "search",
        "srnamespace": "6",
        "srlimit": "10",
        "srsearch": f"{search_query} filetype:bitmap",
    })
    for hit in search_data.get("query", {}).get("search", []):
        title = hit.get("title", "")
        if any(title.lower().endswith(ext) for ext in (".jpg", ".jpeg", ".png")):
            found = query_title(title)
            if found:
                return found

    # Fallback without filetype filter
    search_data = http_get_json({
        "action": "query",
        "format": "json",
        "list": "search",
        "srnamespace": "6",
        "srlimit": "10",
        "srsearch": search_query,
    })
    for hit in search_data.get("query", {}).get("search", []):
        title = hit.get("title", "")
        if any(title.lower().endswith(ext) for ext in (".jpg", ".jpeg", ".png")):
            found = query_title(title)
            if found:
                return found

    raise RuntimeError(f"Could not resolve Wikimedia Commons image for {commons_title!r}")


def has_libwebp(ffmpeg_bin: str) -> bool:
    try:
        out = subprocess.check_output(
            [ffmpeg_bin, "-hide_banner", "-encoders"],
            stderr=subprocess.DEVNULL,
            text=True,
        )
        return "libwebp" in out
    except Exception:
        return False


def probe_dimensions(ffprobe_bin: Optional[str], path: Path) -> Tuple[int, int]:
    if not ffprobe_bin:
        return 0, 0
    try:
        out = subprocess.check_output(
            [
                ffprobe_bin,
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "json",
                str(path),
            ],
            text=True,
        )
        data = json.loads(out)
        streams = data.get("streams", [])
        if streams:
            return int(streams[0].get("width", 0)), int(streams[0].get("height", 0))
    except Exception:
        pass
    return 0, 0


def convert_image(ffmpeg_bin: str, src: Path, dst: Path, use_webp: bool) -> None:
    cmd = [
        ffmpeg_bin,
        "-y",
        "-v",
        "error",
        "-i",
        str(src),
        "-vf",
        "scale='min(960,iw)':-1",
    ]
    if use_webp:
        cmd.extend(["-c:v", "libwebp", "-quality", "82", str(dst)])
    else:
        cmd.extend(["-compression_level", "8", str(dst)])
    subprocess.check_call(cmd)


def verify_manifest() -> int:
    if not MANIFEST_PATH.exists():
        print(f"ERROR: manifest missing: {MANIFEST_PATH}", file=sys.stderr)
        return 1
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    items = manifest.get("artworks", [])
    if not items:
        print("ERROR: manifest contains zero artworks", file=sys.stderr)
        return 1
    total_bytes = 0
    errors: List[str] = []
    for item in items:
        rel = item["file"]
        p = REPO_ROOT / "challenges" / rel
        if not p.exists():
            errors.append(f"{item['id']}: missing file {p}")
            continue
        size = p.stat().st_size
        if size <= 1024:
            errors.append(f"{item['id']}: suspiciously small ({size} bytes)")
            continue
        digest = sha256_file(p)
        if digest != item["sha256"]:
            errors.append(f"{item['id']}: sha256 mismatch ({digest} != {item['sha256']})")
            continue
        total_bytes += size
    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1
    print(f"VERIFY PASSED: {len(items)}/{len(items)} artworks verified ({total_bytes / (1024 * 1024):.2f} MB).")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--verify", action="store_true", help="Verify downloaded artworks against manifest.")
    args = ap.parse_args()

    if args.verify:
        return verify_manifest()

    ffmpeg_bin = shutil.which("ffmpeg")
    if not ffmpeg_bin:
        print("ERROR: ffmpeg not found on PATH", file=sys.stderr)
        return 1
    ffprobe_bin = shutil.which("ffprobe")
    use_webp = has_libwebp(ffmpeg_bin)
    ext = "webp" if use_webp else "png"
    print(f"Using ffmpeg={ffmpeg_bin}, format={ext}")

    ARTWORKS_DIR.mkdir(parents=True, exist_ok=True)
    manifest_items: List[dict] = []

    with tempfile.TemporaryDirectory(prefix="dg_artworks_") as td:
        tmp_dir = Path(td)
        for idx, spec in enumerate(ARTWORKS, start=1):
            aid = str(spec["id"])
            out_path = ARTWORKS_DIR / f"{aid}.{ext}"
            raw_path = tmp_dir / f"{aid}.src"
            if out_path.exists() and out_path.stat().st_size > 1024:
                # Re-use already downloaded artwork in this folder
                w, h = probe_dimensions(ffprobe_bin, out_path)
                size = out_path.stat().st_size
                digest = sha256_file(out_path)
                manifest_items.append({
                    "id": aid,
                    "title": spec["title"],
                    "artist": spec["artist"],
                    "year": spec["year"],
                    "significance": spec["significance"],
                    "categories": spec["categories"],
                    "file": f"artworks/{aid}.{ext}",
                    "sha256": digest,
                    "bytes": size,
                    "width": w,
                    "height": h,
                    "source_url": f"https://commons.wikimedia.org/wiki/{urllib.parse.quote(str(spec['commons_title']).replace(' ', '_'))}",
                    "license": "Public Domain",
                })
                print(f"  [{idx:2d}/{len(ARTWORKS)}] {aid}.{ext} | REUSED | {w}x{h} | {size / 1024:.1f} KB")
                continue

            img_url, page_url = resolve_commons_image(
                str(spec["commons_title"]),
                str(spec["search_query"]),
            )
            req = urllib.request.Request(img_url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(req, timeout=45) as resp:
                raw_path.write_bytes(resp.read())

            convert_image(ffmpeg_bin, raw_path, out_path, use_webp)
            w, h = probe_dimensions(ffprobe_bin, out_path)
            size = out_path.stat().st_size
            digest = sha256_file(out_path)
            manifest_items.append({
                "id": aid,
                "title": spec["title"],
                "artist": spec["artist"],
                "year": spec["year"],
                "significance": spec["significance"],
                "categories": spec["categories"],
                "file": f"artworks/{aid}.{ext}",
                "sha256": digest,
                "bytes": size,
                "width": w,
                "height": h,
                "source_url": page_url,
                "license": "Public Domain",
            })
            print(f"  [{idx:2d}/{len(ARTWORKS)}] {aid}.{ext} | {w}x{h} | {size / 1024:.1f} KB")

    manifest = {
        "schema_version": 1,
        "format": ext,
        "artworks": manifest_items,
    }
    MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    total_mb = sum(i["bytes"] for i in manifest_items) / (1024 * 1024)
    print(f"\nDone! {len(manifest_items)} artworks saved ({total_mb:.2f} MB) -> {MANIFEST_PATH}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

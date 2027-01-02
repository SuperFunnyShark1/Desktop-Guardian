#!/usr/bin/env python3
"""
Builds a compact, offline Italian -> English SQLite lexicon from Kaikki.org's
Wiktionary Italian extract (`kaikki.org-dictionary-Italian.jsonl.gz`).

License of source data:
  Wiktionary / Kaikki.org (Tatu Ylonen, wiktextract)
  Dual-licensed under CC BY-SA 4.0 and GFDL.
  See subtitles/README.md for full attribution.

Output:
  subtitles/it_en_lexicon.sqlite   (gitignored compact SQLite lookup database)
  subtitles/lexicon_manifest.json  (metadata, entry counts, SHA-256, license)

Usage:
  python scripts/build_it_en_lexicon.py
  python scripts/build_it_en_lexicon.py --verify
"""

import argparse
import gzip
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

KAIKKI_URL = "https://kaikki.org/dictionary/Italian/kaikki.org-dictionary-Italian.jsonl.gz"

REPO_ROOT = Path(__file__).resolve().parent.parent
CACHE_DIR = REPO_ROOT / "scripts" / ".cache"
CACHE_FILE = CACHE_DIR / "kaikki.org-dictionary-Italian.jsonl.gz"
OUT_DIR = REPO_ROOT / "subtitles"
DB_PATH = OUT_DIR / "it_en_lexicon.sqlite"
MANIFEST_PATH = OUT_DIR / "lexicon_manifest.json"

# Italian function/stop words flagged in DB for optional content-word filtering.
ITALIAN_FUNCTION_WORDS = {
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
    "più", "già", "qui", "qua", "lì", "là", "poi", "ora", "così", "anche", "come", "dove",
    "quando", "quanto", "perché", "mentre", "quindi", "allora", "ancora", "solo", "molto",
    "poco", "tanto", "tutto", "tutta", "tutti", "tutte", "ogni", "altro", "altra", "altri", "altre",
    "essere", "avere", "è", "sono", "sei", "siamo", "siete", "era", "erano", "ho", "hai", "ha",
    "abbiamo", "avete", "hanno",
}

SKIP_TAGS = {
    "archaic", "obsolete", "dated", "rare", "dialectal", "regional",
    "historical", "slang", "vulgar", "poetic", "literary", "humorous",
    "alt-of", "form-of", "misspelling",
}

POS_PRIORITY = {
    "noun": 1,
    "verb": 2,
    "adj": 3,
    "adv": 4,
    "prep": 5,
    "conj": 6,
    "pron": 7,
    "intj": 8,
    "num": 9,
    "det": 10,
    "article": 11,
    "phrase": 12,
    "name": 20,
}

# Patterns that indicate a gloss is purely grammatical/meta rather than an English translation.
META_GLOSS_RE = re.compile(
    r"^(?:"
    r"(?:first|second|third)-person|"
    r"(?:masculine|feminine|neuter|singular|plural)\s+(?:plural|singular|of)|"
    r"(?:plural|feminine|masculine|diminutive|augmentative|pejorative|superlative|comparative)\s+of\b|"
    r"(?:past|present|future|imperfect|conditional|subjunctive|imperative|gerund|infinitive|participle)\b|"
    r"(?:inflection|conjugation|declension|alternative|archaic|obsolete|dated|apocopic|contraction|clipping|ellipsis|abbreviation|acronym|initialism)\s+(?:of|form|spelling)\b|"
    r"(?:a|an)\s+(?:male|female)\s+given\s+name\b|"
    r"(?:a\s+)?surname\b|"
    r"a\s+(?:town|village|comune|municipality|province|city|river|mountain)\s+in\b|"
    r"letter\s+of\s+the\b"
    r")",
    re.IGNORECASE,
)

PAREN_RE = re.compile(r"\([^)]*\)")
BRACKET_RE = re.compile(r"\[[^\]]*\]")
WS_RE = re.compile(r"\s+")
VALID_WORD_RE = re.compile(r"^[a-zàèéìòùáíóúîôûäëïöüç][a-zàèéìòùáíóúîôûäëïöüç'\-]{0,44}$")


def clean_gloss(raw_gloss: str) -> str | None:
    """Extracts a concise, learner-friendly 1-4 word English gloss from a Wiktionary gloss."""
    if not raw_gloss:
        return None
    s = raw_gloss.strip()
    if META_GLOSS_RE.match(s):
        return None

    # Remove bracketed/parenthetical clarifiers like "(transitive)" or "(literally ...)"
    s = BRACKET_RE.sub(" ", s)
    s = PAREN_RE.sub(" ", s)
    s = WS_RE.sub(" ", s).strip(" \t\r\n;:,.-")
    if not s:
        return None

    # Split on semicolons / colons / dashes / commas and pick the first clean short translation
    for sep in (";", " — ", " - ", ":"):
        if sep in s:
            s = s.split(sep, 1)[0].strip(" \t\r\n;:,.-")

    # If comma-separated synonym list like "key, wrench, spanner", take up to 2 short items or first item
    if "," in s:
        parts = [p.strip(" \t\r\n;:,.-") for p in s.split(",") if p.strip()]
        if parts:
            s = parts[0]

    # Strip leading "to " only if we want, wait — keeping "to forget" or stripping?
    # For inline subtitle glosses ("Ho dimenticato (forgot) le chiavi (keys)"), concise glosses are best.
    # For infinitives, "to forget" is fine or "forget". Let's keep short "to <verb>" (<= 3 words) cleanly.
    s = WS_RE.sub(" ", s).strip(" \t\r\n;:,.\"'")
    if not s or len(s) > 36:
        return None
    words = s.split()
    if len(words) > 4:
        return None
    # Reject leftover meta phrases
    if META_GLOSS_RE.match(s):
        return None
    # Must contain at least one ASCII letter
    if not any("a" <= c.lower() <= "z" for c in s):
        return None
    return s


def download_kaikki() -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    if CACHE_FILE.exists() and CACHE_FILE.stat().st_size > 50_000_000:
        print(f"[lexicon] Using cached {CACHE_FILE} ({CACHE_FILE.stat().st_size / 1e6:.1f} MB)")
        return CACHE_FILE

    print(f"[lexicon] Downloading {KAIKKI_URL} ...")
    tmp = CACHE_FILE.with_suffix(".gz.part")
    req = urllib.request.Request(
        KAIKKI_URL,
        headers={"User-Agent": "DesktopGuardian-LexiconBuilder/1.0"},
    )
    t0 = time.time()
    with urllib.request.urlopen(req, timeout=120) as resp, open(tmp, "wb") as out:
        total = int(resp.headers.get("Content-Length", "0") or 0)
        done = 0
        while True:
            chunk = resp.read(256 * 1024)
            if not chunk:
                break
            out.write(chunk)
            done += len(chunk)
            if total > 0 and done % (10 * 1024 * 1024) < len(chunk):
                print(f"  ... {done / 1e6:.1f} / {total / 1e6:.1f} MB ({done * 100 / total:.0f}%)")
    os.replace(tmp, CACHE_FILE)
    print(f"[lexicon] Downloaded {done / 1e6:.1f} MB in {time.time() - t0:.1f}s")
    return CACHE_FILE


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            b = f.read(1024 * 1024)
            if not b:
                break
            h.update(b)
    return h.hexdigest()


def build_sqlite(gz_path: Path) -> dict:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    tmp_db = DB_PATH.with_suffix(".sqlite.tmp")
    if tmp_db.exists():
        tmp_db.unlink()

    # In-memory aggregation before writing compact SQLite
    # lemmas[word] = list of (score, pos, gloss)
    lemma_candidates: dict[str, list[tuple[int, str, str]]] = {}
    # forms[form] = (priority_score, lemma, pos, hint)
    form_links: dict[str, tuple[int, str, str, str]] = {}

    t0 = time.time()
    lines_read = 0
    with gzip.open(gz_path, "rt", encoding="utf-8", errors="replace") as f:
        for line in f:
            lines_read += 1
            if not line.startswith("{"):
                continue
            try:
                obj = json.loads(line)
            except Exception:
                continue

            word_raw = obj.get("word")
            if not isinstance(word_raw, str):
                continue
            word = word_raw.strip().lower()
            if not word or " " in word or not VALID_WORD_RE.match(word):
                continue

            pos = str(obj.get("pos") or "").strip().lower()
            if pos in ("character", "symbol", "punct", "affix", "prefix", "suffix", "infix", "interfix", "proverb"):
                continue
            pos_rank = POS_PRIORITY.get(pos, 15)

            senses = obj.get("senses")
            if not isinstance(senses, list):
                continue

            for s_idx, sense in enumerate(senses):
                if not isinstance(sense, dict):
                    continue
                tags = set(t.lower() for t in (sense.get("tags") or []) if isinstance(t, str))

                # Capture form_of links for inflected forms (conjugated verbs, plurals, etc.)
                form_of_list = sense.get("form_of")
                if isinstance(form_of_list, list) and form_of_list:
                    for fo in form_of_list:
                        if not isinstance(fo, dict):
                            continue
                        target = str(fo.get("word") or "").strip().lower()
                        if not target or target == word or " " in target or not VALID_WORD_RE.match(target):
                            continue
                        # Prefer common non-archaic form_of links
                        penalty = 50 if (tags & {"archaic", "obsolete", "rare", "dialectal"}) else 0
                        score = pos_rank * 10 + s_idx + penalty
                        hint_tags = ",".join(sorted(t for t in tags if t in {
                            "plural", "feminine", "masculine", "past", "present", "future",
                            "imperfect", "participle", "gerund", "first-person", "second-person",
                            "third-person", "singular", "conditional", "subjunctive", "imperative",
                        }))
                        prev = form_links.get(word)
                        if prev is None or score < prev[0]:
                            form_links[word] = (score, target, pos, hint_tags)

                # Skip pure form-of/alt-of senses for direct gloss extraction
                if "form-of" in tags or "alt-of" in tags or sense.get("form_of") or sense.get("alt_of"):
                    continue

                glosses = sense.get("glosses")
                if not isinstance(glosses, list) or not glosses:
                    continue

                penalty = 0
                if tags & SKIP_TAGS:
                    penalty += 100
                if pos == "name":
                    penalty += 80

                for g in glosses[:2]:
                    if not isinstance(g, str):
                        continue
                    cleaned = clean_gloss(g)
                    if cleaned:
                        score = pos_rank * 10 + s_idx * 2 + penalty
                        bucket = lemma_candidates.setdefault(word, [])
                        if len(bucket) < 12:
                            bucket.append((score, pos, cleaned))
                        break

    print(f"[lexicon] Parsed {lines_read:,} JSONL lines in {time.time() - t0:.1f}s "
          f"({len(lemma_candidates):,} lemmas, {len(form_links):,} inflected forms)")

    # Write compact SQLite DB
    conn = sqlite3.connect(str(tmp_db))
    cur = conn.cursor()
    cur.execute("PRAGMA page_size = 4096")
    cur.execute("PRAGMA journal_mode = OFF")
    cur.execute("PRAGMA synchronous = OFF")
    cur.execute("""
        CREATE TABLE meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        )
    """)
    cur.execute("""
        CREATE TABLE lemmas (
            word TEXT NOT NULL,
            pos TEXT NOT NULL,
            gloss TEXT NOT NULL,
            alt_glosses TEXT NOT NULL,
            is_function INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (word, pos)
        ) WITHOUT ROWID
    """)
    cur.execute("""
        CREATE TABLE forms (
            form TEXT PRIMARY KEY,
            lemma TEXT NOT NULL,
            pos TEXT NOT NULL,
            tags TEXT NOT NULL
        ) WITHOUT ROWID
    """)

    # Group candidates by (word, pos) so verb and noun senses never overwrite each other
    by_word_pos: dict[tuple[str, str], list[tuple[int, str]]] = {}
    for word, cands in lemma_candidates.items():
        for score, pos, gloss in cands:
            by_word_pos.setdefault((word, pos), []).append((score, gloss))

    lemma_rows = []
    valid_lemmas: set[str] = set()
    for (word, pos), cands in by_word_pos.items():
        cands.sort(key=lambda x: (x[0], len(x[1])))
        unique_glosses: list[str] = []
        seen_lower: set[str] = set()
        for _, g in cands:
            gl = g.lower()
            if gl not in seen_lower:
                seen_lower.add(gl)
                unique_glosses.append(g)
            if len(unique_glosses) >= 6:
                break
        if not unique_glosses:
            continue
        primary = unique_glosses[0]
        alts = "|".join(unique_glosses[1:])
        is_func = 1 if word in ITALIAN_FUNCTION_WORDS else 0
        lemma_rows.append((word, pos, primary, alts, is_func))
        valid_lemmas.add(word)

    # Keep only form_links whose target lemma actually exists in lemmas
    form_rows = []
    for form, (_, lemma, pos, tags) in form_links.items():
        if lemma in valid_lemmas:
            form_rows.append((form, lemma, pos, tags))

    cur.executemany(
        "INSERT INTO lemmas(word, pos, gloss, alt_glosses, is_function) VALUES (?, ?, ?, ?, ?)",
        lemma_rows,
    )
    cur.executemany(
        "INSERT INTO forms(form, lemma, pos, tags) VALUES (?, ?, ?, ?)",
        form_rows,
    )
    cur.executemany(
        "INSERT INTO meta(key, value) VALUES (?, ?)",
        [
            ("schema_version", "1"),
            ("source", "Kaikki.org Wiktionary Italian (wiktextract)"),
            ("license", "CC BY-SA 4.0 / GFDL"),
            ("lemma_count", str(len(lemma_rows))),
            ("form_count", str(len(form_rows))),
        ],
    )
    conn.commit()
    cur.execute("VACUUM")
    conn.close()

    os.replace(tmp_db, DB_PATH)
    size_bytes = DB_PATH.stat().st_size
    db_sha = sha256_file(DB_PATH)

    manifest = {
        "schema_version": 2,
        "file": DB_PATH.name,
        "size_bytes": size_bytes,
        "sha256": db_sha,
        "lemma_count": len(lemma_rows),
        "form_count": len(form_rows),
        "source": "Kaikki.org English Wiktionary Italian extract",
        "source_url": KAIKKI_URL,
        "license": "CC BY-SA 4.0 / GFDL",
        "attribution": "Data extracted from Wiktionary via Kaikki.org (wiktextract by Tatu Ylonen).",
    }
    MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"[lexicon] Wrote {DB_PATH} ({size_bytes / 1e6:.2f} MB, "
          f"{len(lemma_rows):,} lemmas, {len(form_rows):,} forms, sha256={db_sha[:12]}...)")
    return manifest


def verify_db() -> bool:
    if not DB_PATH.exists() or not MANIFEST_PATH.exists():
        print(f"[verify] Missing {DB_PATH} or {MANIFEST_PATH}")
        return False
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    actual_sha = sha256_file(DB_PATH)
    if actual_sha != manifest["sha256"]:
        print(f"[verify] SHA-256 mismatch! expected={manifest['sha256']} actual={actual_sha}")
        return False
    conn = sqlite3.connect(f"file:{DB_PATH}?mode=ro", uri=True)
    cur = conn.cursor()
    samples = [
        "chiavi", "dimenticato", "tavolo", "acqua", "amico", "idea",
        "porta", "piano", "stato", "caldo", "parlare", "mangiato",
        "ragazzi", "bellissima", "subito", "montagna",
    ]
    print(f"[verify] SHA-256 OK ({actual_sha[:16]}...), size={DB_PATH.stat().st_size / 1e6:.2f} MB")
    for w in samples:
        rows = cur.execute("SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ?", (w,)).fetchall()
        frow = cur.execute("SELECT lemma, pos, tags FROM forms WHERE form = ?", (w,)).fetchone()
        if rows:
            summary = "; ".join(f"[{r[0]}] {r[1]}" for r in rows[:3])
            print(f"  lemma {w:14s} -> {summary}")
        if frow:
            lrow = cur.execute(
                "SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ? AND pos = ?",
                (frow[0], frow[1]),
            ).fetchone() or cur.execute(
                "SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ?",
                (frow[0],),
            ).fetchone()
            if lrow:
                print(f"  form  {w:14s} -> {frow[0]} ({frow[1]}:{frow[2]}) -> [{lrow[0]}] {lrow[1]}")
        if not rows and not frow:
            print(f"  MISS  {w}")
    conn.close()
    return True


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
    parser = argparse.ArgumentParser(description="Build compact offline IT->EN SQLite lexicon")
    parser.add_argument("--verify", action="store_true", help="Verify existing DB and print sample lookups")
    parser.add_argument("--no-pack", action="store_true", help="Skip automatic pack_assets.ps1 cloud backup hook.")
    args = parser.parse_args()

    if args.verify:
        return 0 if verify_db() else 1

    gz = download_kaikki()
    build_sqlite(gz)
    ok = verify_db()
    if ok:
        maybe_pack_assets(args.no_pack)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())

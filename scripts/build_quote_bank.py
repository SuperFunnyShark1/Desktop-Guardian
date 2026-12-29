#!/usr/bin/env python3
"""Build a verified, verbatim public-domain quote bank for Desktop Guardian.

Reads (and optionally downloads if missing) verified public-domain sources:
  - World English Bible (WEB) JSON from TehShrike/world-english-bible
  - Project Gutenberg plain-text editions (George Long, Constance Garnett,
    Benjamin Jowett, Thomas a Kempis, St. Augustine, Boethius, Pascal,
    Epictetus, Seneca, Aristotle, Emerson)

Produces `challenges/challenges.json` (schema_version: 2) with 350-500 distinct
verbatim quotes (12-65 words each), normalized typography, pre-computed 3
balanced typing segments, length tiers, SHA-256 text hashes, and verbatim
source verification.

Usage:
  python scripts/build_quote_bank.py
  python scripts/build_quote_bank.py --validate
  python scripts/build_quote_bank.py --download-missing
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import urllib.request
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

REPO_ROOT = Path(__file__).resolve().parent.parent
CACHE_DIR = REPO_ROOT / "scripts" / ".cache" / "sources"
OUTPUT_PATH = REPO_ROOT / "challenges" / "challenges.json"
EXPLANATIONS_PATH = REPO_ROOT / "challenges" / "quote_explanations.json"

MIN_WORDS = 12
MAX_WORDS = 65
SHORT_WORD_THRESHOLD = 22
MEDIUM_WORD_MAX = 40

WEB_BASE_URL = (
    "https://raw.githubusercontent.com/TehShrike/world-english-bible/master/json/"
)
PG_BASE_URL = "https://www.gutenberg.org/cache/epub/{pg_id}/pg{pg_id}.txt"

# Curated Bible passages (book_slug, display_name, chapter, verse_start, verse_end)
# focused on inspiration, redemption, mercy/forgiveness, renewal, hope, courage,
# strength, and perseverance / will to keep going.
BIBLE_SELECTIONS: List[Tuple[str, str, int, int, int]] = [
    # Proverbs (perseverance, hope, wisdom, rising again, steadfast heart)
    ("proverbs", "Proverbs", 3, 5, 6),
    ("proverbs", "Proverbs", 3, 7, 8),
    ("proverbs", "Proverbs", 3, 13, 14),
    ("proverbs", "Proverbs", 4, 7, 7),
    ("proverbs", "Proverbs", 4, 18, 19),
    ("proverbs", "Proverbs", 4, 23, 23),
    ("proverbs", "Proverbs", 4, 25, 27),
    ("proverbs", "Proverbs", 10, 4, 4),
    ("proverbs", "Proverbs", 10, 12, 12),
    ("proverbs", "Proverbs", 11, 2, 2),
    ("proverbs", "Proverbs", 15, 16, 17),
    ("proverbs", "Proverbs", 15, 33, 33),
    ("proverbs", "Proverbs", 16, 3, 3),
    ("proverbs", "Proverbs", 16, 9, 9),
    ("proverbs", "Proverbs", 16, 32, 32),
    ("proverbs", "Proverbs", 17, 22, 22),
    ("proverbs", "Proverbs", 18, 10, 10),
    ("proverbs", "Proverbs", 19, 20, 21),
    ("proverbs", "Proverbs", 21, 5, 5),
    ("proverbs", "Proverbs", 22, 4, 4),
    ("proverbs", "Proverbs", 23, 17, 18),
    ("proverbs", "Proverbs", 24, 16, 16),
    ("proverbs", "Proverbs", 25, 28, 28),
    ("proverbs", "Proverbs", 27, 17, 17),
    ("proverbs", "Proverbs", 28, 13, 13),
    ("proverbs", "Proverbs", 29, 25, 25),
    # Psalms (redemption, forgiveness, renewal, strength, hope, courage, perseverance)
    ("psalms", "Psalms", 1, 1, 2),
    ("psalms", "Psalms", 1, 3, 3),
    ("psalms", "Psalms", 4, 8, 8),
    ("psalms", "Psalms", 16, 8, 8),
    ("psalms", "Psalms", 16, 11, 11),
    ("psalms", "Psalms", 18, 2, 2),
    ("psalms", "Psalms", 19, 14, 14),
    ("psalms", "Psalms", 23, 1, 3),
    ("psalms", "Psalms", 23, 4, 4),
    ("psalms", "Psalms", 25, 4, 5),
    ("psalms", "Psalms", 27, 1, 1),
    ("psalms", "Psalms", 27, 14, 14),
    ("psalms", "Psalms", 28, 7, 7),
    ("psalms", "Psalms", 30, 5, 5),
    ("psalms", "Psalms", 31, 24, 24),
    ("psalms", "Psalms", 32, 5, 5),
    ("psalms", "Psalms", 34, 4, 4),
    ("psalms", "Psalms", 34, 8, 8),
    ("psalms", "Psalms", 34, 17, 18),
    ("psalms", "Psalms", 34, 19, 19),
    ("psalms", "Psalms", 34, 22, 22),
    ("psalms", "Psalms", 37, 4, 5),
    ("psalms", "Psalms", 37, 7, 7),
    ("psalms", "Psalms", 37, 23, 24),
    ("psalms", "Psalms", 40, 1, 3),
    ("psalms", "Psalms", 42, 11, 11),
    ("psalms", "Psalms", 46, 1, 2),
    ("psalms", "Psalms", 46, 10, 10),
    ("psalms", "Psalms", 51, 10, 12),
    ("psalms", "Psalms", 51, 17, 17),
    ("psalms", "Psalms", 55, 22, 22),
    ("psalms", "Psalms", 56, 3, 4),
    ("psalms", "Psalms", 62, 1, 2),
    ("psalms", "Psalms", 73, 26, 26),
    ("psalms", "Psalms", 84, 11, 11),
    ("psalms", "Psalms", 86, 5, 5),
    ("psalms", "Psalms", 90, 12, 12),
    ("psalms", "Psalms", 91, 1, 2),
    ("psalms", "Psalms", 103, 2, 5),
    ("psalms", "Psalms", 103, 8, 9),
    ("psalms", "Psalms", 103, 11, 12),
    ("psalms", "Psalms", 107, 1, 1),
    ("psalms", "Psalms", 118, 5, 6),
    ("psalms", "Psalms", 118, 14, 17),
    ("psalms", "Psalms", 118, 24, 24),
    ("psalms", "Psalms", 119, 9, 11),
    ("psalms", "Psalms", 119, 32, 32),
    ("psalms", "Psalms", 119, 105, 105),
    ("psalms", "Psalms", 119, 165, 165),
    ("psalms", "Psalms", 121, 1, 2),
    ("psalms", "Psalms", 126, 5, 6),
    ("psalms", "Psalms", 130, 3, 4),
    ("psalms", "Psalms", 130, 7, 8),
    ("psalms", "Psalms", 138, 7, 8),
    ("psalms", "Psalms", 139, 23, 24),
    ("psalms", "Psalms", 145, 8, 9),
    ("psalms", "Psalms", 145, 14, 14),
    ("psalms", "Psalms", 147, 3, 3),
    # Ecclesiastes (purpose, perseverance)
    ("ecclesiastes", "Ecclesiastes", 4, 9, 10),
    ("ecclesiastes", "Ecclesiastes", 7, 8, 9),
    ("ecclesiastes", "Ecclesiastes", 9, 10, 10),
    # Job (overcoming great difficulty, redemption)
    ("job", "Job", 19, 25, 26),
    ("job", "Job", 23, 10, 10),
    ("job", "Job", 42, 2, 2),
    # Isaiah (redemption, renewal, new beginnings, soaring strength)
    ("isaiah", "Isaiah", 1, 18, 18),
    ("isaiah", "Isaiah", 12, 2, 2),
    ("isaiah", "Isaiah", 26, 3, 4),
    ("isaiah", "Isaiah", 40, 8, 8),
    ("isaiah", "Isaiah", 40, 28, 29),
    ("isaiah", "Isaiah", 40, 31, 31),
    ("isaiah", "Isaiah", 41, 10, 10),
    ("isaiah", "Isaiah", 43, 1, 2),
    ("isaiah", "Isaiah", 43, 18, 19),
    ("isaiah", "Isaiah", 43, 25, 25),
    ("isaiah", "Isaiah", 44, 22, 22),
    ("isaiah", "Isaiah", 50, 7, 7),
    ("isaiah", "Isaiah", 53, 4, 5),
    ("isaiah", "Isaiah", 54, 17, 17),
    ("isaiah", "Isaiah", 55, 6, 7),
    ("isaiah", "Isaiah", 55, 8, 9),
    # Lamentations (mercies renewed every morning, hope)
    ("lamentations", "Lamentations", 3, 22, 23),
    ("lamentations", "Lamentations", 3, 25, 26),
    ("lamentations", "Lamentations", 3, 31, 32),
    # Deuteronomy, Joshua, Micah
    ("deuteronomy", "Deuteronomy", 31, 6, 6),
    ("deuteronomy", "Deuteronomy", 31, 8, 8),
    ("joshua", "Joshua", 1, 9, 9),
    ("micah", "Micah", 6, 8, 8),
    ("micah", "Micah", 7, 7, 8),
    ("micah", "Micah", 7, 18, 19),
    # Matthew (hope, rest, grace, endurance, light)
    ("matthew", "Matthew", 5, 3, 6),
    ("matthew", "Matthew", 5, 8, 9),
    ("matthew", "Matthew", 5, 14, 16),
    ("matthew", "Matthew", 6, 19, 21),
    ("matthew", "Matthew", 6, 33, 34),
    ("matthew", "Matthew", 7, 7, 8),
    ("matthew", "Matthew", 7, 24, 25),
    ("matthew", "Matthew", 11, 28, 30),
    ("matthew", "Matthew", 16, 24, 25),
    ("matthew", "Matthew", 19, 26, 26),
    # Luke (redemption, endurance, grace, sacrifice, heart)
    ("luke", "Luke", 6, 45, 45),
    ("luke", "Luke", 9, 23, 24),
    ("luke", "Luke", 15, 7, 7),
    ("luke", "Luke", 18, 27, 27),
    ("luke", "Luke", 21, 19, 19),
    # John (light, redemption, freedom, peace, courage, sacrifice)
    ("john", "John", 1, 4, 5),
    ("john", "John", 3, 16, 17),
    ("john", "John", 8, 12, 12),
    ("john", "John", 8, 31, 32),
    ("john", "John", 10, 10, 10),
    ("john", "John", 11, 25, 26),
    ("john", "John", 12, 24, 25),
    ("john", "John", 14, 6, 6),
    ("john", "John", 14, 27, 27),
    ("john", "John", 15, 12, 13),
    ("john", "John", 16, 33, 33),
    # Romans (hope, perseverance, no condemnation, overcoming, sacrifice, salvation)
    ("romans", "Romans", 5, 3, 5),
    ("romans", "Romans", 5, 8, 9),
    ("romans", "Romans", 6, 4, 4),
    ("romans", "Romans", 8, 1, 2),
    ("romans", "Romans", 8, 18, 18),
    ("romans", "Romans", 8, 28, 28),
    ("romans", "Romans", 8, 31, 31),
    ("romans", "Romans", 8, 35, 37),
    ("romans", "Romans", 8, 37, 39),
    ("romans", "Romans", 12, 1, 1),
    ("romans", "Romans", 12, 2, 2),
    ("romans", "Romans", 12, 12, 12),
    ("romans", "Romans", 12, 21, 21),
    ("romans", "Romans", 15, 13, 13),
    # 1 Corinthians & 2 Corinthians (new creation, endurance, grace in weakness)
    ("1corinthians", "1 Corinthians", 9, 24, 25),
    ("1corinthians", "1 Corinthians", 10, 13, 13),
    ("1corinthians", "1 Corinthians", 13, 4, 7),
    ("1corinthians", "1 Corinthians", 15, 58, 58),
    ("1corinthians", "1 Corinthians", 16, 13, 14),
    ("2corinthians", "2 Corinthians", 4, 8, 9),
    ("2corinthians", "2 Corinthians", 4, 16, 18),
    ("2corinthians", "2 Corinthians", 5, 17, 17),
    ("2corinthians", "2 Corinthians", 5, 21, 21),
    ("2corinthians", "2 Corinthians", 12, 9, 10),
    # Galatians, Ephesians, Philippians, Colossians
    ("galatians", "Galatians", 2, 20, 20),
    ("galatians", "Galatians", 5, 22, 23),
    ("galatians", "Galatians", 6, 9, 9),
    ("ephesians", "Ephesians", 2, 4, 5),
    ("ephesians", "Ephesians", 4, 31, 32),
    ("ephesians", "Ephesians", 5, 1, 2),
    ("ephesians", "Ephesians", 6, 10, 11),
    ("philippians", "Philippians", 3, 7, 8),
    ("philippians", "Philippians", 3, 13, 14),
    ("philippians", "Philippians", 4, 6, 7),
    ("philippians", "Philippians", 4, 8, 8),
    ("philippians", "Philippians", 4, 13, 13),
    ("colossians", "Colossians", 3, 12, 13),
    ("colossians", "Colossians", 3, 23, 24),
    # 1 Thessalonians, 2 Timothy, Hebrews, James, 1 Peter, 1 John
    ("1thessalonians", "1 Thessalonians", 5, 16, 18),
    ("2timothy", "2 Timothy", 1, 7, 7),
    ("2timothy", "2 Timothy", 2, 3, 5),
    ("2timothy", "2 Timothy", 4, 7, 7),
    ("hebrews", "Hebrews", 4, 16, 16),
    ("hebrews", "Hebrews", 10, 35, 36),
    ("hebrews", "Hebrews", 11, 1, 1),
    ("hebrews", "Hebrews", 12, 1, 2),
    ("hebrews", "Hebrews", 12, 11, 13),
    ("hebrews", "Hebrews", 13, 5, 6),
    ("hebrews", "Hebrews", 13, 15, 16),
    ("james", "James", 1, 2, 4),
    ("james", "James", 1, 12, 12),
    ("james", "James", 4, 7, 8),
    ("james", "James", 4, 10, 10),
    ("1peter", "1 Peter", 1, 3, 3),
    ("1peter", "1 Peter", 2, 24, 24),
    ("1peter", "1 Peter", 4, 8, 8),
    ("1peter", "1 Peter", 5, 6, 7),
    ("1peter", "1 Peter", 5, 10, 10),
    ("1john", "1 John", 1, 9, 9),
    ("1john", "1 John", 3, 16, 16),
    ("1john", "1 John", 4, 18, 18),
    ("1john", "1 John", 5, 4, 5),
]


@dataclass
class PgSource:
    key: str
    pg_id: int
    author: str
    work: str
    translation: str
    category: str
    target_count: int
    start_marker: Optional[str] = None
    end_marker: Optional[str] = None
    max_per_bucket: int = 4


PG_SOURCES: List[PgSource] = [
    # Stoic: Marcus Aurelius + Epictetus + Seneca (target ~65-70 quotes)
    PgSource(
        key="marcus",
        pg_id=15877,
        author="Marcus Aurelius",
        work="Meditations",
        translation="George Long",
        category="stoic",
        target_count=30,
        start_marker="Begin the morning by saying",
        end_marker="FOOTNOTES",
    ),
    PgSource(
        key="epictetus_enchiridion",
        pg_id=45109,
        author="Epictetus",
        work="The Enchiridion",
        translation="Thomas Wentworth Higginson",
        category="stoic",
        target_count=10,
        start_marker="There are things which are within our power",
    ),
    PgSource(
        key="epictetus_discourses",
        pg_id=10661,
        author="Epictetus",
        work="Discourses",
        translation="George Long",
        category="stoic",
        target_count=14,
        start_marker="OF THE THINGS WHICH ARE IN OUR POWER",
    ),
    PgSource(
        key="seneca",
        pg_id=64576,
        author="Seneca",
        work="Minor Dialogues",
        translation="Aubrey Stewart",
        category="stoic",
        target_count=18,
        start_marker="You have asked me, Lucilius",
    ),
    # Dostoevsky (quality-first: redemption, forgiveness, love, hope, perseverance)
    PgSource(
        key="brothers_karamazov",
        pg_id=28054,
        author="Fyodor Dostoevsky",
        work="The Brothers Karamazov",
        translation="Constance Garnett",
        category="dostoevsky",
        target_count=18,
        start_marker="Alexey Fyodorovitch Karamazov",
    ),
    PgSource(
        key="crime_and_punishment",
        pg_id=2554,
        author="Fyodor Dostoevsky",
        work="Crime and Punishment",
        translation="Constance Garnett",
        category="dostoevsky",
        target_count=5,
        start_marker="On an exceptionally hot evening",
    ),
    PgSource(
        key="the_idiot",
        pg_id=2638,
        author="Fyodor Dostoevsky",
        work="The Idiot",
        translation="Constance Garnett",
        category="dostoevsky",
        target_count=5,
        start_marker="Towards the end of November",
    ),
    # Western Classics (inspiration, redemption, perseverance, willpower, character)
    PgSource(
        key="augustine",
        pg_id=3296,
        author="St. Augustine",
        work="Confessions",
        translation="Edward B. Pusey",
        category="western_classic",
        target_count=16,
        start_marker="Great art Thou, O Lord",
    ),
    PgSource(
        key="kempis",
        pg_id=1653,
        author="Thomas a Kempis",
        work="The Imitation of Christ",
        translation="William Benham",
        category="western_classic",
        target_count=18,
        start_marker="He that followeth Me",
    ),
    PgSource(
        key="pascal",
        pg_id=18269,
        author="Blaise Pascal",
        work="Pensees",
        translation="W. F. Trotter",
        category="western_classic",
        target_count=12,
        start_marker="The difference between the mathematical",
    ),
    PgSource(
        key="boethius",
        pg_id=14328,
        author="Boethius",
        work="The Consolation of Philosophy",
        translation="H. R. James",
        category="western_classic",
        target_count=10,
        start_marker="SONG I.",
    ),
    PgSource(
        key="emerson",
        pg_id=2944,
        author="Ralph Waldo Emerson",
        work="Essays: First Series",
        translation="Original English",
        category="western_classic",
        target_count=16,
        start_marker="There is one mind common",
    ),
    PgSource(
        key="emerson_2",
        pg_id=2945,
        author="Ralph Waldo Emerson",
        work="Essays: Second Series",
        translation="Original English",
        category="western_classic",
        target_count=14,
        start_marker="Where do we find ourselves",
    ),
    PgSource(
        key="james_allen",
        pg_id=4507,
        author="James Allen",
        work="As a Man Thinketh",
        translation="Original English",
        category="western_classic",
        target_count=16,
        start_marker="The aphorism",
    ),
    PgSource(
        key="samuel_smiles",
        pg_id=935,
        author="Samuel Smiles",
        work="Self-Help",
        translation="Original English",
        category="western_classic",
        target_count=18,
        start_marker="Heaven helps those who help themselves",
    ),
    PgSource(
        key="plato_apology",
        pg_id=1656,
        author="Plato",
        work="Apology",
        translation="Benjamin Jowett",
        category="western_classic",
        target_count=8,
        start_marker="How you, O Athenians",
    ),
    PgSource(
        key="plato_republic",
        pg_id=1497,
        author="Plato",
        work="The Republic",
        translation="Benjamin Jowett",
        category="western_classic",
        target_count=8,
        start_marker="I went down yesterday to the Piraeus",
    ),
]

# Core inspirational / redemption / perseverance vocabulary weighted highest.
THEME_KEYWORDS: Dict[str, int] = {
    # Redemption, forgiveness, renewal & new beginnings
    "redeem": 8, "redemption": 8, "redeemed": 7, "forgive": 8, "forgiven": 7,
    "forgiveness": 8, "mercy": 7, "merciful": 7, "grace": 7, "repent": 7,
    "repentance": 7, "renew": 8, "renewal": 8, "renewed": 7, "restore": 8,
    "restored": 7, "heal": 7, "healing": 7, "healed": 6, "born": 4,
    "new": 3, "begin": 5, "beginning": 4, "change": 4, "transform": 6,
    "atonement": 7, "resurrection": 7, "salvation": 7, "saved": 5, "save": 4,
    "compassion": 6, "kindness": 6, "gentle": 4, "gentleness": 5, "pity": 4,
    "pardon": 7, "cleansed": 6, "clean": 4, "pure": 5, "reconcile": 6,
    # Perseverance, endurance, courage & will to keep going
    "persevere": 9, "perseverance": 9, "endure": 8, "endured": 7, "endurance": 9,
    "enduring": 7, "steadfast": 8, "steadfastly": 8, "fortitude": 8, "resolute": 7,
    "resolve": 7, "courage": 8, "courageous": 8, "brave": 7, "bravery": 7,
    "strength": 7, "strong": 5, "strengthen": 7, "overcome": 9, "overcoming": 8,
    "conquer": 7, "victory": 7, "triumph": 7, "rise": 7, "stand": 5,
    "forward": 6, "onward": 7, "strive": 7, "striving": 6, "effort": 6,
    "struggle": 5, "labor": 4, "labour": 4, "work": 3, "duty": 6,
    "patience": 7, "patient": 6, "firm": 6, "unshaken": 8, "unbroken": 8,
    "determined": 7, "will": 4, "master": 5, "mastery": 6, "self-control": 7,
    "discipline": 7, "temperance": 6, "restraint": 5, "control": 4,
    "character": 6, "virtue": 6, "noble": 6, "dignity": 6, "honor": 4,
    "honour": 4, "purpose": 7, "mission": 6, "destiny": 5, "calling": 5,
    # Hope, inspiration, light, peace, love & faith
    "hope": 8, "hopeful": 7, "faith": 7, "trust": 6, "light": 6, "shine": 6,
    "dawn": 7, "morning": 4, "joy": 7, "peace": 7, "calm": 6, "tranquil": 6,
    "serene": 6, "freedom": 7, "free": 5, "liberty": 6, "truth": 5,
    "wisdom": 5, "wise": 4, "love": 6, "loving": 5, "good": 4, "goodness": 6,
    "beauty": 4, "life": 4, "live": 4, "living": 4, "better": 5, "best": 4,
    "higher": 5, "great": 4, "greatness": 6, "soul": 4, "spirit": 5,
    "heart": 4, "mind": 3, "grow": 5, "growth": 5, "blessed": 6, "blessing": 6,
    "comfort": 5, "refuge": 6, "shelter": 5, "help": 4, "support": 4,
    "lift": 6, "raise": 5, "uphold": 7, "guide": 5, "path": 4, "way": 2,
    "reward": 5, "promise": 6, "eternal": 5, "achieve": 6, "accomplish": 6,
    "believe": 6, "believing": 5, "possible": 5, "worth": 4, "worthy": 6,
}

# Every non-Bible quote must contain at least one explicit uplift/redemption/perseverance term.
UPLIFT_TERMS = {
    "redeem", "redemption", "redeemed", "forgive", "forgiven", "forgiveness",
    "mercy", "merciful", "grace", "repent", "repentance", "renew", "renewal",
    "renewed", "restore", "restored", "heal", "healing", "healed", "pardon",
    "compassion", "kindness", "persevere", "perseverance", "endure", "endured",
    "endurance", "enduring", "steadfast", "steadfastly", "fortitude", "resolute",
    "resolve", "courage", "courageous", "brave", "bravery", "strength",
    "strengthen", "overcome", "overcoming", "conquer", "victory", "triumph",
    "rise", "onward", "forward", "strive", "unshaken", "unbroken", "determined",
    "mastery", "self-control", "discipline", "purpose", "hope", "hopeful",
    "faith", "light", "shine", "dawn", "joy", "peace", "calm", "tranquil",
    "serene", "freedom", "liberty", "goodness", "greatness", "blessed",
    "blessing", "comfort", "refuge", "uphold", "promise", "believe", "worthy",
    "patience", "patient", "love", "noble", "virtue", "transform", "salvation",
    "atonement", "resurrection", "reconcile", "lift",
}

BAD_SUBSTRINGS = (
    "http://", "https://", "www.", "gutenberg", "copyright", "transcriber",
    "illustration", "footnote", "chapter ", "section ", "book i", "book v",
    "book x", "contents", "table of", "appendix", "preface", "introduction",
    "greek:", "latin:", "hebrew:", "note:", "cf.", "ibid", "p. ", "pp. ",
    "vol.", "translated by", "edited by", "page ", "mr.", "mrs.", "ms.",
    "st. petersburg", "petersburg", "raskolnikov", "porfiry", "razumihin",
    "dunya", "sonia", "svidrigailov", "luzhin", "marmeladov", "katerina",
    "ivanovna", "alyosha", "dmitri", "mitya", "grushenka", "smerdyakov",
    "fyodor pavlovitch", "karamazov", "zossima", "rakitin", "kolya",
    "verhovensky", "stavrogin", "stepan trofimovitch", "kirillov",
    "shatov", "varvara", "liza", "nastenka", "pyotr",
    "lebezyatnikov", "zametov", "pulcheria", "amalia", "arkady",
    "socrates", "thrasymachus", "glaucon", "adeimantus", "cephalus",
    "polemarchus", "meletus", "athenians", "o men of athens",
    "antoninus", "diognetus", "rusticus", "apollonius", "sextus",
    "fronto", "alexander", "catulus", "severus", "maximus",
    "lucilius", "nero", "claud", "augustus", "caesar", "cato",
    "epictetus", "chrysippus", "zeno", "diogenes", "aristotle", "plato",
    "he says", "she says", "he said", "she said", "cried he", "cried she",
    "answered he", "asked he", "said i", "said he", "said she",
    "replied", "exclaimed", "muttered", "whispered", "shouted", "laughed",
    "wept", "blushed", "smiled", "walked", "knocked", "door", "room",
    "stairs", "candle", "tea", "vodka", "rouble", "kopeck", "carriage",
    "police", "gentlemen,", "gentlemen!", "madam", "sir,", "uncle", "aunt",
    "husband", "wife", "landlady", "servant", "footman", "coachman",
    "doctor", "lawyer", "clerk", "officer", "soldier",
    "dostoevsky", "stoicism", "prisoner", "evidence against", "jury",
    "prosecutor", "courtroom", "witness", "tancred", "hoofs", "nostrils",
    "bibliography", "university", "translator", "garnett", "jowett",
    "myshkin", "rogozhin", "nastassya", "aglaia", "epanchin", "ippolit",
    "ganya", "lebedev", "ferdyshtchenko", "totsky", "keller",
    "prince", "general", "countess", "moscow", "russia", "russian",
    "europe", "french", "german", "englishman", "pavel", "fyodor",
    "ivan", "alexey", "lise", "varia", "petya", "stepan",
    "i have added", "manuscript", "the greek", "the latin",
    "these sections", "this section", "this passage", "emendation",
    "commentator", "the text",
    # Exclude bleak, gloomy, morbid, cynical, technical, or plot-heavy lines
    "gloomy", "agonis", "agoniz", "putref", "corpse", "rotten", "flux",
    "efflux", "atom", "atoms", "vapour", "vapor", "divination", "diviner",
    "canal", "window", "sombre", "somber", "snake", "gnawing", "stood still",
    "gazed", "criminal", "sentence", "paroxysm", "stupidity", "crystal",
    "underground", "boyhood", "shout", "fifty", "murder", "blood", "axe",
    "fever", "delirium", "drunk", "spite", "malice", "bitter", "wretched",
    "miserable", "despair", "suicide", "syllogism", "hypothesis", "ape",
    "beast", "exile", "bone", "bones", "worm", "worms", "dust and ashes",
    "vomit", "dung", "filth", "corrupt", "decay", "carcass", "skeleton",
    "slaughter", "torture", "execution", "gallows", "hangman", "prison",
    "lunatic", "madman", "idiot", "scoundrel", "villain", "rogue", "thief",
    "liar", "hatred", "loathe", "loathsome", "disgust", "nausea", "horrible",
    "dreadful", "ghastly", "terrifying", "shudder", "tremble", "pale face",
    "mother", "sister", "brother", "daughter", "son ", "girl", "boy ",
    "lady", "street", "bridge", "river", "horse", "dog", "table", "chair",
    "money", "debt", "poverty", "beggar", "newspaper", "article", "novel",
    "syllable", "grammar", "geometry", "arithmetic", "twice two", "wall",
    # Extra narrative-ban terms (especially keeping Dostoevsky pure reflection)
    "woman", "women", "marcia", "helvia", "hang yourself", "sneezing",
    "carthaginians", "hohlakovs", "after supper",
    "hair", "sickly", "consumptive", "shock", "irritating",
    "case in hand", "vague", "stimulus", "vow", "fascinating", "was overcome",
    "i had", "i was", "he was", "she was", "there was", "in his life",
    "his face", "her face", "his eyes", "her eyes", "his hand", "her hand",
    "his head", "her head", "moment ago", "suddenly", "looked at", "turned to",
    "our story", "of the events", "to be recorded", "my narrative", "this narrative",
)

BAD_LEADING_WORDS = {
    "and", "but", "or", "nor", "for", "yet", "so", "then", "also", "thus",
    "therefore", "however", "moreover", "besides", "furthermore", "indeed",
    "yes", "no", "well", "oh", "ah", "alas", "nay", "yea", "aye", "ha",
    "still", "again", "next", "secondly", "thirdly", "firstly", "meanwhile",
    "here", "there", "this", "these", "those", "that", "such", "which",
    "he", "she", "they", "them", "his", "her", "their", "its", "him",
    "it", "in", "on", "at", "by", "from", "with", "about", "after", "before",
    "chapter", "part", "book", "verse", "section", "iii", "iv", "vi", "vii",
    "viii", "ix", "xi", "xii", "xiii", "xiv", "xv",
}


def download_if_missing(path: Path, url: str, allow_download: bool) -> bool:
    if path.exists():
        return True
    if not allow_download:
        return False
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(url, headers={"User-Agent": "DesktopGuardianQuoteBuilder/1.0"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = resp.read()
    path.write_bytes(data)
    return True


def normalize_typography(text: str) -> str:
    """Normalize typography cleanly to readable ASCII for TTS and typing."""
    # Remove UTF-8 BOM
    text = text.replace("\ufeff", "")
    # Remove bracketed editorial tags & footnote digits like [1], [a], {12}
    text = re.sub(r"\[[^\]]*\]", "", text)
    text = re.sub(r"\{[^}]*\}", "", text)
    # Remove Gutenberg italic markers like _word_
    text = re.sub(r"_([^_]+)_", r"\1", text)
    # Curly quotes and apostrophes -> straight ASCII
    trans = str.maketrans({
        "\u2018": "'",
        "\u2019": "'",
        "\u201a": "'",
        "\u201b": "'",
        "\u2032": "'",
        "\u201c": '"',
        "\u201d": '"',
        "\u201e": '"',
        "\u2033": '"',
        "\u00a0": " ",
        "\u2002": " ",
        "\u2003": " ",
        "\u2009": " ",
        "\u202f": " ",
        "\u00ad": "",
        "\u2026": "...",
        "\u00e6": "ae",
        "\u00c6": "AE",
        "\u0153": "oe",
        "\u0152": "OE",
        "\u00e9": "e",
        "\u00e8": "e",
        "\u00ea": "e",
        "\u00eb": "e",
        "\u00e0": "a",
        "\u00e2": "a",
        "\u00e4": "a",
        "\u00e1": "a",
        "\u00f4": "o",
        "\u00f6": "o",
        "\u00f3": "o",
        "\u00f2": "o",
        "\u00fb": "u",
        "\u00fc": "u",
        "\u00fa": "u",
        "\u00f9": "u",
        "\u00ee": "i",
        "\u00ef": "i",
        "\u00ed": "i",
        "\u00ec": "i",
        "\u00e7": "c",
        "\u00f1": "n",
        "\u00df": "ss",
    })
    text = text.translate(trans)
    # Em/en dashes and double hyphens -> readable ASCII dash
    text = re.sub(r"\s*[\u2014\u2015\u2013\u2012]\s*", " - ", text)
    text = re.sub(r"\s*--+\s*", " - ", text)
    # Clean stray spaces around punctuation
    text = re.sub(r"\s+([,.;:!?])", r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()
    # Strip trailing/leading stray quotes if unbalanced
    if text.count('"') % 2 == 1:
        text = text.replace('"', "")
    if text.startswith("'") and text.endswith("'") and text.count("'") == 2:
        text = text[1:-1].strip()
    # Remove any remaining non-ASCII chars cleanly
    text = text.encode("ascii", "ignore").decode("ascii")
    text = re.sub(r"\s+", " ", text).strip()
    return text


def replace_yahweh_with_god(text: str) -> str:
    text = re.sub(r"\bYah,\s+Yahweh\b,?", "God", text)
    text = re.sub(r"\bGod,\s+Yahweh\b", "God", text)
    text = re.sub(r"\bYahweh\s+God\b", "God", text)
    text = re.sub(r"\bYahweh\s+your\s+God\b", "God", text)
    text = re.sub(r"\bYahweh's\b", "God's", text)
    text = re.sub(r"\bYahweh\b", "God", text)
    text = re.sub(r"\bYah\b", "God", text)
    text = re.sub(r"\s+", " ", text).strip()
    return text


def normalize_for_match(text: str) -> str:
    """Aggressive normalization solely for deduplication & verbatim verification."""
    t = normalize_typography(text).lower()
    t = re.sub(r"[^a-z0-9]+", " ", t)
    return re.sub(r"\s+", " ", t).strip()


def quote_hash(text: str) -> str:
    return hashlib.sha256(normalize_for_match(text).encode("utf-8")).hexdigest()


def text_sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def length_tier_for(word_count: int) -> str:
    if word_count < SHORT_WORD_THRESHOLD:
        return "short"
    if word_count <= MEDIUM_WORD_MAX:
        return "medium"
    return "long"


def split_three_segments(text: str) -> Tuple[str, str, str]:
    """Split text into 3 balanced segments strictly on word boundaries.

    Prefers splitting right after natural clause punctuation (`;`, `.`, `:`,
    `!`, `?`, `,`, `-`) while ensuring every segment has at least 3 words and
    lengths remain balanced.
    """
    words = text.split()
    n = len(words)
    if n < 9:
        raise ValueError(f"quote too short ({n} words) for 3 balanced segments: {text!r}")

    target = len(text) / 3.0
    # Cumulative character length including trailing spaces up to end of word i
    cum_chars = [0]
    for idx, w in enumerate(words):
        cum_chars.append(cum_chars[-1] + len(w) + (1 if idx > 0 else 0))

    def punct_bonus(word: str) -> float:
        if word.endswith((";", ".", "!", "?", '."', '!"', '?"')):
            return 28.0
        if word.endswith((":", ':"')):
            return 22.0
        if word.endswith((",", ',"', ")")):
            return 16.0
        if word == "-" or word.endswith("-"):
            return 12.0
        # Slight penalty for ending a segment on a weak dangling word
        bare = re.sub(r"[^a-zA-Z]", "", word).lower()
        if bare in {"the", "a", "an", "of", "to", "in", "for", "with", "on", "at", "by", "and", "or", "but", "his", "her", "my", "our", "your", "their", "not", "is", "are", "was", "were", "be", "that", "which", "who", "as"}:
            return -14.0
        return 0.0

    best_pair = (n // 3, (2 * n) // 3)
    best_score = -1e18

    min_seg_words = 3
    for i in range(min_seg_words, n - 2 * min_seg_words + 1):
        len1 = cum_chars[i]
        for j in range(i + min_seg_words, n - min_seg_words + 1):
            len2 = cum_chars[j] - cum_chars[i] - 1
            len3 = cum_chars[n] - cum_chars[j] - 1
            if min(len1, len2, len3) < 10:
                continue
            # Balance penalty (lower variance = better)
            imbalance = (
                abs(len1 - target) + abs(len2 - target) + abs(len3 - target)
            )
            ratio_penalty = 0.0
            max_l = max(len1, len2, len3)
            min_l = min(len1, len2, len3)
            if max_l > min_l * 2.2:
                ratio_penalty = 40.0
            score = (
                punct_bonus(words[i - 1])
                + punct_bonus(words[j - 1])
                - imbalance * 0.55
                - ratio_penalty
            )
            if score > best_score:
                best_score = score
                best_pair = (i, j)

    i, j = best_pair
    s1 = " ".join(words[:i]).strip()
    s2 = " ".join(words[i:j]).strip()
    s3 = " ".join(words[j:]).strip()
    return (s1, s2, s3)


def extract_web_verses(book_slug: str, allow_download: bool) -> Tuple[str, Dict[Tuple[int, int], str], str]:
    path = CACHE_DIR / f"web_{book_slug}.json"
    url = f"{WEB_BASE_URL}{book_slug}.json"
    if not download_if_missing(path, url, allow_download):
        raise FileNotFoundError(f"Missing cached Bible file: {path} (run with --download-missing)")
    raw_text = path.read_text(encoding="utf-8")
    data = json.loads(raw_text)
    verses: Dict[Tuple[int, int], str] = {}
    for entry in data:
        t = entry.get("type")
        if t in ("paragraph text", "line text"):
            ch = entry.get("chapterNumber")
            vs = entry.get("verseNumber")
            val = entry.get("value", "")
            if ch is None or vs is None:
                continue
            key = (int(ch), int(vs))
            verses[key] = verses.get(key, "") + val
    # Build full normalized corpus string for verbatim checks
    full_joined = replace_yahweh_with_god(" ".join(verses[k] for k in sorted(verses.keys())))
    return url, verses, normalize_for_match(full_joined)


def build_bible_quotes(allow_download: bool, seen_hashes: set) -> Tuple[List[dict], Dict[str, str]]:
    books_cache: Dict[str, Tuple[str, Dict[Tuple[int, int], str], str]] = {}
    source_corpora: Dict[str, str] = {}
    out: List[dict] = []

    for slug, display, ch, vs_start, vs_end in BIBLE_SELECTIONS:
        if slug not in books_cache:
            url, verses, norm_corpus = extract_web_verses(slug, allow_download)
            books_cache[slug] = (url, verses, norm_corpus)
            source_corpora[url] = norm_corpus
        url, verses, norm_corpus = books_cache[slug]
        parts = []
        ok = True
        for vs in range(vs_start, vs_end + 1):
            if (ch, vs) not in verses:
                ok = False
                break
            parts.append(verses[(ch, vs)].strip())
        if not ok:
            continue
        raw_passage = " ".join(parts)
        text = normalize_typography(raw_passage)
        # Clean leading quote if orphaned or trailing stray commas/semicolons
        text = text.strip()
        if text.endswith((";", ":", ",")):
            text = text[:-1].strip() + "."
        if not text.endswith((".", "!", "?", '"')):
            text = text + "."
        # Strip leading/trailing unmatched single quote
        if text.startswith("'") and text.count("'") == 1:
            text = text[1:].strip()
        text = replace_yahweh_with_god(text)

        words = text.split()
        if not (MIN_WORDS <= len(words) <= MAX_WORDS):
            continue
        h = quote_hash(text)
        if h in seen_hashes:
            continue
        if normalize_for_match(text) not in norm_corpus:
            continue
        seen_hashes.add(h)
        ref = f"{display} {ch}:{vs_start}" if vs_start == vs_end else f"{display} {ch}:{vs_start}-{vs_end}"
        s1, s2, s3 = split_three_segments(text)
        idx = len(out) + 1
        qid = f"bible-{idx:03d}"
        out.append({
            "id": qid,
            "category": "bible",
            "author": "Holy Bible",
            "work": display,
            "reference": ref,
            "translation": "World English Bible (WEB)",
            "source_url": url,
            "text": text,
            "segments": [s1, s2, s3],
            "word_count": len(words),
            "char_count": len(text),
            "length_tier": length_tier_for(len(words)),
            "text_sha256": text_sha256(text),
            "audio_file": f"audio/{qid}.ogg",
        })
    return out, source_corpora


def extract_pg_body(path: Path, src: PgSource) -> str:
    raw = path.read_text(encoding="utf-8", errors="replace")
    m_start = re.search(r"\*\*\*\s*START OF (?:THE|THIS) PROJECT GUTENBERG EBOOK.*?\*\*\*", raw, re.I)
    m_end = re.search(r"\*\*\*\s*END OF (?:THE|THIS) PROJECT GUTENBERG EBOOK.*?\*\*\*", raw, re.I)
    body = raw[m_start.end() if m_start else 0 : m_end.start() if m_end else len(raw)]

    # Skip table of contents/intro by locating the exact opening marker
    if src.start_marker:
        idx = body.find(src.start_marker)
        if idx >= 0:
            body = body[idx:]
    if src.end_marker:
        idx_end = body.find(src.end_marker)
        if idx_end > len(body) * 0.4:
            body = body[:idx_end]
    return body


def split_sentences_from_paragraphs(body: str) -> List[str]:
    """Extract clean prose paragraphs and split them into candidate sentences."""
    paragraphs = re.split(r"\r?\n\s*\r?\n", body)
    candidates: List[str] = []
    for para in paragraphs:
        p = para.strip()
        if not p:
            continue
        # Skip short headings, Roman numeral lines, verse/stanza blocks with excessive newlines
        lines = [ln.strip() for ln in p.splitlines() if ln.strip()]
        if not lines:
            continue
        joined = " ".join(lines)
        if len(joined) < 60 or len(joined) > 2500:
            continue
        # Skip headings that are mostly uppercase
        letters = [c for c in joined if c.isalpha()]
        if letters and sum(1 for c in letters if c.isupper()) / len(letters) > 0.35:
            continue
        # Skip paragraphs containing numbered lists or Greek/bracketed tags or heavy quotes
        if "[Greek:" in joined or "FOOTNOTE" in joined.upper() or "***" in joined:
            continue
        if joined.startswith(("1.", "2.", "3.", "CHAPTER", "BOOK ", "PART ", "ACT ", "SCENE ", "LETTER ", "SECTION ")):
            continue
        if re.match(r"^\d+\s+[A-Z]", joined):
            # Pascal's Pensees prefixes aphorisms with numbers like "155 A true friend..."
            joined = re.sub(r"^\d+\s+", "", joined)
        # Skip dialogue paragraphs starting with quotation marks
        if joined.startswith(('"', "'", "\u201c", "\u2018", "--", "\u2014")):
            continue

        # Split sentences while avoiding common abbreviations
        abbrev_protected = re.sub(
            r"\b(Mr|Mrs|Ms|Dr|St|vs|etc|cf|No|Vol|Ch|Sec|p|pp|i\.e|e\.g)\.",
            r"\1<DOT>",
            joined,
        )
        sents = re.split(r"(?<=[.!?])\s+(?=[A-Z])", abbrev_protected)
        for s in sents:
            s = s.replace("<DOT>", ".").strip()
            candidates.append(s)
        # Also consider pairing two consecutive short sentences (great for Pascal/Marcus/Seneca!)
        for idx in range(len(sents) - 1):
            a = sents[idx].replace("<DOT>", ".").strip()
            b = sents[idx + 1].replace("<DOT>", ".").strip()
            if 5 <= len(a.split()) <= 20 and 5 <= len(b.split()) <= 22:
                candidates.append(f"{a} {b}")
    return candidates


def score_candidate(raw: str, text: str, src: PgSource) -> float:
    low = text.lower()
    if any(bad in low for bad in BAD_SUBSTRINGS):
        return -1.0
    # Must look like a clean standalone English sentence
    if not text or not text[0].isupper():
        return -1.0
    if not text.endswith((".", "!", "?")):
        return -1.0
    if text.endswith(("..", "...")):
        return -1.0
    # Reject internal double quotes or weird characters (usually dialogue / stage directions)
    if '"' in text or "(" in text or ")" in text or "[" in text or "]" in text or "*" in text or "/" in text or "\\" in text:
        return -1.0
    # Reject sentences with standalone digits (references, years, section numbers)
    if re.search(r"\d", text):
        return -1.0
    # Reject questions (imperative/declarative reflection quotes read far better aloud)
    if "?" in text:
        return -1.0
    # Reject excessive exclamations or colons/semicolons overload
    if text.count("!") > 1:
        return -1.0
    words = text.split()
    wc = len(words)
    if not (MIN_WORDS <= wc <= MAX_WORDS):
        return -1.0
    first_word = re.sub(r"[^a-zA-Z]", "", words[0]).lower()
    if first_word in BAD_LEADING_WORDS:
        return -1.0
    # Avoid archaic OCR artifacts or awkward multi-dash fragments
    if text.count(" - ") > 1:
        return -1.0
    if " ' " in text or text.count("'") > 3:
        return -1.0
    # Avoid sentences talking about "this book", "this chapter", "I told", "I went"
    if re.search(r"\b(this chapter|this book|this essay|previous chapter|as we said|we have seen|i went|i came|i saw him|he told me|she told me|yesterday|last night|next morning|two days|three years)\b", low):
        return -1.0
    # Avoid too many uppercase mid-sentence proper nouns (character names/places)
    mid_caps = sum(1 for w in words[1:] if w[0].isupper() and re.sub(r"[^a-zA-Z]", "", w) not in {"I", "God", "Lord", "Christ", "Jesus", "Spirit", "Father", "Nature", "Providence", "Reason", "Fortune", "Truth", "Wisdom", "Virtue", "Death", "Soul", "Good", "Evil", "Man", "Love", "Faith", "Hope", "Grace", "Heaven"})
    # Ignore words right after sentence terminator inside two-sentence pairs
    for k in range(1, len(words)):
        if words[k - 1].endswith((".", "!")):
            w_clean = re.sub(r"[^a-zA-Z]", "", words[k])
            if w_clean and w_clean[0].isupper():
                mid_caps -= 1
    if max(0, mid_caps) > 1:
        return -1.0
    # Prefer universal second/third-person or philosophical wisdom statements
    if re.search(r"\b(he|she|him|her)\b", low) and src.category == "dostoevsky":
        # Avoid novel plot sentences referencing specific unnamed characters
        return -1.0
    if src.key in ("plato_apology", "plato_republic", "aristotle") and re.search(r"\b(we|our)\b", low) and re.search(r"\b(argument|hypothesis|definition|syllogism|category|class)\b", low):
        return -1.0

    # Score thematic richness (require genuine uplift/redemption/perseverance signal)
    tokens = re.findall(r"[a-z]+(?:-[a-z]+)?", low)
    theme_hits = 0
    uplift_hits = 0
    seen_theme = set()
    for tok in tokens:
        if tok in UPLIFT_TERMS and tok not in seen_theme:
            uplift_hits += 1
        if tok in THEME_KEYWORDS and tok not in seen_theme:
            theme_hits += THEME_KEYWORDS[tok]
            seen_theme.add(tok)
    if uplift_hits < 1:
        return -1.0
    if src.key == "marcus":
        min_hits = 6
    elif src.category == "dostoevsky":
        min_hits = 7
    else:
        min_hits = 8
    if theme_hits < min_hits:
        return -1.0
    # Bonus for strong multi-theme inspirational resonance
    theme_hits += min(uplift_hits, 4) * 3

    # Ideal length sweet spot (20..42 words) gives rich, balanced 3-segment quotes
    if 20 <= wc <= 42:
        len_bonus = 6.0
    elif 15 <= wc <= 52:
        len_bonus = 3.0
    else:
        len_bonus = 0.0

    # Prefer clause punctuation (helps natural 3-segment typing & breathing pauses)
    punct_bonus = 2.0 if ("," in text or ";" in text or ":" in text) else 0.0
    # Prefer universal imperative / aphoristic tone
    tone_bonus = 3.0 if re.search(r"\b(a man|every man|he who|never|always|remember|guard|be|let|do not|man|human|life|happiness|strength|peace|wisdom|truth|virtue|soul|conscience|patience|humility|courage|freedom|discipline|self-control)\b", low) else 0.0
    # Penalize very long archaic words or excessive commas
    comma_penalty = max(0, text.count(",") - 5) * 2.0
    return theme_hits + len_bonus + punct_bonus + tone_bonus - comma_penalty


def build_pg_quotes(
    sources: Sequence[PgSource], allow_download: bool, seen_hashes: set
) -> Tuple[List[dict], Dict[str, str]]:
    out: List[dict] = []
    source_corpora: Dict[str, str] = {}
    cat_counters: Counter = Counter()

    for src in sources:
        path = CACHE_DIR / f"pg{src.pg_id}.txt"
        url = PG_BASE_URL.format(pg_id=src.pg_id)
        if not download_if_missing(path, url, allow_download):
            raise FileNotFoundError(f"Missing cached Gutenberg file: {path} (run with --download-missing)")
        raw_full = path.read_text(encoding="utf-8", errors="replace")
        norm_full = normalize_for_match(raw_full)
        source_corpora[url] = norm_full

        body = extract_pg_body(path, src)
        raw_candidates = split_sentences_from_paragraphs(body)

        scored: List[Tuple[float, str, str, int]] = []
        local_seen = set()
        for pos, cand in enumerate(raw_candidates):
            text = normalize_typography(cand)
            if not text:
                continue
            # Also skip if original had bracketed junk in the middle that left double punctuation
            if re.search(r"[,;:]\s*[,;:.]", text) or "  " in text:
                continue
            sc = score_candidate(cand, text, src)
            if sc <= 0:
                continue
            h = quote_hash(text)
            if h in seen_hashes or h in local_seen:
                continue
            # Strict verbatim check against normalized full source text
            norm_q = normalize_for_match(text)
            if not norm_q or norm_q not in norm_full:
                continue
            local_seen.add(h)
            scored.append((sc, text, h, pos))

        # Sort by score descending, then diversify by position (bucket spacing)
        scored.sort(key=lambda x: (-x[0], x[3]))
        picked: List[Tuple[str, str, int]] = []
        total_buckets = max(1, len(raw_candidates) // 40)
        bucket_counts: Counter = Counter()

        # Pass 1: respect bucket diversity & avoid overlapping two-sentence pairs
        picked_norms: List[str] = []
        for sc, text, h, pos in scored:
            if len(picked) >= src.target_count:
                break
            bucket = (pos * 10) // max(1, len(raw_candidates))
            if bucket_counts[bucket] >= max(2, (src.target_count // 4) + 1):
                continue
            norm_q = normalize_for_match(text)
            # Avoid near-duplicate / overlapping sentence pairs
            if any(norm_q in prev or prev in norm_q for prev in picked_norms):
                continue
            picked.append((text, h, pos))
            picked_norms.append(norm_q)
            bucket_counts[bucket] += 1

        # Pass 2: fill any remaining slots if bucket cap was tight
        if len(picked) < src.target_count:
            for sc, text, h, pos in scored:
                if len(picked) >= src.target_count:
                    break
                if any(p[1] == h for p in picked):
                    continue
                norm_q = normalize_for_match(text)
                if any(norm_q in prev or prev in norm_q for prev in picked_norms):
                    continue
                picked.append((text, h, pos))
                picked_norms.append(norm_q)

        # Keep in natural reading order
        picked.sort(key=lambda x: x[2])
        prefix = "classic" if src.category == "western_classic" else src.category
        for text, h, pos in picked:
            seen_hashes.add(h)
            cat_counters[prefix] += 1
            qid = f"{prefix}-{cat_counters[prefix]:03d}"
            words = text.split()
            s1, s2, s3 = split_three_segments(text)
            pct = int(round((pos / max(1, len(raw_candidates))) * 100))
            out.append({
                "id": qid,
                "category": src.category,
                "author": src.author,
                "work": src.work,
                "reference": f"{src.work} (PG #{src.pg_id}, ~{pct}%)",
                "translation": src.translation,
                "source_url": url,
                "text": text,
                "segments": [s1, s2, s3],
                "word_count": len(words),
                "char_count": len(text),
                "length_tier": length_tier_for(len(words)),
                "text_sha256": text_sha256(text),
                "audio_file": f"audio/{qid}.ogg",
                "explanation": "",
            })

    return out, source_corpora


def build_schema_v2(quotes: List[dict]) -> dict:
    return {
        "schema_version": 2,
        "policy": {
            "first_quote_category": "bible",
            "pause_min_quotes": 4,
            "pause_short_bump_quotes": 5,
            "short_word_threshold": SHORT_WORD_THRESHOLD,
            "min_pause_total_words": 100,
            "uninstall_quotes": 7,
            "action_quote_counts": {
                "remove_domain": 5,
                "remove_keyword": 1,
                "remove_url_path": 5,
                "disable_youtube_guard": 2,
                "quit_tray": 1,
                "pause": 4,
                "uninstall": 7,
            },
            "recent_history_size": 75,
            "segment_cooldown_seconds": 0,
            "segments_per_quote": 3,
            "case_sensitive": False,
            "normalize_whitespace": True,
            "normalize_punctuation": True,
            "typo_tolerance": {
                "short_max_chars": 10,
                "medium_max_chars": 45,
                "short_max_distance": 0,
                "medium_max_distance": 1,
                "long_max_distance": 2,
            },
            "mic_skip_extra_quote_mode": "once_per_session",
            "require_audio_step": True,
            "require_speak_step": True,
            "speech": {
                "speech_match_threshold": 0.72,
                "speech_min_duration_ratio": 0.35,
                "speech_min_vad_ratio": 0.15,
                "speech_max_record_seconds": 60,
            },
        },
        "smartwatch_hooks": {
            "enabled": False,
            "provider": "wear_os_smartwatch",
            "supported_requirements": [
                "steps",
                "heart_rate_cooldown",
                "wrist_confirm",
                "voice_confirm",
            ],
            "description": (
                "Reserved for future Samsung Galaxy Watch (Wear OS Data Layer API) "
                "companion verification signed via HMAC-SHA256 using the challenge nonce."
            ),
        },
        "audio": {
            "codec": "ogg_vorbis",
            "container": "ogg",
            "sample_rate_hz": 44100,
            "channels": 1,
            "quality": "q5",
            "model": "supertone-oss-archive/supertonic-3",
            "model_revision": "aafc6e32416a594460b32413efc49d7fe4ce6d46",
            "voice": "James (M2.json)",
            "lang": "en",
            "speed": 0.9,
            "total_step": 16,
            "manifest_file": "audio_manifest.json",
        },
        "quotes": quotes,
    }


def validate_bank(path: Path, verify_sources: bool = True) -> List[str]:
    errors: List[str] = []
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schema_version") != 2:
        errors.append(f"Expected schema_version=2, got {data.get('schema_version')}")
    quotes = data.get("quotes", [])
    if not (250 <= len(quotes) <= 500):
        errors.append(f"Expected 250..500 quotes, got {len(quotes)}")

    policy_threshold = data.get("policy", {}).get("speech", {}).get("speech_match_threshold")
    if policy_threshold != 0.72:
        errors.append(f"Expected policy.speech.speech_match_threshold=0.72, got {policy_threshold!r}")

    seen_ids = set()
    seen_hashes = set()
    corpora: Dict[str, str] = {}

    cat_counts: Counter = Counter()
    tier_counts: Counter = Counter()
    for q in quotes:
        qid = q.get("id", "")
        if not qid or qid in seen_ids:
            errors.append(f"Empty or duplicate id: {qid!r}")
        seen_ids.add(qid)

        cat = q.get("category")
        if cat not in ("bible", "stoic", "dostoevsky", "western_classic"):
            errors.append(f"{qid}: invalid category {cat!r}")
        cat_counts[cat] += 1

        text = q.get("text", "")
        if any(ord(c) > 127 for c in text):
            errors.append(f"{qid}: non-ASCII character in text")
        if re.search(r"\byah(?:weh)?\b", text, re.I):
            errors.append(f"{qid}: contains disallowed Yahweh/Yah reference")
        if q.get("author") == "Aristotle":
            errors.append(f"{qid}: contains disallowed author Aristotle")
        if re.search(r"\b(women|woman)\b", text, re.I):
            errors.append(f"{qid}: contains disallowed woman/women phrasing")
        words = text.split()
        wc = len(words)
        if not (MIN_WORDS <= wc <= MAX_WORDS):
            errors.append(f"{qid}: word_count {wc} outside [{MIN_WORDS}, {MAX_WORDS}]")
        if q.get("word_count") != wc:
            errors.append(f"{qid}: stored word_count {q.get('word_count')} != {wc}")
        if q.get("char_count") != len(text):
            errors.append(f"{qid}: stored char_count {q.get('char_count')} != {len(text)}")
        expected_tier = length_tier_for(wc)
        if q.get("length_tier") != expected_tier:
            errors.append(f"{qid}: length_tier {q.get('length_tier')} != {expected_tier}")
        tier_counts[expected_tier] += 1

        if q.get("text_sha256") != text_sha256(text):
            errors.append(f"{qid}: text_sha256 mismatch")

        h = quote_hash(text)
        if h in seen_hashes:
            errors.append(f"{qid}: duplicate normalized text")
        seen_hashes.add(h)

        segs = q.get("segments", [])
        if len(segs) != 3:
            errors.append(f"{qid}: expected 3 segments, got {len(segs)}")
        else:
            joined = " ".join(s.strip() for s in segs)
            if joined != text:
                errors.append(f"{qid}: segments do not reconstruct text verbatim")
            for si, seg in enumerate(segs):
                if len(seg.split()) < 3:
                    errors.append(f"{qid}: segment {si+1} has orphan word count ({len(seg.split())})")

        for field in ("author", "work", "reference", "translation", "source_url", "audio_file"):
            if not q.get(field):
                errors.append(f"{qid}: missing field {field}")

        expl = str(q.get("explanation", "")).strip()
        if not (20 <= len(expl) <= 320):
            errors.append(f"{qid}: explanation length {len(expl)} outside [20, 320]")

        if verify_sources:
            url = q.get("source_url", "")
            if url not in corpora:
                if url.startswith(WEB_BASE_URL):
                    slug = url[len(WEB_BASE_URL):].replace(".json", "")
                    _, _, corp = extract_web_verses(slug, False)
                    corpora[url] = corp
                elif "gutenberg.org/cache/epub/" in url:
                    m = re.search(r"pg(\d+)\.txt", url)
                    if m:
                        p = CACHE_DIR / f"pg{m.group(1)}.txt"
                        if p.exists():
                            corpora[url] = normalize_for_match(
                                p.read_text(encoding="utf-8", errors="replace")
                            )
            if url in corpora:
                if normalize_for_match(text) not in corpora[url]:
                    errors.append(f"{qid}: quote NOT found verbatim in source {url}")
            else:
                errors.append(f"{qid}: source cache missing for {url}")

    if not (150 <= cat_counts["bible"] <= 200):
        errors.append(f"bible count {cat_counts['bible']} outside [150, 200]")
    if not (40 <= cat_counts["stoic"] <= 90):
        errors.append(f"stoic count {cat_counts['stoic']} outside [40, 90]")
    if not (8 <= cat_counts["dostoevsky"] <= 40):
        errors.append(f"dostoevsky count {cat_counts['dostoevsky']} outside [8, 40]")
    if not (70 <= cat_counts["western_classic"] <= 160):
        errors.append(f"western_classic count {cat_counts['western_classic']} outside [70, 160]")

    print(f"Total quotes: {len(quotes)}")
    print(f"Categories:   {dict(cat_counts)}")
    print(f"Length tiers: {dict(tier_counts)}")
    return errors


def print_samples(quotes: List[dict]) -> None:
    by_cat: Dict[str, List[dict]] = {}
    for q in quotes:
        by_cat.setdefault(q["category"], []).append(q)
    print("\n--- SAMPLE QUOTES ---")
    for cat in ("bible", "stoic", "dostoevsky", "western_classic"):
        items = by_cat.get(cat, [])
        print(f"\n[{cat}] ({len(items)} quotes)")
        for sample in (items[0], items[len(items) // 2], items[-1]) if len(items) >= 3 else items:
            print(f"  {sample['id']} | {sample['author']} — {sample['reference']} ({sample['word_count']}w, {sample['length_tier']})")
            print(f"    1/3: {sample['segments'][0]}")
            print(f"    2/3: {sample['segments'][1]}")
            print(f"    3/3: {sample['segments'][2]}")


def main() -> int:
    ap = argparse.ArgumentParser(description="Build/validate Desktop Guardian quote bank (schema v2).")
    ap.add_argument("--validate", action="store_true", help="Validate existing challenges/challenges.json.")
    ap.add_argument("--skip-source-verify", action="store_true", help="Skip verbatim check against cached sources during --validate.")
    ap.add_argument("--download-missing", action="store_true", help="Download any missing public-domain source files.")
    ap.add_argument("--output", type=Path, default=OUTPUT_PATH, help="Output JSON path.")
    args = ap.parse_args()

    if args.validate:
        errors = validate_bank(args.output, verify_sources=not args.skip_source_verify)
        if errors:
            print(f"\nVALIDATION FAILED ({len(errors)} error(s)):", file=sys.stderr)
            for e in errors[:40]:
                print(f"  - {e}", file=sys.stderr)
            return 1
        print("\nVALIDATION PASSED: all quotes verified verbatim, unique, balanced 3-segment ASCII.")
        return 0

    seen_hashes: set = set()
    bible_quotes, _ = build_bible_quotes(args.download_missing, seen_hashes)
    pg_quotes, _ = build_pg_quotes(PG_SOURCES, args.download_missing, seen_hashes)
    all_quotes = bible_quotes + pg_quotes
    if EXPLANATIONS_PATH.exists():
        expl_map = json.loads(EXPLANATIONS_PATH.read_text(encoding="utf-8"))
        for q in all_quotes:
            q["explanation"] = str(expl_map.get(q["id"], "")).strip()

    # Check counts cleanly
    print(f"Extracted: bible={len(bible_quotes)}, pg_total={len(pg_quotes)}, grand_total={len(all_quotes)}")
    work_counts = Counter(f"{q['category']}:{q['work']}" for q in pg_quotes)
    for k, v in sorted(work_counts.items()):
        print(f"  {k}: {v}")

    bank = build_schema_v2(all_quotes)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(bank, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")
    print(f"\nWrote {args.output} ({args.output.stat().st_size / 1024:.1f} KB)")

    errors = validate_bank(args.output, verify_sources=True)
    print_samples(all_quotes)
    if errors:
        print(f"\nVALIDATION WARNINGS/ERRORS ({len(errors)}):", file=sys.stderr)
        for e in errors[:40]:
            print(f"  - {e}", file=sys.stderr)
        return 1
    print("\nVALIDATION PASSED!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

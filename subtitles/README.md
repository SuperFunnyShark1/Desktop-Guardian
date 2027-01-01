# Desktop Guardian — Italian Learning Subtitles Lexicon

This folder holds the offline Italian → English lexicon metadata (`lexicon_manifest.json`) and locally built SQLite lookup index (`it_en_lexicon.sqlite`, gitignored).

## Rebuild / Verify Locally

```powershell
python scripts\build_it_en_lexicon.py
python scripts\build_it_en_lexicon.py --verify
```

## Source & License Attribution

- **Source:** English Wiktionary Italian dictionary extract via [Kaikki.org](https://kaikki.org/dictionary/Italian/index.html) (`wiktextract` by Tatu Ylönen).
- **License:** Dual-licensed under **Creative Commons Attribution-ShareAlike 4.0 (CC BY-SA 4.0)** and **GNU Free Documentation License (GFDL)**, per Wikimedia Wiktionary terms.
- **Contextual Fallback:** Uses Desktop Guardian's existing bundled `Opus-MT` `it_en` ONNX model (`catguard_pipeline/bundle/translation/it_en/`, Helsinki-NLP, CC BY 4.0) lazily inside `guard-service.exe` when contextual homograph disambiguation or full-sentence hover translation is requested.

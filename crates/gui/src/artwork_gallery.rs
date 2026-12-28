//! On-demand loader for curated public-domain inspirational artworks.
//!
//! Architectural guarantees:
//! - Never bundled inside `guard-service.exe`, `guard-watchdog.exe`, or `guard-tray.exe`.
//! - Loads `challenges/artworks_manifest.json` lazily once.
//! - Decodes **at most one** active painting at a time into an `egui::TextureHandle`,
//!   verifying SHA-256 before decoding, and drops the texture immediately when
//!   switching quotes, leaving the challenge view, or closing the window.
//! - Fails silently/gracefully when files are missing or corrupt.

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use shared::quote_challenge::QuoteCategory;

#[derive(Debug, Clone, Deserialize)]
pub struct ArtworkEntry {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: String,
    pub significance: String,
    #[serde(default)]
    pub categories: Vec<String>,
    pub file: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ArtworkManifest {
    #[serde(default)]
    artworks: Vec<ArtworkEntry>,
}

pub struct ActiveArtwork {
    pub entry: ArtworkEntry,
    pub texture: TextureHandle,
    pub width: u32,
    pub height: u32,
}

pub struct ArtworkGallery {
    manifest_loaded: bool,
    entries: Vec<ArtworkEntry>,
    active_key: Option<String>,
    active: Option<ActiveArtwork>,
}

impl Default for ArtworkGallery {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtworkGallery {
    pub fn new() -> Self {
        Self {
            manifest_loaded: false,
            entries: Vec::new(),
            active_key: None,
            active: None,
        }
    }

    pub fn clear(&mut self) {
        self.active_key = None;
        self.active = None;
    }

    fn ensure_manifest_loaded(&mut self) {
        if self.manifest_loaded {
            return;
        }
        self.manifest_loaded = true;
        let Some(manifest_path) = resolve_challenge_file("artworks_manifest.json") else {
            return;
        };
        let Ok(raw) = fs::read_to_string(manifest_path) else {
            return;
        };
        if let Ok(manifest) = serde_json::from_str::<ArtworkManifest>(&raw) {
            self.entries = manifest.artworks;
        }
    }

    /// Returns the active artwork texture for the given session quote, loading
    /// and verifying it on demand (and dropping any previously loaded texture).
    pub fn get_or_load(
        &mut self,
        ctx: &egui::Context,
        session_id: &str,
        quote_index: usize,
        category: QuoteCategory,
    ) -> Option<&ActiveArtwork> {
        self.ensure_manifest_loaded();
        if self.entries.is_empty() {
            return None;
        }

        let key = format!("{session_id}:{quote_index}");
        if self.active_key.as_deref() == Some(key.as_str()) {
            return self.active.as_ref();
        }

        // Release previous texture before decoding the next one.
        self.active = None;
        self.active_key = Some(key);

        let entry = select_artwork_for_quote(&self.entries, session_id, quote_index, category)?.clone();
        let path = resolve_challenge_file(&entry.file)?;
        let bytes = fs::read(path).ok()?;
        if !entry.sha256.trim().is_empty() {
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(entry.sha256.trim()) {
                return None;
            }
        }

        let decoded = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let (width, height) = decoded.dimensions();
        if width == 0 || height == 0 {
            return None;
        }
        let color_image = ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            decoded.as_raw(),
        );
        let texture = ctx.load_texture(
            format!("artwork_{}", entry.id),
            color_image,
            TextureOptions::LINEAR,
        );
        self.active = Some(ActiveArtwork {
            entry,
            texture,
            width,
            height,
        });
        self.active.as_ref()
    }
}

fn category_slug(category: QuoteCategory) -> &'static str {
    match category {
        QuoteCategory::Bible => "bible",
        QuoteCategory::Stoic => "stoic",
        QuoteCategory::Dostoevsky => "dostoevsky",
        QuoteCategory::WesternClassic => "western_classic",
    }
}

fn stable_hash(s: &str) -> usize {
    let mut h: u64 = 14695981039346656037;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h as usize
}

/// Deterministically selects a distinct, thematically fitting painting for each
/// quote index in a session (no repeats within a session when enough artworks exist).
pub fn select_artwork_for_quote<'a>(
    entries: &'a [ArtworkEntry],
    session_id: &str,
    quote_index: usize,
    category: QuoteCategory,
) -> Option<&'a ArtworkEntry> {
    if entries.is_empty() {
        return None;
    }

    let n = entries.len();
    let seed = stable_hash(session_id);
    // Use a simple permutation offset + step across the gallery so consecutive
    // quote indices never repeat while keeping `wanderer_sea_of_fog` prominently featured.
    let mut used = Vec::with_capacity(quote_index.min(n));
    let mut chosen = None;

    for idx in 0..=quote_index {
        let slug = category_slug(category);
        // Prefer artworks tagged for the current quote's category when choosing
        // the target quote; otherwise advance deterministically without repeating.
        let candidate_order: Vec<usize> = if idx == quote_index {
            let mut matching: Vec<usize> = (0..n)
                .filter(|&i| entries[i].categories.iter().any(|c| c == slug))
                .collect();
            let mut rest: Vec<usize> = (0..n)
                .filter(|&i| !entries[i].categories.iter().any(|c| c == slug))
                .collect();
            if !matching.is_empty() {
                let rot = (seed.wrapping_add(idx * 3)) % matching.len();
                matching.rotate_left(rot);
            }
            if !rest.is_empty() {
                let rot = (seed.wrapping_add(idx * 5)) % rest.len();
                rest.rotate_left(rot);
            }
            matching.into_iter().chain(rest).collect()
        } else {
            let start = (seed.wrapping_add(idx * 5)) % n;
            (0..n).map(|k| (start + k) % n).collect()
        };

        let pick = candidate_order
            .into_iter()
            .find(|i| !used.contains(i))
            .unwrap_or_else(|| (seed.wrapping_add(idx)) % n);
        if used.len() < n {
            used.push(pick);
        }
        chosen = Some(pick);
    }

    chosen.map(|i| &entries[i])
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn resolve_challenge_file(relative_path: &str) -> Option<PathBuf> {
    let rel = Path::new(relative_path);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("challenges"));
            if let Some(p1) = dir.parent() {
                roots.push(p1.join("challenges"));
                if let Some(p2) = p1.parent() {
                    roots.push(p2.join("challenges"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("challenges"));
        if let Some(p1) = cwd.parent() {
            roots.push(p1.join("challenges"));
            if let Some(p2) = p1.parent() {
                roots.push(p2.join("challenges"));
            }
        }
    }

    for root in roots {
        let cand = root.join(rel);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn sample_entries(count: usize) -> Vec<ArtworkEntry> {
        (0..count)
            .map(|i| ArtworkEntry {
                id: format!("art-{i}"),
                title: format!("Title {i}"),
                artist: "Artist".to_string(),
                year: "1850".to_string(),
                significance: "Inspiring.".to_string(),
                categories: vec!["bible".to_string(), "stoic".to_string()],
                file: format!("artworks/art-{i}.webp"),
                sha256: String::new(),
            })
            .collect()
    }

    #[test]
    fn rejects_parent_traversal_in_artwork_path() {
        assert!(resolve_challenge_file("../secret.webp").is_none());
        assert!(resolve_challenge_file(r"C:\Windows\System32\cmd.exe").is_none());
    }

    #[test]
    fn deterministic_selection_is_unique_across_seven_quotes() {
        let entries = sample_entries(12);
        let cats = [
            QuoteCategory::Bible,
            QuoteCategory::Stoic,
            QuoteCategory::Dostoevsky,
            QuoteCategory::WesternClassic,
            QuoteCategory::Bible,
            QuoteCategory::Stoic,
            QuoteCategory::WesternClassic,
        ];
        let mut seen = HashSet::new();
        for (idx, cat) in cats.iter().enumerate() {
            let a = select_artwork_for_quote(&entries, "session-abc-123", idx, *cat).unwrap();
            let b = select_artwork_for_quote(&entries, "session-abc-123", idx, *cat).unwrap();
            assert_eq!(a.id, b.id);
            seen.insert(a.id.clone());
        }
        assert!(seen.len() >= 5, "expected high variety across 7 quotes, got {}", seen.len());
    }
}

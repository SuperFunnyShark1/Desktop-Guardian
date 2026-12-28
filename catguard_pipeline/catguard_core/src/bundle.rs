//! `bundle.json` loader and SHA-256 integrity verifier.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::PipelineError;
use crate::models::BundleManifest;
use crate::preprocess::TextTokenizer;
use crate::rules::RuleSet;

/// Fully loaded and verified model/config bundle.
#[derive(Debug)]
pub struct LoadedBundle {
    pub dir: PathBuf,
    pub manifest: BundleManifest,
    pub rules: RuleSet,
    pub tokenizer: TextTokenizer,
}

/// Loader validating `bundle.json`, SHA-256 checksums, `rules.toml`, and `tokenizer.json`.
pub struct BundleLoader;

impl BundleLoader {
    /// Loads a bundle directory containing `bundle.json`, `rules.toml`, and `tokenizer.json`.
    pub fn load(bundle_dir: impl AsRef<Path>) -> Result<LoadedBundle, PipelineError> {
        let dir = bundle_dir.as_ref().to_path_buf();
        let manifest_path = dir.join("bundle.json");
        let manifest_str =
            fs::read_to_string(&manifest_path).map_err(|e| PipelineError::BundleLoadFailed {
                reason: format!("failed to read '{}': {e}", manifest_path.display()),
            })?;

        let manifest: BundleManifest =
            serde_json::from_str(&manifest_str).map_err(|e| PipelineError::BundleLoadFailed {
                reason: format!("invalid bundle.json in '{}': {e}", dir.display()),
            })?;

        manifest
            .validate()
            .map_err(|reason| PipelineError::BundleLoadFailed { reason })?;

        if manifest.verify_checksums {
            for (rel_file, expected_hex) in &manifest.files {
                let file_path = dir.join(rel_file);
                if !file_path.exists() {
                    return Err(PipelineError::BundleLoadFailed {
                        reason: format!(
                            "manifest file '{}' listed in bundle.json does not exist in '{}'",
                            rel_file,
                            dir.display()
                        ),
                    });
                }
                let actual_hex = compute_file_sha256(&file_path)?;
                let expected_lower = expected_hex.trim().to_ascii_lowercase();
                if actual_hex != expected_lower {
                    return Err(PipelineError::BundleChecksumMismatch {
                        file: rel_file.clone(),
                        expected: expected_lower,
                        actual: actual_hex,
                    });
                }
            }
        }

        let rules = RuleSet::from_file(dir.join("rules.toml"))?;
        let tokenizer =
            TextTokenizer::from_file(dir.join("tokenizer.json"), manifest.preprocessing.max_seq_len)?;

        Ok(LoadedBundle {
            dir,
            manifest,
            rules,
            tokenizer,
        })
    }
}

/// Computes lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: impl AsRef<Path>) -> Result<String, PipelineError> {
    let path = path.as_ref();
    let bytes = fs::read(path).map_err(|e| PipelineError::BundleLoadFailed {
        reason: format!("failed to read '{}' for SHA-256: {e}", path.display()),
    })?;
    Ok(compute_sha256_hex(&bytes))
}

/// Computes lowercase hex SHA-256 digest of an in-memory byte slice.
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

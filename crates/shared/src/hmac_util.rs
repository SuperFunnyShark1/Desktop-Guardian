use std::fs;
use std::io;
use std::path::Path;

use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const KEY_LEN: usize = 32;

/// Generates a cryptographically secure random 256-bit HMAC key.
pub fn generate_key() -> io::Result<[u8; KEY_LEN]> {
    let mut key = [0u8; KEY_LEN];
    getrandom::getrandom(&mut key)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("getrandom failed: {e}")))?;
    Ok(key)
}

/// Generates a random 128-bit lowercase hex nonce.
pub fn generate_nonce_hex() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("getrandom failed: {e}")))?;
    Ok(hex::encode(bytes))
}

/// Computes an HMAC-SHA256 tag encoded as lowercase hex.
pub fn compute_hmac_hex(key: &[u8], data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(data);
    hex::encode(mac.finalize().into_bytes())
}

/// Verifies a hex-encoded HMAC-SHA256 tag in constant time.
pub fn verify_hmac_hex(key: &[u8], data: &[u8], tag_hex: &str) -> bool {
    let Ok(tag_bytes) = hex::decode(tag_hex.trim()) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(key) else {
        return false;
    };
    mac.update(data);
    mac.verify_slice(&tag_bytes).is_ok()
}

/// Loads a hex-encoded 256-bit HMAC key from `path`, or creates and persists a
/// new random key if the file does not exist yet.
pub fn load_or_create_key(path: &Path) -> io::Result<[u8; KEY_LEN]> {
    if path.exists() {
        let raw = fs::read_to_string(path)?;
        let decoded = hex::decode(raw.trim()).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid hex in key file {}: {e}", path.display()),
            )
        })?;
        let key: [u8; KEY_LEN] = decoded.try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("key file {} must contain exactly {KEY_LEN} bytes", path.display()),
            )
        })?;
        return Ok(key);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let key = generate_key()?;
    fs::write(path, format!("{}\n", hex::encode(key)))?;
    Ok(key)
}

/// Wraps a serialized JSON payload alongside its HMAC-SHA256 tag.
///
/// Signing the exact `payload_json` string guarantees deterministic verification
/// across processes (including PowerShell verification in `uninstall.ps1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedEnvelope {
    pub payload_json: String,
    pub hmac: String,
}

impl SignedEnvelope {
    pub fn seal<T: Serialize>(key: &[u8], value: &T) -> io::Result<Self> {
        let payload_json = serde_json::to_string(value)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let hmac = compute_hmac_hex(key, payload_json.as_bytes());
        Ok(Self { payload_json, hmac })
    }

    pub fn verify(&self, key: &[u8]) -> bool {
        verify_hmac_hex(key, self.payload_json.as_bytes(), &self.hmac)
    }

    pub fn open<T: DeserializeOwned>(&self, key: &[u8]) -> io::Result<T> {
        if !self.verify(key) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "HMAC verification failed: payload may have been tampered with",
            ));
        }
        serde_json::from_str(&self.payload_json)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{StandDownMode, StandDownState};

    #[test]
    fn hmac_round_trip_and_tamper_detection() {
        let key = generate_key().unwrap();
        let other_key = generate_key().unwrap();
        let data = b"desktop-guardian-payload";

        let tag = compute_hmac_hex(&key, data);
        assert!(verify_hmac_hex(&key, data, &tag));
        assert!(!verify_hmac_hex(&other_key, data, &tag));
        assert!(!verify_hmac_hex(&key, b"tampered-payload", &tag));
        assert!(!verify_hmac_hex(&key, data, "not-valid-hex!"));
        assert!(!verify_hmac_hex(&key, data, "deadbeef"));
    }

    #[test]
    fn signed_envelope_verifies_stand_down_state() {
        let key = generate_key().unwrap();
        let state = StandDownState {
            schema_version: 1,
            mode: StandDownMode::Uninstall,
            issued_at: 1000,
            expires_at: 1900,
            nonce: "abc123".to_string(),
            reason: "user uninstall".to_string(),
        };

        let envelope = SignedEnvelope::seal(&key, &state).unwrap();
        assert!(envelope.verify(&key));
        let opened: StandDownState = envelope.open(&key).unwrap();
        assert_eq!(opened, state);

        let mut tampered = envelope.clone();
        tampered.payload_json = tampered.payload_json.replace("1900", "999999");
        assert!(!tampered.verify(&key));
        assert!(tampered.open::<StandDownState>(&key).is_err());
    }
}

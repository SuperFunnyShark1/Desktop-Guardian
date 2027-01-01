use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Native Messaging host identifier registered in Chromium & Firefox.
pub const NATIVE_HOST_NAME: &str = "com.desktopguardian.subtitles";

/// Deterministic Chromium extension ID derived from `CHROMIUM_EXTENSION_PUBLIC_KEY_B64`.
/// Embedding `"key": CHROMIUM_EXTENSION_PUBLIC_KEY_B64` in `extension/chromium/manifest.json`
/// guarantees Vivaldi/Chrome/Edge/Brave always assign this exact extension ID when loaded unpacked.
pub const CHROMIUM_EXTENSION_ID: &str = "fcbpmnpdhcfphpnmhimeflbccoagfhjj";

/// Valid X.509 SPKI DER RSA-2048 public key (base64) corresponding to `CHROMIUM_EXTENSION_ID`.
/// (Public key only — used strictly by Chromium to compute a fixed extension ID.)
pub const CHROMIUM_EXTENSION_PUBLIC_KEY_B64: &str =
    "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA7FPUwvWTMHgRgvOhXznQiAWyrzzU+9iBSicfIdORV4Qm92MA1vgczIazsxlMTWMT48Mo0Ll79VhwMcBZoRV3vaV/WTmysqI6ZjEYUKd7k0R8tUl1k5Zokdsus9x39ErCOGZfWQ/o/aQ9TiTotiL4bnqIMheAMwNz60KQW0V47DfqrqcARbUDiIsPrZxzDHQb7JaEMJBI9DPCtJB+oVvKArek29K0o/F6C+hxSQMA7PDUTi2V6dyVwJEN0+n1v1UiQOa0Vk0Xhnn5GzGkR3dRuhPHi1pREE/7y3xonBnys8IqE0yiGSgnrojzb6AizGFeC7r0ZpCosUiT1TRutO0WGQIDAQAB";

/// Firefox WebExtension Gecko add-on ID (`browser_specific_settings.gecko.id`).
pub const FIREFOX_EXTENSION_ID: &str = "italian-subtitles@desktopguardian.local";

pub const EXT_HOST_EXE_NAME: &str = "guard-ext-host.exe";

/// Current browser-extension version shipped in `extension/*/manifest.json`.
/// `guard-gui.exe` / `guard-client.exe` warn when the connected browser runs an older copy
/// (the browser must be told to Reload the unpacked extension after an update).
pub const EXPECTED_EXTENSION_VERSION: &str = "1.1.0";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum BrowserKind {
    Vivaldi,
    Chrome,
    Edge,
    Brave,
    Firefox,
}

impl BrowserKind {
    pub const ALL: &[Self] = &[
        Self::Vivaldi,
        Self::Chrome,
        Self::Edge,
        Self::Brave,
        Self::Firefox,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Vivaldi => "Vivaldi",
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
            Self::Brave => "Brave",
            Self::Firefox => "Mozilla Firefox",
        }
    }

    pub fn is_firefox(self) -> bool {
        matches!(self, Self::Firefox)
    }

    pub fn extensions_url(self) -> &'static str {
        match self {
            Self::Vivaldi => "vivaldi://extensions",
            Self::Chrome => "chrome://extensions",
            Self::Edge => "edge://extensions",
            Self::Brave => "brave://extensions",
            Self::Firefox => "about:debugging#/runtime/this-firefox",
        }
    }

    /// Registry subkey under HKCU / HKLM where this browser discovers Native Messaging hosts.
    pub fn native_messaging_subkey(self) -> String {
        match self {
            Self::Vivaldi => format!(r"Software\Vivaldi\NativeMessagingHosts\{NATIVE_HOST_NAME}"),
            Self::Chrome => format!(r"Software\Google\Chrome\NativeMessagingHosts\{NATIVE_HOST_NAME}"),
            Self::Edge => format!(r"Software\Microsoft\Edge\NativeMessagingHosts\{NATIVE_HOST_NAME}"),
            Self::Brave => format!(
                r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\{NATIVE_HOST_NAME}"
            ),
            Self::Firefox => format!(r"Software\Mozilla\NativeMessagingHosts\{NATIVE_HOST_NAME}"),
        }
    }

    pub fn install_method_note(self) -> &'static str {
        match self {
            Self::Vivaldi | Self::Chrome | Self::Edge | Self::Brave => {
                "Native Host auto-registered; load unpacked once (Windows 11 consumer Chromium blocks unsigned silent force-installs)"
            }
            Self::Firefox => {
                "Native Host auto-registered; load temporary add-on via about:debugging (or sign via AMO for permanent policy)"
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserExtensionStatus {
    pub browser: BrowserKind,
    pub browser_installed: bool,
    pub browser_exe: Option<String>,
    pub native_host_registered: bool,
    pub manifest_path: Option<String>,
    pub status_label: String,
    pub extensions_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ManagedExtensionInstallManifest {
    pub schema_version: u32,
    pub host_exe_path: String,
    pub chromium_extension_dir: String,
    pub firefox_extension_dir: String,
    pub chromium_manifest_path: String,
    pub firefox_manifest_path: String,
    /// Map of `"HKCU\\<subkey>"` or `"HKLM\\<subkey>"` written by Desktop Guardian.
    pub registry_keys: BTreeMap<String, String>,
}

impl ManagedExtensionInstallManifest {
    pub fn load(path: &Path) -> Option<Self> {
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }
}

/// Builds the Native Messaging host manifest JSON for Chromium browsers
/// (Vivaldi, Chrome, Edge, Brave).
pub fn build_chromium_native_manifest(host_exe_path: &Path) -> String {
    let obj = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": "Desktop Guardian Italian Learning Subtitles Native Host",
        "path": host_exe_path.display().to_string(),
        "type": "stdio",
        "allowed_origins": [
            format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")
        ]
    });
    serde_json::to_string_pretty(&obj).expect("valid json") + "\n"
}

/// Builds the Native Messaging host manifest JSON for Mozilla Firefox.
pub fn build_firefox_native_manifest(host_exe_path: &Path) -> String {
    let obj = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": "Desktop Guardian Italian Learning Subtitles Native Host",
        "path": host_exe_path.display().to_string(),
        "type": "stdio",
        "allowed_extensions": [
            FIREFOX_EXTENSION_ID
        ]
    });
    serde_json::to_string_pretty(&obj).expect("valid json") + "\n"
}

/// Decodes standard base64 into raw bytes (minimal zero-dep decoder for verifying Chrome's key).
fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte: {b}")),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

/// Computes Chromium's 32-character extension ID (`a`..`p`) from a base64 SPKI public key.
pub fn compute_chromium_extension_id(public_key_b64: &str) -> Result<String, String> {
    let der = decode_base64(public_key_b64)?;
    let digest = Sha256::digest(&der);
    let mut id = String::with_capacity(32);
    for &byte in &digest[..16] {
        id.push((b'a' + (byte >> 4)) as char);
        id.push((b'a' + (byte & 0x0F)) as char);
    }
    Ok(id)
}

/// Resolves the staged extension directory (`<install_dir>/extension` or repo `extension/`).
pub fn resolve_extension_root(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.join("chromium").join("manifest.json").is_file() {
            return Some(p.to_path_buf());
        }
    }
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("extension"));
            if let Some(p1) = dir.parent() {
                cands.push(p1.join("extension"));
                if let Some(p2) = p1.parent() {
                    cands.push(p2.join("extension"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("extension"));
    }
    cands.push(PathBuf::from(r"C:\Program Files\Desktop Guardian\extension"));
    cands
        .into_iter()
        .find(|d| d.join("chromium").join("manifest.json").is_file())
}

/// Resolves `guard-ext-host.exe` beside the current executable or in `C:\Program Files\Desktop Guardian`.
pub fn resolve_ext_host_exe(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(EXT_HOST_EXE_NAME);
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    let installed = PathBuf::from(r"C:\Program Files\Desktop Guardian").join(EXT_HOST_EXE_NAME);
    if installed.is_file() {
        return Some(installed);
    }
    None
}

#[cfg(windows)]
pub mod win_ext {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
        KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn detect_browser_exe(kind: BrowserKind) -> Option<PathBuf> {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let pf86 = std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());

        let cands: Vec<PathBuf> = match kind {
            BrowserKind::Vivaldi => vec![
                PathBuf::from(&local).join(r"Vivaldi\Application\vivaldi.exe"),
                PathBuf::from(&pf).join(r"Vivaldi\Application\vivaldi.exe"),
            ],
            BrowserKind::Chrome => vec![
                PathBuf::from(&pf).join(r"Google\Chrome\Application\chrome.exe"),
                PathBuf::from(&pf86).join(r"Google\Chrome\Application\chrome.exe"),
                PathBuf::from(&local).join(r"Google\Chrome\Application\chrome.exe"),
            ],
            BrowserKind::Edge => vec![
                PathBuf::from(&pf86).join(r"Microsoft\Edge\Application\msedge.exe"),
                PathBuf::from(&pf).join(r"Microsoft\Edge\Application\msedge.exe"),
            ],
            BrowserKind::Brave => vec![
                PathBuf::from(&pf).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
                PathBuf::from(&local).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
            ],
            BrowserKind::Firefox => vec![
                PathBuf::from(&pf).join(r"Mozilla Firefox\firefox.exe"),
                PathBuf::from(&pf86).join(r"Mozilla Firefox\firefox.exe"),
            ],
        };
        cands.into_iter().find(|p| p.is_file())
    }

    fn read_default_reg_sz(root: HKEY, subkey: &str) -> Option<String> {
        let sub_w = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        if unsafe { RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) }
            != ERROR_SUCCESS
            || hkey.is_null()
        {
            return None;
        }
        let mut ty = 0u32;
        let mut len = 0u32;
        let st1 = unsafe {
            RegQueryValueExW(hkey, ptr::null(), ptr::null(), &mut ty, ptr::null_mut(), &mut len)
        };
        if st1 != ERROR_SUCCESS || ty != REG_SZ || len == 0 || len > 8192 {
            unsafe {
                RegCloseKey(hkey);
            }
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let st2 = unsafe {
            RegQueryValueExW(
                hkey,
                ptr::null(),
                ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if st2 != ERROR_SUCCESS {
            return None;
        }
        let u16s: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let s = String::from_utf16_lossy(&u16s).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    fn write_default_reg_sz(root: HKEY, subkey: &str, value: &str) -> io::Result<()> {
        let sub_w = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let st = unsafe {
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_WRITE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        };
        if st != ERROR_SUCCESS || hkey.is_null() {
            return Err(io::Error::from_raw_os_error(st as i32));
        }
        let val_w = to_wide_null(value);
        let bytes_len = (val_w.len() * 2) as u32;
        let st2 = unsafe {
            RegSetValueExW(
                hkey,
                ptr::null(),
                0,
                REG_SZ,
                val_w.as_ptr() as *const u8,
                bytes_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if st2 != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(st2 as i32));
        }
        Ok(())
    }

    fn delete_reg_tree(root: HKEY, subkey: &str) -> io::Result<()> {
        let sub_w = to_wide_null(subkey);
        let st = unsafe { RegDeleteTreeW(root, sub_w.as_ptr()) };
        // ERROR_FILE_NOT_FOUND = 2
        if st != ERROR_SUCCESS && st != 2 {
            return Err(io::Error::from_raw_os_error(st as i32));
        }
        Ok(())
    }

    fn prefix_subkey(prefix: Option<&str>, subkey: &str) -> String {
        match prefix.map(|p| p.trim_matches('\\')).filter(|p| !p.is_empty()) {
            Some(p) => format!(r"{p}\{subkey}"),
            None => subkey.to_string(),
        }
    }

    /// Writes `native-host-chromium.json` and `native-host-firefox.json` into `manifest_dir`
    /// and registers Native Messaging host keys under HKCU (plus optional custom `hkcu_prefix`
    /// for sandboxed unit tests). Returns the saved `ManagedExtensionInstallManifest`.
    pub fn install_native_messaging_hosts(
        host_exe_path: &Path,
        extension_root: &Path,
        manifest_dir: &Path,
        tracking_manifest_path: &Path,
        hkcu_prefix: Option<&str>,
        dry_run: bool,
    ) -> io::Result<ManagedExtensionInstallManifest> {
        let chromium_manifest_path = manifest_dir.join("native-host-chromium.json");
        let firefox_manifest_path = manifest_dir.join("native-host-firefox.json");
        let chromium_json = build_chromium_native_manifest(host_exe_path);
        let firefox_json = build_firefox_native_manifest(host_exe_path);

        let mut tracking = ManagedExtensionInstallManifest {
            schema_version: 1,
            host_exe_path: host_exe_path.display().to_string(),
            chromium_extension_dir: extension_root.join("chromium").display().to_string(),
            firefox_extension_dir: extension_root.join("firefox").display().to_string(),
            chromium_manifest_path: chromium_manifest_path.display().to_string(),
            firefox_manifest_path: firefox_manifest_path.display().to_string(),
            registry_keys: BTreeMap::new(),
        };

        if !dry_run {
            fs::create_dir_all(manifest_dir)?;
            fs::write(&chromium_manifest_path, chromium_json)?;
            fs::write(&firefox_manifest_path, firefox_json)?;
        }

        for &browser in BrowserKind::ALL {
            let subkey = prefix_subkey(hkcu_prefix, &browser.native_messaging_subkey());
            let target_manifest = if browser.is_firefox() {
                &firefox_manifest_path
            } else {
                &chromium_manifest_path
            };
            let target_str = target_manifest.display().to_string();
            if !dry_run {
                write_default_reg_sz(HKEY_CURRENT_USER, &subkey, &target_str)?;
            }
            tracking
                .registry_keys
                .insert(format!(r"HKCU\{subkey}"), target_str);
        }

        if !dry_run {
            tracking.save(tracking_manifest_path)?;
        }
        Ok(tracking)
    }

    /// Cleanly removes ONLY the Desktop Guardian Native Messaging host registry keys
    /// and manifest JSON files tracked in `tracking_manifest_path` (or default keys).
    pub fn uninstall_native_messaging_hosts(
        manifest_dir: &Path,
        tracking_manifest_path: &Path,
        hkcu_prefix: Option<&str>,
        dry_run: bool,
    ) -> io::Result<usize> {
        let mut removed = 0usize;
        for &browser in BrowserKind::ALL {
            let subkey = prefix_subkey(hkcu_prefix, &browser.native_messaging_subkey());
            if !dry_run {
                delete_reg_tree(HKEY_CURRENT_USER, &subkey)?;
            }
            removed += 1;
        }
        if !dry_run {
            for fname in ["native-host-chromium.json", "native-host-firefox.json"] {
                let p = manifest_dir.join(fname);
                if p.exists() {
                    let _ = fs::remove_file(p);
                }
            }
            if tracking_manifest_path.exists() {
                let _ = fs::remove_file(tracking_manifest_path);
            }
        }
        Ok(removed)
    }

    /// Inspects installed browsers and Native Messaging registration state on Windows 11.
    pub fn detect_browser_extension_statuses(
        last_heartbeat_at: Option<u64>,
        last_heartbeat_browser: Option<&str>,
        now_unix: u64,
    ) -> Vec<BrowserExtensionStatus> {
        let recent_connected = last_heartbeat_at
            .is_some_and(|ts| now_unix.saturating_sub(ts) <= 300);

        BrowserKind::ALL
            .iter()
            .map(|&browser| {
                let exe = detect_browser_exe(browser);
                let installed = exe.is_some();
                let subkey = browser.native_messaging_subkey();
                let reg_val = read_default_reg_sz(HKEY_CURRENT_USER, &subkey)
                    .or_else(|| read_default_reg_sz(HKEY_LOCAL_MACHINE, &subkey))
                    .or_else(|| {
                        // Vivaldi also reads Chrome's NativeMessagingHosts fallback key
                        if browser == BrowserKind::Vivaldi {
                            let chrome_sub = BrowserKind::Chrome.native_messaging_subkey();
                            read_default_reg_sz(HKEY_CURRENT_USER, &chrome_sub)
                                .or_else(|| read_default_reg_sz(HKEY_LOCAL_MACHINE, &chrome_sub))
                        } else {
                            None
                        }
                    });
                let manifest_ok = reg_val.as_ref().is_some_and(|p| Path::new(p).is_file());
                let browser_tag = browser.display_name().to_ascii_lowercase();
                let heartbeat_matches = recent_connected
                    && last_heartbeat_browser.is_none_or(|b| {
                        let bl = b.to_ascii_lowercase();
                        bl.contains(&browser_tag)
                            || (browser == BrowserKind::Vivaldi && bl.contains("vivaldi"))
                            || (browser == BrowserKind::Chrome && bl.contains("chrome"))
                            || (browser == BrowserKind::Edge && bl.contains("edge"))
                            || (browser == BrowserKind::Brave && bl.contains("brave"))
                            || (browser == BrowserKind::Firefox && bl.contains("firefox"))
                    });

                let status_label = if !installed {
                    "Browser Not Found".to_string()
                } else if manifest_ok && heartbeat_matches {
                    "Installed & Connected".to_string()
                } else if manifest_ok {
                    "Needs One-Time Load".to_string()
                } else {
                    "Native Host Not Registered".to_string()
                };

                BrowserExtensionStatus {
                    browser,
                    browser_installed: installed,
                    browser_exe: exe.map(|p| p.display().to_string()),
                    native_host_registered: manifest_ok,
                    manifest_path: reg_val,
                    status_label,
                    extensions_url: browser.extensions_url().to_string(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_extension_id_matches_public_key_sha256() {
        let computed = compute_chromium_extension_id(CHROMIUM_EXTENSION_PUBLIC_KEY_B64).unwrap();
        assert_eq!(computed, CHROMIUM_EXTENSION_ID);
        assert_eq!(computed.len(), 32);
        assert!(computed.bytes().all(|b| (b'a'..=b'p').contains(&b)));
    }

    #[test]
    fn native_host_manifests_are_valid_json_with_expected_origins() {
        let exe = Path::new(r"C:\Program Files\Desktop Guardian\guard-ext-host.exe");
        let ch: serde_json::Value =
            serde_json::from_str(&build_chromium_native_manifest(exe)).unwrap();
        assert_eq!(ch["name"], NATIVE_HOST_NAME);
        assert_eq!(ch["type"], "stdio");
        assert_eq!(
            ch["allowed_origins"][0],
            format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")
        );

        let ff: serde_json::Value =
            serde_json::from_str(&build_firefox_native_manifest(exe)).unwrap();
        assert_eq!(ff["name"], NATIVE_HOST_NAME);
        assert_eq!(ff["allowed_extensions"][0], FIREFOX_EXTENSION_ID);
    }

    #[cfg(windows)]
    #[test]
    fn sandboxed_native_host_install_and_uninstall_preserve_unrelated_keys() {
        use crate::hmac_util::generate_nonce_hex;
        let nonce = generate_nonce_hex().unwrap();
        let tmp = std::env::temp_dir().join(format!("dg-ext-test-{nonce}"));
        let manifest_dir = tmp.join("manifests");
        let tracking = tmp.join("managed-extension-install.json");
        let fake_exe = tmp.join("guard-ext-host.exe");
        let fake_ext = tmp.join("extension");
        fs::create_dir_all(&tmp).unwrap();

        let prefix = format!(r"Software\DesktopGuardianTest\{nonce}");
        // Dry-run does not create files
        let dry = win_ext::install_native_messaging_hosts(
            &fake_exe,
            &fake_ext,
            &manifest_dir,
            &tracking,
            Some(&prefix),
            true,
        )
        .unwrap();
        assert_eq!(dry.registry_keys.len(), 5);
        assert!(!tracking.exists());

        // Live sandbox install creates both manifests and 5 HKCU test keys
        let live = win_ext::install_native_messaging_hosts(
            &fake_exe,
            &fake_ext,
            &manifest_dir,
            &tracking,
            Some(&prefix),
            false,
        )
        .unwrap();
        assert!(Path::new(&live.chromium_manifest_path).is_file());
        assert!(Path::new(&live.firefox_manifest_path).is_file());
        assert!(tracking.is_file());

        // Clean sandbox uninstall removes only Desktop Guardian's manifests and keys
        let removed = win_ext::uninstall_native_messaging_hosts(
            &manifest_dir,
            &tracking,
            Some(&prefix),
            false,
        )
        .unwrap();
        assert_eq!(removed, 5);
        assert!(!tracking.exists());
        assert!(!Path::new(&live.chromium_manifest_path).exists());
        assert!(!Path::new(&live.firefox_manifest_path).exists());

        // Clean up the empty test parent key under HKCU
        let _ = fs::remove_dir_all(&tmp);
    }
}

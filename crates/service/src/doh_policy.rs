use std::fmt;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyValue {
    String(&'static str),
    Dword(u32),
}

impl fmt::Display for PolicyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(s) => write!(f, "REG_SZ(\"{s}\")"),
            Self::Dword(v) => write!(f, "REG_DWORD({v})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DohPolicySpec {
    pub browser: &'static str,
    pub subkey: &'static str,
    pub value_name: &'static str,
    pub expected: PolicyValue,
}

/// Verified Windows Group Policy registry keys to disable DNS-over-HTTPS (DoH)
/// across supported browsers:
/// - Chrome:  `HKLM\SOFTWARE\Policies\Google\Chrome\DnsOverHttpsMode = "off"`
/// - Edge:    `HKLM\SOFTWARE\Policies\Microsoft\Edge\DnsOverHttpsMode = "off"`
/// - Brave:   `HKLM\SOFTWARE\Policies\BraveSoftware\Brave\DnsOverHttpsMode = "off"`
///            `HKLM\SOFTWARE\Policies\BraveSoftware\Brave\TorDisabled = 1`
/// - Vivaldi: `HKLM\SOFTWARE\Policies\Vivaldi\DnsOverHttpsMode = "off"`
/// - Firefox: `HKLM\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS\Enabled = 0`
///            `HKLM\SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS\Locked = 1`
pub const DOH_POLICIES: &[DohPolicySpec] = &[
    DohPolicySpec {
        browser: "Chrome",
        subkey: r"SOFTWARE\Policies\Google\Chrome",
        value_name: "DnsOverHttpsMode",
        expected: PolicyValue::String("off"),
    },
    DohPolicySpec {
        browser: "Edge",
        subkey: r"SOFTWARE\Policies\Microsoft\Edge",
        value_name: "DnsOverHttpsMode",
        expected: PolicyValue::String("off"),
    },
    DohPolicySpec {
        browser: "Brave",
        subkey: r"SOFTWARE\Policies\BraveSoftware\Brave",
        value_name: "DnsOverHttpsMode",
        expected: PolicyValue::String("off"),
    },
    DohPolicySpec {
        browser: "Brave",
        subkey: r"SOFTWARE\Policies\BraveSoftware\Brave",
        value_name: "TorDisabled",
        expected: PolicyValue::Dword(1),
    },
    DohPolicySpec {
        browser: "Vivaldi",
        subkey: r"SOFTWARE\Policies\Vivaldi",
        value_name: "DnsOverHttpsMode",
        expected: PolicyValue::String("off"),
    },
    DohPolicySpec {
        browser: "Firefox",
        subkey: r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS",
        value_name: "Enabled",
        expected: PolicyValue::Dword(0),
    },
    DohPolicySpec {
        browser: "Firefox",
        subkey: r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS",
        value_name: "Locked",
        expected: PolicyValue::Dword(1),
    },
];

const CHROMIUM_POLICY_BROWSERS: &[(&str, &str)] = &[
    ("Chrome", r"SOFTWARE\Policies\Google\Chrome"),
    ("Edge", r"SOFTWARE\Policies\Microsoft\Edge"),
    ("Brave", r"SOFTWARE\Policies\BraveSoftware\Brave"),
    ("Vivaldi", r"SOFTWARE\Policies\Vivaldi"),
];

/// Verified Chromium Group Policy registry keys for opt-in SafeSearch and
/// strictly opt-in YouTube Restricted Mode (`Some(1)` Moderate / `Some(2)` Strict;
/// `None` omits `ForceYouTubeRestrict` completely).
///
/// Explicit honesty note: Mozilla Firefox does NOT provide native
/// `ForceGoogleSafeSearch` or `ForceYouTubeRestrict` enterprise policy keys;
/// Firefox SafeSearch relies on DNS-level filtering (`-EnableSafeDns`) paired
/// with Firefox's locked DoH-disable policy above.
pub fn build_safesearch_policies(youtube_restrict_level: Option<u32>) -> Vec<DohPolicySpec> {
    let mut specs = Vec::with_capacity(CHROMIUM_POLICY_BROWSERS.len() * 2);
    for &(browser, subkey) in CHROMIUM_POLICY_BROWSERS {
        specs.push(DohPolicySpec {
            browser,
            subkey,
            value_name: "ForceGoogleSafeSearch",
            expected: PolicyValue::Dword(1),
        });
        if let Some(level) = youtube_restrict_level {
            let yt = if level == 1 { 1 } else { 2 };
            specs.push(DohPolicySpec {
                browser,
                subkey,
                value_name: "ForceYouTubeRestrict",
                expected: PolicyValue::Dword(yt),
            });
        }
    }
    specs
}

fn cleanup_youtube_restrict_with_backend(
    backend: &mut dyn RegistryBackend,
    hive: RegistryHive,
    key_prefix: &str,
) -> usize {
    let mut removed = 0usize;
    for &(_browser, subkey) in CHROMIUM_POLICY_BROWSERS {
        let path = DohPolicyManager::full_subkey(key_prefix, subkey);
        if let Ok(true) = backend.delete_value(hive, &path, "ForceYouTubeRestrict") {
            removed += 1;
        }
    }
    removed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryHive {
    LocalMachine,
    CurrentUser,
}

impl RegistryHive {
    pub fn label(self) -> &'static str {
        match self {
            Self::LocalMachine => "HKLM",
            Self::CurrentUser => "HKCU",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DohMode {
    DryRun,
    Live {
        hive: RegistryHive,
        /// Optional prefix prepended to each `subkey` (used for safe non-elevated
        /// testing under `HKCU\Software\DesktopGuardianTest\...`).
        key_prefix: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DohSyncReport {
    pub dry_run: bool,
    pub paused: bool,
    pub checked: usize,
    pub unchanged: usize,
    pub updated: Vec<String>,
    pub errors: Vec<String>,
}

impl DohSyncReport {
    pub fn summary(&self) -> String {
        if self.dry_run {
            return format!(
                "dry-run ({} browser DoH policy value(s) configured, not written)",
                self.checked
            );
        }
        if self.paused {
            return "paused (enforcement suspended)".to_string();
        }
        if !self.errors.is_empty() {
            return format!(
                "errors ({} ok, {} updated, {} error(s))",
                self.unchanged,
                self.updated.len(),
                self.errors.len()
            );
        }
        if self.updated.is_empty() {
            format!("in-sync ({} value(s) verified)", self.unchanged)
        } else {
            format!(
                "updated ({} restored: {}, {} unchanged)",
                self.updated.len(),
                self.updated.join(", "),
                self.unchanged
            )
        }
    }
}

pub struct DohPolicyManager {
    mode: DohMode,
    enforce_safesearch: bool,
    youtube_restrict_level: Option<u32>,
    last_status: String,
    last_safesearch_status: String,
}

impl DohPolicyManager {
    pub fn dry_run() -> Self {
        Self {
            mode: DohMode::DryRun,
            enforce_safesearch: false,
            youtube_restrict_level: None,
            last_status: format!(
                "dry-run ({} browser DoH policy value(s) configured, not written)",
                DOH_POLICIES.len()
            ),
            last_safesearch_status: "disabled (pass --enforce-safesearch to enable)".to_string(),
        }
    }

    pub fn live_hklm() -> Self {
        Self {
            mode: DohMode::Live {
                hive: RegistryHive::LocalMachine,
                key_prefix: String::new(),
            },
            enforce_safesearch: false,
            youtube_restrict_level: None,
            last_status: "pending initial sync".to_string(),
            last_safesearch_status: "disabled (pass --enforce-safesearch to enable)".to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn live_with_prefix(hive: RegistryHive, key_prefix: impl Into<String>) -> Self {
        Self {
            mode: DohMode::Live {
                hive,
                key_prefix: key_prefix.into(),
            },
            enforce_safesearch: false,
            youtube_restrict_level: None,
            last_status: "pending initial sync".to_string(),
            last_safesearch_status: "disabled (pass --enforce-safesearch to enable)".to_string(),
        }
    }

    pub fn with_safesearch(mut self, enabled: bool, youtube_restrict_level: Option<u32>) -> Self {
        self.enforce_safesearch = enabled;
        self.youtube_restrict_level = youtube_restrict_level.map(|lvl| if lvl == 1 { 1 } else { 2 });
        if enabled {
            let yt_label = match self.youtube_restrict_level {
                Some(lvl) => lvl.to_string(),
                None => "off".to_string(),
            };
            self.last_safesearch_status = match self.mode {
                DohMode::DryRun => format!(
                    "dry-run (Chromium ForceGoogleSafeSearch=1, YT={yt_label}; Firefox uses SafeDNS)"
                ),
                DohMode::Live { .. } => "pending initial sync".to_string(),
            };
        }
        self
    }

    pub fn mode(&self) -> &DohMode {
        &self.mode
    }

    pub fn last_status(&self) -> &str {
        &self.last_status
    }

    pub fn last_safesearch_status(&self) -> &str {
        &self.last_safesearch_status
    }

    fn full_subkey(key_prefix: &str, subkey: &str) -> String {
        let trimmed = key_prefix.trim_matches('\\');
        if trimmed.is_empty() {
            subkey.to_string()
        } else {
            format!(r"{trimmed}\{subkey}")
        }
    }

    /// Checks and enforces all configured browser DoH disable policies (and
    /// opt-in Chromium SafeSearch / YouTube Restricted Mode policies).
    ///
    /// When `paused` is `true`, enforcement is skipped (existing values are left
    /// intact until the pause expires).
    pub fn check_and_enforce(&mut self, paused: bool) -> DohSyncReport {
        let report = match &self.mode {
            DohMode::DryRun => DohSyncReport {
                dry_run: true,
                paused,
                checked: DOH_POLICIES.len(),
                unchanged: 0,
                updated: Vec::new(),
                errors: Vec::new(),
            },
            DohMode::Live { hive, key_prefix } => {
                if paused {
                    DohSyncReport {
                        dry_run: false,
                        paused: true,
                        checked: 0,
                        unchanged: 0,
                        updated: Vec::new(),
                        errors: Vec::new(),
                    }
                } else {
                    enforce_live(*hive, key_prefix)
                }
            }
        };

        self.last_status = report.summary();

        if self.enforce_safesearch {
            let ss_specs = build_safesearch_policies(self.youtube_restrict_level);
            let mut yt_removed = 0usize;
            let ss_report = match &self.mode {
                DohMode::DryRun => DohSyncReport {
                    dry_run: true,
                    paused,
                    checked: ss_specs.len(),
                    unchanged: 0,
                    updated: Vec::new(),
                    errors: Vec::new(),
                },
                DohMode::Live { hive, key_prefix } => {
                    if paused {
                        DohSyncReport {
                            dry_run: false,
                            paused: true,
                            checked: 0,
                            unchanged: 0,
                            updated: Vec::new(),
                            errors: Vec::new(),
                        }
                    } else {
                        let mut backend = WinRegBackend;
                        if self.youtube_restrict_level.is_none() {
                            yt_removed =
                                cleanup_youtube_restrict_with_backend(&mut backend, *hive, key_prefix);
                        }
                        enforce_specs_with_backend(&mut backend, *hive, key_prefix, &ss_specs)
                    }
                }
            };
            let yt_label = match self.youtube_restrict_level {
                Some(lvl) => lvl.to_string(),
                None => "off".to_string(),
            };
            let cleanup_note = if yt_removed > 0 {
                format!(", removed {yt_removed} ForceYouTubeRestrict")
            } else {
                String::new()
            };
            self.last_safesearch_status = format!(
                "{} (Chromium only; YT={yt_label}{cleanup_note})",
                ss_report.summary(),
            );
        }

        report
    }

    /// Removes the managed DoH policy values (used by tests and future clean uninstall).
    #[allow(dead_code)]
    pub fn remove_policies(&self) -> io::Result<usize> {
        let (hive, key_prefix) = match &self.mode {
            DohMode::DryRun => return Ok(0),
            DohMode::Live { hive, key_prefix } => (*hive, key_prefix.as_str()),
        };

        let mut removed = 0usize;
        for spec in DOH_POLICIES {
            let path = Self::full_subkey(key_prefix, spec.subkey);
            if reg::delete_value(hive, &path, spec.value_name)? {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ReadValue {
    String(String),
    Dword(u32),
    Other,
}

trait RegistryBackend {
    fn read_value(
        &self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
    ) -> io::Result<Option<ReadValue>>;
    fn write_value(
        &mut self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
        value: &PolicyValue,
    ) -> io::Result<()>;
    #[allow(dead_code)]
    fn delete_value(
        &mut self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
    ) -> io::Result<bool>;
}

struct WinRegBackend;

impl RegistryBackend for WinRegBackend {
    fn read_value(
        &self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
    ) -> io::Result<Option<ReadValue>> {
        reg::read_value(hive, subkey, value_name)
    }

    fn write_value(
        &mut self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
        value: &PolicyValue,
    ) -> io::Result<()> {
        reg::write_value(hive, subkey, value_name, value)
    }

    fn delete_value(
        &mut self,
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
    ) -> io::Result<bool> {
        reg::delete_value(hive, subkey, value_name)
    }
}

fn enforce_specs_with_backend(
    backend: &mut dyn RegistryBackend,
    hive: RegistryHive,
    key_prefix: &str,
    specs: &[DohPolicySpec],
) -> DohSyncReport {
    let mut unchanged = 0usize;
    let mut updated = Vec::new();
    let mut errors = Vec::new();

    for spec in specs {
        let path = DohPolicyManager::full_subkey(key_prefix, spec.subkey);
        let label = format!("{}:{}", spec.browser, spec.value_name);

        let matches = match backend.read_value(hive, &path, spec.value_name) {
            Ok(Some(existing)) => match (&existing, &spec.expected) {
                (ReadValue::String(cur), PolicyValue::String(exp)) => cur == exp,
                (ReadValue::Dword(cur), PolicyValue::Dword(exp)) => cur == exp,
                _ => false,
            },
            Ok(None) => false,
            Err(e) => {
                errors.push(format!("{label} read failed ({}\\{path}): {e}", hive.label()));
                continue;
            }
        };

        if matches {
            unchanged += 1;
            continue;
        }

        match backend.write_value(hive, &path, spec.value_name, &spec.expected) {
            Ok(()) => updated.push(label),
            Err(e) => errors.push(format!("{label} write failed ({}\\{path}): {e}", hive.label())),
        }
    }

    DohSyncReport {
        dry_run: false,
        paused: false,
        checked: specs.len(),
        unchanged,
        updated,
        errors,
    }
}

fn enforce_with_backend(
    backend: &mut dyn RegistryBackend,
    hive: RegistryHive,
    key_prefix: &str,
) -> DohSyncReport {
    enforce_specs_with_backend(backend, hive, key_prefix, DOH_POLICIES)
}

fn enforce_live(hive: RegistryHive, key_prefix: &str) -> DohSyncReport {
    let mut backend = WinRegBackend;
    enforce_with_backend(&mut backend, hive, key_prefix)
}

#[cfg(windows)]
mod reg {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
        KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    use super::{PolicyValue, ReadValue, RegistryHive};

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn hive_handle(hive: RegistryHive) -> HKEY {
        match hive {
            RegistryHive::LocalMachine => HKEY_LOCAL_MACHINE,
            RegistryHive::CurrentUser => HKEY_CURRENT_USER,
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn read_value(
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
    ) -> io::Result<Option<ReadValue>> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                hive_handle(hive),
                subkey_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let guard = RegKeyGuard(hkey);

        let name_w = to_wide_null(value_name);
        let mut val_type: u32 = 0;
        let mut data_len: u32 = 0;
        let status = unsafe {
            RegQueryValueExW(
                guard.0,
                name_w.as_ptr(),
                ptr::null(),
                &mut val_type,
                ptr::null_mut(),
                &mut data_len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }

        let mut buf = vec![0u8; data_len as usize];
        let status = unsafe {
            RegQueryValueExW(
                guard.0,
                name_w.as_ptr(),
                ptr::null(),
                &mut val_type,
                buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        buf.truncate(data_len as usize);

        match val_type {
            REG_DWORD if buf.len() == 4 => {
                let v = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                Ok(Some(ReadValue::Dword(v)))
            }
            REG_SZ => {
                let u16s: Vec<u16> = buf
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&ch| ch != 0)
                    .collect();
                Ok(Some(ReadValue::String(String::from_utf16_lossy(&u16s))))
            }
            _ => Ok(Some(ReadValue::Other)),
        }
    }

    pub fn write_value(
        hive: RegistryHive,
        subkey: &str,
        value_name: &str,
        value: &PolicyValue,
    ) -> io::Result<()> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                hive_handle(hive),
                subkey_w.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let guard = RegKeyGuard(hkey);

        let name_w = to_wide_null(value_name);
        let status = match value {
            PolicyValue::String(s) => {
                let wide = to_wide_null(s);
                let bytes_len = (wide.len() * std::mem::size_of::<u16>()) as u32;
                unsafe {
                    RegSetValueExW(
                        guard.0,
                        name_w.as_ptr(),
                        0,
                        REG_SZ,
                        wide.as_ptr() as *const u8,
                        bytes_len,
                    )
                }
            }
            PolicyValue::Dword(v) => {
                let bytes = v.to_le_bytes();
                unsafe {
                    RegSetValueExW(
                        guard.0,
                        name_w.as_ptr(),
                        0,
                        REG_DWORD,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    )
                }
            }
        };

        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn delete_value(hive: RegistryHive, subkey: &str, value_name: &str) -> io::Result<bool> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                hive_handle(hive),
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let guard = RegKeyGuard(hkey);

        let name_w = to_wide_null(value_name);
        let status = unsafe { RegDeleteValueW(guard.0, name_w.as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(true)
    }

    #[cfg(test)]
    pub fn delete_tree(hive: RegistryHive, subkey: &str) {
        use windows_sys::Win32::System::Registry::RegDeleteTreeW;
        let subkey_w = to_wide_null(subkey);
        unsafe {
            let _ = RegDeleteTreeW(hive_handle(hive), subkey_w.as_ptr());
        }
    }
}

#[cfg(not(windows))]
mod reg {
    use std::io;

    use super::{PolicyValue, ReadValue, RegistryHive};

    pub fn read_value(_: RegistryHive, _: &str, _: &str) -> io::Result<Option<ReadValue>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "registry policies are only supported on Windows",
        ))
    }

    pub fn write_value(_: RegistryHive, _: &str, _: &str, _: &PolicyValue) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "registry policies are only supported on Windows",
        ))
    }

    pub fn delete_value(_: RegistryHive, _: &str, _: &str) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "registry policies are only supported on Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_does_not_write_policies() {
        let mut mgr = DohPolicyManager::dry_run();
        let report = mgr.check_and_enforce(false);
        assert!(report.dry_run);
        assert_eq!(report.checked, 7);
        assert!(report.updated.is_empty());
        assert!(report.errors.is_empty());
    }

    #[test]
    fn mock_backend_enforces_all_five_browsers_and_restores_tamper() {
        use std::collections::HashMap;

        struct MockReg {
            data: HashMap<(String, String), ReadValue>,
        }

        impl RegistryBackend for MockReg {
            fn read_value(
                &self,
                _hive: RegistryHive,
                subkey: &str,
                value_name: &str,
            ) -> io::Result<Option<ReadValue>> {
                let v = self
                    .data
                    .get(&(subkey.to_string(), value_name.to_string()))
                    .map(|val| match val {
                        ReadValue::String(s) => ReadValue::String(s.clone()),
                        ReadValue::Dword(d) => ReadValue::Dword(*d),
                        ReadValue::Other => ReadValue::Other,
                    });
                Ok(v)
            }

            fn write_value(
                &mut self,
                _hive: RegistryHive,
                subkey: &str,
                value_name: &str,
                value: &PolicyValue,
            ) -> io::Result<()> {
                let stored = match value {
                    PolicyValue::String(s) => ReadValue::String((*s).to_string()),
                    PolicyValue::Dword(d) => ReadValue::Dword(*d),
                };
                self.data
                    .insert((subkey.to_string(), value_name.to_string()), stored);
                Ok(())
            }

            fn delete_value(
                &mut self,
                _hive: RegistryHive,
                subkey: &str,
                value_name: &str,
            ) -> io::Result<bool> {
                Ok(self
                    .data
                    .remove(&(subkey.to_string(), value_name.to_string()))
                    .is_some())
            }
        }

        let mut backend = MockReg {
            data: HashMap::new(),
        };

        // First enforce writes all 7 values across Chrome, Edge, Brave (+TorDisabled), Vivaldi, Firefox
        let r1 = enforce_with_backend(&mut backend, RegistryHive::LocalMachine, "");
        assert!(r1.errors.is_empty());
        assert_eq!(r1.updated.len(), 7);
        assert_eq!(r1.unchanged, 0);

        // Verify exact verified HKLM policy paths and values
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Microsoft\Edge".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\BraveSoftware\Brave".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\BraveSoftware\Brave".into(), "TorDisabled".into())),
            Some(&ReadValue::Dword(1))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Vivaldi".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS".into(), "Enabled".into())),
            Some(&ReadValue::Dword(0))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS".into(), "Locked".into())),
            Some(&ReadValue::Dword(1))
        );

        // Second pass is idempotent
        let r2 = enforce_with_backend(&mut backend, RegistryHive::LocalMachine, "");
        assert_eq!(r2.unchanged, 7);
        assert!(r2.updated.is_empty());

        // Tamper Chrome, Brave TorDisabled & Firefox Locked -> detected and restored
        backend.data.insert(
            (r"SOFTWARE\Policies\Google\Chrome".into(), "DnsOverHttpsMode".into()),
            ReadValue::String("secure".into()),
        );
        backend.data.insert(
            (r"SOFTWARE\Policies\BraveSoftware\Brave".into(), "TorDisabled".into()),
            ReadValue::Dword(0),
        );
        backend.data.insert(
            (r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS".into(), "Locked".into()),
            ReadValue::Dword(0),
        );
        let r3 = enforce_with_backend(&mut backend, RegistryHive::LocalMachine, "");
        assert_eq!(r3.updated.len(), 3);
        assert!(r3.updated.contains(&"Chrome:DnsOverHttpsMode".to_string()));
        assert!(r3.updated.contains(&"Brave:TorDisabled".to_string()));
        assert!(r3.updated.contains(&"Firefox:Locked".to_string()));
        assert_eq!(r3.unchanged, 4);
    }

    #[test]
    fn mock_backend_enforces_safesearch_on_chromium_only() {
        use std::collections::HashMap;

        struct MockReg {
            data: HashMap<(String, String), ReadValue>,
        }
        impl RegistryBackend for MockReg {
            fn read_value(&self, _: RegistryHive, subkey: &str, name: &str) -> io::Result<Option<ReadValue>> {
                Ok(self.data.get(&(subkey.to_string(), name.to_string())).map(|v| match v {
                    ReadValue::String(s) => ReadValue::String(s.clone()),
                    ReadValue::Dword(d) => ReadValue::Dword(*d),
                    ReadValue::Other => ReadValue::Other,
                }))
            }
            fn write_value(&mut self, _: RegistryHive, subkey: &str, name: &str, value: &PolicyValue) -> io::Result<()> {
                let stored = match value {
                    PolicyValue::String(s) => ReadValue::String((*s).to_string()),
                    PolicyValue::Dword(d) => ReadValue::Dword(*d),
                };
                self.data.insert((subkey.to_string(), name.to_string()), stored);
                Ok(())
            }
            fn delete_value(&mut self, _: RegistryHive, subkey: &str, name: &str) -> io::Result<bool> {
                Ok(self.data.remove(&(subkey.to_string(), name.to_string())).is_some())
            }
        }

        // SafeSearch only (default YT = None) -> 4 values, zero ForceYouTubeRestrict, zero Firefox
        let mut backend = MockReg { data: HashMap::new() };
        backend.data.insert(
            (r"SOFTWARE\Policies\Vivaldi".into(), "ForceYouTubeRestrict".into()),
            ReadValue::Dword(2),
        );
        let removed = cleanup_youtube_restrict_with_backend(&mut backend, RegistryHive::LocalMachine, "");
        assert_eq!(removed, 1);
        assert!(!backend
            .data
            .contains_key(&(r"SOFTWARE\Policies\Vivaldi".into(), "ForceYouTubeRestrict".into())));

        let ss_only = build_safesearch_policies(None);
        let r_ss = enforce_specs_with_backend(&mut backend, RegistryHive::LocalMachine, "", &ss_only);
        assert_eq!(r_ss.updated.len(), 4);
        assert!(backend.data.keys().all(|(k, _)| !k.contains("Mozilla")));
        assert!(backend.data.keys().all(|(_, n)| n != "ForceYouTubeRestrict"));

        // Opt-in YT = Some(2) -> 8 values (4 Chromium * 2)
        let mut backend2 = MockReg { data: HashMap::new() };
        let specs = build_safesearch_policies(Some(2));
        let r = enforce_specs_with_backend(&mut backend2, RegistryHive::LocalMachine, "", &specs);
        assert_eq!(r.updated.len(), 8);
        assert!(backend2.data.keys().all(|(k, _)| !k.contains("Mozilla")));
        assert_eq!(
            backend2.data.get(&(r"SOFTWARE\Policies\Vivaldi".into(), "ForceGoogleSafeSearch".into())),
            Some(&ReadValue::Dword(1))
        );
        assert_eq!(
            backend2.data.get(&(r"SOFTWARE\Policies\Vivaldi".into(), "ForceYouTubeRestrict".into())),
            Some(&ReadValue::Dword(2))
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "writes and deletes HKCU\\Software\\DesktopGuardianTest\\<nonce>; run with --ignored outside sandbox"]
    fn hkcu_sandbox_enforce_idempotent_and_restores_tamper() {
        use shared::hmac_util::generate_nonce_hex;

        let nonce = generate_nonce_hex().unwrap();
        let prefix = format!(r"Software\DesktopGuardianTest\{nonce}");

        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                reg::delete_tree(RegistryHive::CurrentUser, &self.0);
            }
        }
        let _cleanup = Cleanup(prefix.clone());

        let mut mgr = DohPolicyManager::live_with_prefix(RegistryHive::CurrentUser, &prefix);

        // Initial apply writes all 7 values (Chrome, Edge, Brave+TorDisabled, Vivaldi, Firefox Enabled+Locked)
        let r1 = mgr.check_and_enforce(false);
        assert!(r1.errors.is_empty(), "unexpected errors: {:?}", r1.errors);
        assert_eq!(r1.updated.len(), 7);
        assert_eq!(r1.unchanged, 0);

        // Second apply is idempotent
        let r2 = mgr.check_and_enforce(false);
        assert!(r2.errors.is_empty());
        assert!(r2.updated.is_empty());
        assert_eq!(r2.unchanged, 7);

        // Tamper Chrome DnsOverHttpsMode and Firefox Locked
        let chrome_path = DohPolicyManager::full_subkey(&prefix, r"SOFTWARE\Policies\Google\Chrome");
        let ff_path =
            DohPolicyManager::full_subkey(&prefix, r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS");
        reg::write_value(
            RegistryHive::CurrentUser,
            &chrome_path,
            "DnsOverHttpsMode",
            &PolicyValue::String("secure"),
        )
        .unwrap();
        reg::write_value(
            RegistryHive::CurrentUser,
            &ff_path,
            "Locked",
            &PolicyValue::Dword(0),
        )
        .unwrap();

        // While paused, enforcement skips restoration
        let r_paused = mgr.check_and_enforce(true);
        assert!(r_paused.paused);
        assert!(r_paused.updated.is_empty());

        // When resumed, both tampered values are detected and restored
        let r3 = mgr.check_and_enforce(false);
        assert!(r3.errors.is_empty());
        assert_eq!(r3.updated.len(), 2);
        assert!(r3.updated.contains(&"Chrome:DnsOverHttpsMode".to_string()));
        assert!(r3.updated.contains(&"Firefox:Locked".to_string()));
        assert_eq!(r3.unchanged, 5);

        // Confirm final registry values directly
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &chrome_path, "DnsOverHttpsMode").unwrap(),
            Some(ReadValue::String("off".to_string()))
        );
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &ff_path, "Enabled").unwrap(),
            Some(ReadValue::Dword(0))
        );
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &ff_path, "Locked").unwrap(),
            Some(ReadValue::Dword(1))
        );

        // Clean removal helper removes all 7 values
        assert_eq!(mgr.remove_policies().unwrap(), 7);
    }
}

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use shared::url_path::{
    normalize_url_path, to_chromium_url_pattern, to_firefox_match_pattern,
    MAX_URL_BLOCKLIST_ENTRIES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlListFormat {
    Chromium,
    FirefoxWebExtension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlBlocklistTarget {
    pub browser: &'static str,
    pub subkey: &'static str,
    pub format: UrlListFormat,
}

/// Verified browser URL-path blocklist registry subkeys (all numbered `REG_SZ`
/// values `1`, `2`, ..., up to 1,000 entries).
///
/// Note: verify Vivaldi's `URLBlocklist` support live at `vivaldi://policy`.
pub const URL_BLOCKLIST_TARGETS: &[UrlBlocklistTarget] = &[
    UrlBlocklistTarget {
        browser: "Chrome",
        subkey: r"SOFTWARE\Policies\Google\Chrome\URLBlocklist",
        format: UrlListFormat::Chromium,
    },
    UrlBlocklistTarget {
        browser: "Edge",
        subkey: r"SOFTWARE\Policies\Microsoft\Edge\URLBlocklist",
        format: UrlListFormat::Chromium,
    },
    UrlBlocklistTarget {
        browser: "Brave",
        subkey: r"SOFTWARE\Policies\BraveSoftware\Brave\URLBlocklist",
        format: UrlListFormat::Chromium,
    },
    UrlBlocklistTarget {
        browser: "Vivaldi",
        subkey: r"SOFTWARE\Policies\Vivaldi\URLBlocklist",
        format: UrlListFormat::Chromium,
    },
    UrlBlocklistTarget {
        browser: "Firefox",
        subkey: r"SOFTWARE\Policies\Mozilla\Firefox\WebsiteFilter\Block",
        format: UrlListFormat::FirefoxWebExtension,
    },
];

/// Tracks ONLY the registry value names written by Desktop Guardian under each
/// `URLBlocklist` / `WebsiteFilter\Block` subkey so pause and uninstall never
/// touch unrelated pre-existing admin policies.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedUrlManifest {
    pub schema_version: u32,
    pub entries: BTreeMap<String, Vec<String>>,
}

impl ManagedUrlManifest {
    pub fn load(path: &Path) -> Self {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<Self>(&raw) {
                return parsed;
            }
        }
        Self {
            schema_version: 1,
            entries: BTreeMap::new(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        crate::hosts_manager::write_atomic(path, json.as_bytes())
    }
}

fn sync_url_blocklist_with_backend(
    backend: &mut dyn RegistryBackend,
    hive: RegistryHive,
    key_prefix: &str,
    blocked_paths: &[String],
    manifest: &mut ManagedUrlManifest,
    paused: bool,
) -> (usize, usize, Vec<String>) {
    let mut updated = 0usize;
    let mut removed = 0usize;
    let mut errors = Vec::new();

    // Canonicalize, deduplicate, and cap at 1,000 entries.
    let mut canonical: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for raw in blocked_paths {
        if let Ok(norm) = normalize_url_path(raw) {
            if seen.insert(norm.clone()) {
                canonical.push(norm);
                if canonical.len() >= MAX_URL_BLOCKLIST_ENTRIES {
                    break;
                }
            }
        }
    }

    manifest.schema_version = 1;

    for target in URL_BLOCKLIST_TARGETS {
        let full_key = DohPolicyManager::full_subkey(key_prefix, target.subkey);
        let prev_managed: HashSet<String> = manifest
            .entries
            .get(target.subkey)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();

        if paused {
            for val_name in &prev_managed {
                match backend.delete_value(hive, &full_key, val_name) {
                    Ok(true) => removed += 1,
                    Ok(false) => {}
                    Err(e) => errors.push(format!("{}:{val_name} delete failed: {e}", target.browser)),
                }
            }
            manifest.entries.remove(target.subkey);
            continue;
        }

        let desired_patterns: Vec<String> = canonical
            .iter()
            .map(|c| match target.format {
                UrlListFormat::Chromium => to_chromium_url_pattern(c),
                UrlListFormat::FirefoxWebExtension => to_firefox_match_pattern(c),
            })
            .collect();

        let existing = match backend.enum_values(hive, &full_key) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("{} enum failed: {e}", target.browser));
                continue;
            }
        };

        // Separate unrelated admin entries (MUST NOT touch) from our managed entries.
        let mut occupied_unrelated: HashSet<String> = HashSet::new();
        let mut current_managed: BTreeMap<String, String> = BTreeMap::new();
        for (name, val) in existing {
            if prev_managed.contains(&name) {
                current_managed.insert(name, val);
            } else {
                occupied_unrelated.insert(name);
            }
        }

        let desired_set: HashSet<&str> = desired_patterns.iter().map(String::as_str).collect();
        let mut kept_managed: BTreeMap<String, String> = BTreeMap::new();
        let mut already_present: HashSet<String> = HashSet::new();

        for (name, val) in current_managed {
            if desired_set.contains(val.as_str()) && !already_present.contains(&val) {
                already_present.insert(val.clone());
                kept_managed.insert(name, val);
            } else {
                match backend.delete_value(hive, &full_key, &name) {
                    Ok(true) => removed += 1,
                    Ok(false) => {}
                    Err(e) => errors.push(format!("{}:{name} delete failed: {e}", target.browser)),
                }
            }
        }

        let mut next_slot: usize = 1;
        for pattern in &desired_patterns {
            if already_present.contains(pattern) {
                continue;
            }
            while next_slot <= MAX_URL_BLOCKLIST_ENTRIES {
                let candidate = next_slot.to_string();
                next_slot += 1;
                if occupied_unrelated.contains(&candidate) || kept_managed.contains_key(&candidate) {
                    continue;
                }
                match backend.write_value(
                    hive,
                    &full_key,
                    &candidate,
                    &PolicyValue::StringOwned(pattern.clone()),
                ) {
                    Ok(()) => {
                        updated += 1;
                        kept_managed.insert(candidate, pattern.clone());
                        already_present.insert(pattern.clone());
                    }
                    Err(e) => errors.push(format!("{}:{candidate} write failed: {e}", target.browser)),
                }
                break;
            }
        }

        if kept_managed.is_empty() {
            manifest.entries.remove(target.subkey);
        } else {
            let names: Vec<String> = kept_managed.into_keys().collect();
            manifest.entries.insert(target.subkey.to_string(), names);
        }
    }

    (updated, removed, errors)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyValue {
    String(&'static str),
    StringOwned(String),
    Dword(u32),
}

impl fmt::Display for PolicyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(s) => write!(f, "REG_SZ(\"{s}\")"),
            Self::StringOwned(s) => write!(f, "REG_SZ(\"{s}\")"),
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
        browser: "Chrome",
        subkey: r"SOFTWARE\Policies\Google\Chrome",
        value_name: "BuiltInDnsClientEnabled",
        expected: PolicyValue::Dword(0),
    },
    DohPolicySpec {
        browser: "Edge",
        subkey: r"SOFTWARE\Policies\Microsoft\Edge",
        value_name: "DnsOverHttpsMode",
        expected: PolicyValue::String("off"),
    },
    DohPolicySpec {
        browser: "Edge",
        subkey: r"SOFTWARE\Policies\Microsoft\Edge",
        value_name: "BuiltInDnsClientEnabled",
        expected: PolicyValue::Dword(0),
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
        value_name: "BuiltInDnsClientEnabled",
        expected: PolicyValue::Dword(0),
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
        browser: "Vivaldi",
        subkey: r"SOFTWARE\Policies\Vivaldi",
        value_name: "BuiltInDnsClientEnabled",
        expected: PolicyValue::Dword(0),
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
    last_url_policy_status: String,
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
            last_url_policy_status: "dry-run (URLBlocklist / WebsiteFilter not written)".to_string(),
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
            last_url_policy_status: "pending initial sync".to_string(),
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
            last_url_policy_status: "pending initial sync".to_string(),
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

    pub fn last_url_policy_status(&self) -> &str {
        &self.last_url_policy_status
    }

    pub fn sync_url_blocklist(
        &mut self,
        blocked_paths: &[String],
        paused: bool,
        manifest_path: &Path,
    ) -> (usize, usize, Vec<String>) {
        let visible_count = blocked_paths
            .iter()
            .filter(|p| !shared::url_path::is_hidden_default_url_path(p))
            .count();
        match &self.mode {
            DohMode::DryRun => {
                self.last_url_policy_status = if visible_count == 0 {
                    "dry-run (not written)".to_string()
                } else {
                    format!(
                        "dry-run ({visible_count} custom URL-path rule(s), not written; verify Vivaldi at vivaldi://policy)"
                    )
                };
                (0, 0, Vec::new())
            }
            DohMode::Live { hive, key_prefix } => {
                let mut manifest = ManagedUrlManifest::load(manifest_path);
                let mut backend = WinRegBackend;
                let (updated, removed, errors) = sync_url_blocklist_with_backend(
                    &mut backend,
                    *hive,
                    key_prefix,
                    blocked_paths,
                    &mut manifest,
                    paused,
                );
                if let Err(e) = manifest.save(manifest_path) {
                    self.last_url_policy_status = format!("manifest save error: {e}");
                } else if paused {
                    self.last_url_policy_status = format!(
                        "paused (cleared {removed} managed value(s); unrelated policies untouched)"
                    );
                } else if !errors.is_empty() {
                    self.last_url_policy_status = format!(
                        "errors ({} error(s), {} updated, {} removed)",
                        errors.len(),
                        updated,
                        removed
                    );
                } else if updated > 0 || removed > 0 {
                    self.last_url_policy_status = if visible_count == 0 {
                        "updated (active)".to_string()
                    } else {
                        format!(
                            "updated ({visible_count} custom rule(s); verify Vivaldi at vivaldi://policy)"
                        )
                    };
                } else {
                    self.last_url_policy_status = if visible_count == 0 {
                        "in-sync".to_string()
                    } else {
                        format!(
                            "in-sync ({visible_count} custom rule(s); verify Vivaldi at vivaldi://policy)"
                        )
                    };
                }
                (updated, removed, errors)
            }
        }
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
    fn enum_values(
        &self,
        hive: RegistryHive,
        subkey: &str,
    ) -> io::Result<Vec<(String, String)>>;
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

    fn enum_values(
        &self,
        hive: RegistryHive,
        subkey: &str,
    ) -> io::Result<Vec<(String, String)>> {
        reg::enum_values(hive, subkey)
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
                (ReadValue::String(cur), PolicyValue::StringOwned(exp)) => cur == exp,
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
            PolicyValue::StringOwned(s) => {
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

    pub fn enum_values(hive: RegistryHive, subkey: &str) -> io::Result<Vec<(String, String)>> {
        use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;
        use windows_sys::Win32::System::Registry::RegEnumValueW;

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
            return Ok(Vec::new());
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let guard = RegKeyGuard(hkey);

        let mut results = Vec::new();
        let mut index: u32 = 0;
        loop {
            let mut name_buf = vec![0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut val_type: u32 = 0;
            let mut data_buf = vec![0u8; 2048];
            let mut data_len = data_buf.len() as u32;
            let st = unsafe {
                RegEnumValueW(
                    guard.0,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    ptr::null(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if st == ERROR_NO_MORE_ITEMS {
                break;
            }
            if st == ERROR_SUCCESS && val_type == REG_SZ {
                let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let u16s: Vec<u16> = data_buf[..data_len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&ch| ch != 0)
                    .collect();
                results.push((name, String::from_utf16_lossy(&u16s)));
            }
            index += 1;
        }
        Ok(results)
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

    pub fn enum_values(_: RegistryHive, _: &str) -> io::Result<Vec<(String, String)>> {
        Ok(Vec::new())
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
        assert_eq!(report.checked, 11);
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
                    PolicyValue::StringOwned(s) => ReadValue::String(s.clone()),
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

            fn enum_values(&self, _hive: RegistryHive, subkey: &str) -> io::Result<Vec<(String, String)>> {
                Ok(self
                    .data
                    .iter()
                    .filter_map(|((k, n), v)| match v {
                        ReadValue::String(s) if k == subkey => Some((n.clone(), s.clone())),
                        _ => None,
                    })
                    .collect())
            }
        }

        let mut backend = MockReg {
            data: HashMap::new(),
        };

        // First enforce writes all 11 values across Chrome, Edge, Brave (+TorDisabled), Vivaldi, Firefox
        // (including Chromium BuiltInDnsClientEnabled=0 so browsers use OS hosts/DNS)
        let r1 = enforce_with_backend(&mut backend, RegistryHive::LocalMachine, "");
        assert!(r1.errors.is_empty());
        assert_eq!(r1.updated.len(), 11);
        assert_eq!(r1.unchanged, 0);

        // Verify exact verified HKLM policy paths and values
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome".into(), "BuiltInDnsClientEnabled".into())),
            Some(&ReadValue::Dword(0))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Microsoft\Edge".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Microsoft\Edge".into(), "BuiltInDnsClientEnabled".into())),
            Some(&ReadValue::Dword(0))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\BraveSoftware\Brave".into(), "DnsOverHttpsMode".into())),
            Some(&ReadValue::String("off".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\BraveSoftware\Brave".into(), "BuiltInDnsClientEnabled".into())),
            Some(&ReadValue::Dword(0))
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
            backend.data.get(&(r"SOFTWARE\Policies\Vivaldi".into(), "BuiltInDnsClientEnabled".into())),
            Some(&ReadValue::Dword(0))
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
        assert_eq!(r2.unchanged, 11);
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
        assert_eq!(r3.unchanged, 8);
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
                    PolicyValue::StringOwned(s) => ReadValue::String(s.clone()),
                    PolicyValue::Dword(d) => ReadValue::Dword(*d),
                };
                self.data.insert((subkey.to_string(), name.to_string()), stored);
                Ok(())
            }
            fn delete_value(&mut self, _: RegistryHive, subkey: &str, name: &str) -> io::Result<bool> {
                Ok(self.data.remove(&(subkey.to_string(), name.to_string())).is_some())
            }
            fn enum_values(&self, _: RegistryHive, subkey: &str) -> io::Result<Vec<(String, String)>> {
                Ok(self
                    .data
                    .iter()
                    .filter_map(|((k, n), v)| match v {
                        ReadValue::String(s) if k == subkey => Some((n.clone(), s.clone())),
                        _ => None,
                    })
                    .collect())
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

    #[test]
    fn mock_url_blocklist_enforces_preserves_unrelated_pauses_and_caps_at_1000() {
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
                    PolicyValue::StringOwned(s) => ReadValue::String(s.clone()),
                    PolicyValue::Dword(d) => ReadValue::Dword(*d),
                };
                self.data.insert((subkey.to_string(), name.to_string()), stored);
                Ok(())
            }
            fn delete_value(&mut self, _: RegistryHive, subkey: &str, name: &str) -> io::Result<bool> {
                Ok(self.data.remove(&(subkey.to_string(), name.to_string())).is_some())
            }
            fn enum_values(&self, _: RegistryHive, subkey: &str) -> io::Result<Vec<(String, String)>> {
                Ok(self
                    .data
                    .iter()
                    .filter_map(|((k, n), v)| match v {
                        ReadValue::String(s) if k == subkey => Some((n.clone(), s.clone())),
                        _ => None,
                    })
                    .collect())
            }
        }

        let mut backend = MockReg { data: HashMap::new() };
        // Pre-existing unrelated admin policy at slot "1" in Chrome
        backend.data.insert(
            (r"SOFTWARE\Policies\Google\Chrome\URLBlocklist".into(), "1".into()),
            ReadValue::String("admin-blocked.example".into()),
        );

        let mut manifest = ManagedUrlManifest::default();
        let rules = vec![
            "store.steampowered.com/adultonly".to_string(),
            "store.steampowered.com/account/preferences".to_string(),
        ];
        let (upd, rem, errs) = sync_url_blocklist_with_backend(
            &mut backend,
            RegistryHive::LocalMachine,
            "",
            &rules,
            &mut manifest,
            false,
        );
        assert!(errs.is_empty());
        assert_eq!(upd, 10); // 5 browsers * 2 entries
        assert_eq!(rem, 0);

        // Unrelated admin policy preserved at Chrome slot 1; ours placed at 2 and 3
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome\URLBlocklist".into(), "1".into())),
            Some(&ReadValue::String("admin-blocked.example".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome\URLBlocklist".into(), "2".into())),
            Some(&ReadValue::String("store.steampowered.com/adultonly".into()))
        );
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Mozilla\Firefox\WebsiteFilter\Block".into(), "1".into())),
            Some(&ReadValue::String("*://store.steampowered.com/adultonly/*".into()))
        );

        // Pause clears ONLY our managed entries, leaving unrelated slot 1 intact
        let (_, rem_pause, errs_pause) = sync_url_blocklist_with_backend(
            &mut backend,
            RegistryHive::LocalMachine,
            "",
            &rules,
            &mut manifest,
            true,
        );
        assert!(errs_pause.is_empty());
        assert_eq!(rem_pause, 10);
        assert_eq!(
            backend.data.get(&(r"SOFTWARE\Policies\Google\Chrome\URLBlocklist".into(), "1".into())),
            Some(&ReadValue::String("admin-blocked.example".into()))
        );
        assert!(!backend
            .data
            .contains_key(&(r"SOFTWARE\Policies\Google\Chrome\URLBlocklist".into(), "2".into())));

        // 1,000-entry cap test
        let many: Vec<String> = (0..1050)
            .map(|i| format!("example.org/path{i}"))
            .collect();
        let mut cap_backend = MockReg { data: HashMap::new() };
        let mut cap_manifest = ManagedUrlManifest::default();
        let (cap_upd, _, cap_errs) = sync_url_blocklist_with_backend(
            &mut cap_backend,
            RegistryHive::LocalMachine,
            "",
            &many,
            &mut cap_manifest,
            false,
        );
        assert!(cap_errs.is_empty());
        assert_eq!(cap_upd, 5 * MAX_URL_BLOCKLIST_ENTRIES);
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
        assert_eq!(r1.updated.len(), 11);
        assert_eq!(r1.unchanged, 0);

        // Second apply is idempotent
        let r2 = mgr.check_and_enforce(false);
        assert!(r2.errors.is_empty());
        assert!(r2.updated.is_empty());
        assert_eq!(r2.unchanged, 11);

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
        assert_eq!(r3.unchanged, 9);

        // Confirm final registry values directly
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &chrome_path, "DnsOverHttpsMode").unwrap(),
            Some(ReadValue::String("off".to_string()))
        );
        assert_eq!(
            reg::read_value(
                RegistryHive::CurrentUser,
                &chrome_path,
                "BuiltInDnsClientEnabled"
            )
            .unwrap(),
            Some(ReadValue::Dword(0))
        );
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &ff_path, "Enabled").unwrap(),
            Some(ReadValue::Dword(0))
        );
        assert_eq!(
            reg::read_value(RegistryHive::CurrentUser, &ff_path, "Locked").unwrap(),
            Some(ReadValue::Dword(1))
        );

        // Clean removal helper removes all 11 values
        assert_eq!(mgr.remove_policies().unwrap(), 11);
    }
}

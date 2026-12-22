use std::path::PathBuf;

pub const SERVICE_NAME: &str = "DesktopGuardianService";
pub const SERVICE_DISPLAY_NAME: &str = "Desktop Guardian Service";
pub const WATCHDOG_SERVICE_NAME: &str = "DesktopGuardianWatchdog";
pub const WATCHDOG_DISPLAY_NAME: &str = "Desktop Guardian Watchdog";

pub fn default_service_data_dir() -> PathBuf {
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    program_data.join("DesktopGuardian")
}

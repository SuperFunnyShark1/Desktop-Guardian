use std::io;

use crate::process_enforcer::{enumerate_processes, query_process_image_path, terminate_process_pid};

/// Steam client helpers and redistributables that must NEVER be counted as active games
/// or terminated by the Steam gameplay timer.
const IGNORED_GAME_EXES: &[&str] = &[
    "steam.exe",
    "steamwebhelper.exe",
    "steamservice.exe",
    "steamerrorreporter.exe",
    "steamerrorreporter64.exe",
    "gameoverlayui.exe",
    "gameoverlayui64.exe",
    "crashpad_handler.exe",
    "unitycrashhandler64.exe",
    "unitycrashhandler32.exe",
    "vc_redist.x64.exe",
    "vc_redist.x86.exe",
    "dxsetup.exe",
];

const IGNORED_COMMON_FOLDERS: &[&str] = &[
    "steamworks shared",
    "steam controller configs",
    "wallpaper_engine",
    "steamvr",
];

/// Extracts the Steam game folder name from an executable path under
/// `\steamapps\common\<GameFolder>\...`, returning `None` for Steam client
/// binaries, crash reporters, redistributables, and utility folders.
pub fn extract_steam_game_folder(full_path: &str) -> Option<String> {
    let trimmed = full_path.trim();
    if trimmed.is_empty() {
        return None;
    }

    let normalized = trimmed.replace('/', "\\");
    let lower = normalized.to_ascii_lowercase();

    let exe_name = lower.rsplit('\\').next().unwrap_or(&lower);
    if IGNORED_GAME_EXES.contains(&exe_name) {
        return None;
    }
    if exe_name.contains("crashhandler") || exe_name.contains("redist") {
        return None;
    }

    let marker = "\\steamapps\\common\\";
    let idx = lower.find(marker)?;
    let after = &normalized[idx + marker.len()..];
    let mut parts = after.split('\\');
    let folder = parts.next()?.trim();
    // Must actually be a file inside the game folder, not the folder itself.
    let _rel_file = parts.next()?;
    if folder.is_empty() {
        return None;
    }

    let folder_lower = folder.to_ascii_lowercase();
    if IGNORED_COMMON_FOLDERS.contains(&folder_lower.as_str())
        || folder_lower.starts_with("steamlinuxruntime")
        || folder_lower.starts_with("proton")
    {
        return None;
    }

    Some(folder.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSteamGame {
    pub game_name: String,
    pub pids: Vec<(u32, String)>,
}

#[derive(Default)]
pub struct SteamGameTracker {
    current_game_name: Option<String>,
}

impl SteamGameTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current_game_name(&self) -> Option<String> {
        self.current_game_name.clone()
    }

    /// Detects an actively running Steam game across `\steamapps\common\` processes
    /// and loaded `HKEY_USERS\<SID>\Software\Valve\Steam\RunningAppID` keys.
    /// Never counts or collects `steam.exe` / `steamwebhelper.exe`.
    pub fn poll(&mut self) -> io::Result<Option<ActiveSteamGame>> {
        let self_pid = std::process::id();
        let procs = enumerate_processes()?;
        let mut game_pids: Vec<(u32, String)> = Vec::new();
        let mut folder_name: Option<String> = None;

        for p in procs {
            if p.pid == 0 || p.pid == self_pid {
                continue;
            }
            let exe_lower = p.exe_name.to_ascii_lowercase();
            if IGNORED_GAME_EXES.contains(&exe_lower.as_str()) {
                continue;
            }
            let Some(path) = query_process_image_path(p.pid) else {
                continue;
            };
            if let Some(folder) = extract_steam_game_folder(&path) {
                if folder_name.is_none() {
                    folder_name = Some(folder);
                }
                game_pids.push((p.pid, p.exe_name));
            }
        }

        let reg_app = detect_steam_running_app_from_hku();
        let active = if !game_pids.is_empty() {
            let name = reg_app
                .as_ref()
                .and_then(|(_, n)| n.clone())
                .or(folder_name)
                .unwrap_or_else(|| "Steam Game".to_string());
            Some(ActiveSteamGame {
                game_name: name,
                pids: game_pids,
            })
        } else if let Some((app_id, maybe_name)) = reg_app {
            let name = maybe_name.unwrap_or_else(|| format!("Steam App {app_id}"));
            Some(ActiveSteamGame {
                game_name: name,
                pids: Vec::new(),
            })
        } else {
            None
        };

        self.current_game_name = active.as_ref().map(|g| g.game_name.clone());
        Ok(active)
    }

    /// Terminates only the detected game executable PIDs (never `steam.exe`).
    pub fn terminate_game_pids(pids: &[(u32, String)]) -> Vec<(u32, String, Option<String>)> {
        let mut results = Vec::new();
        for (pid, exe_name) in pids {
            let exe_lower = exe_name.to_ascii_lowercase();
            if IGNORED_GAME_EXES.contains(&exe_lower.as_str()) {
                continue;
            }
            let err = terminate_process_pid(*pid).err().map(|e| e.to_string());
            results.push((*pid, exe_name.clone(), err));
        }
        results
    }
}

#[cfg(windows)]
fn detect_steam_running_app_from_hku() -> Option<(u32, Option<String>)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_USERS, KEY_READ,
        REG_DWORD, REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn read_dword(hkey: HKEY, name: &str) -> Option<u32> {
        let name_w = to_wide(name);
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut typ: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                ptr::null(),
                &mut typ,
                (&mut val as *mut u32) as *mut u8,
                &mut size,
            )
        };
        (rc == ERROR_SUCCESS && typ == REG_DWORD).then_some(val)
    }

    fn read_sz(hkey: HKEY, name: &str) -> Option<String> {
        let name_w = to_wide(name);
        let mut buf = vec![0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let mut typ: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                ptr::null(),
                &mut typ,
                buf.as_mut_ptr() as *mut u8,
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS || typ != REG_SZ {
            return None;
        }
        let u16_len = (size as usize) / 2;
        let slice = &buf[..u16_len.min(buf.len())];
        let trimmed = slice
            .iter()
            .position(|&c| c == 0)
            .map(|idx| &slice[..idx])
            .unwrap_or(slice);
        let s = String::from_utf16_lossy(trimmed).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    let mut idx = 0u32;
    loop {
        let mut sid_buf = [0u16; 256];
        let mut sid_len = sid_buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                HKEY_USERS,
                idx,
                sid_buf.as_mut_ptr(),
                &mut sid_len,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        idx += 1;

        let sid = String::from_utf16_lossy(&sid_buf[..sid_len as usize]);
        if !sid.starts_with("S-1-5-21-") || sid.ends_with("_Classes") {
            continue;
        }

        let subkey = to_wide(&format!(r"{sid}\Software\Valve\Steam"));
        let mut h_steam: HKEY = ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_USERS, subkey.as_ptr(), 0, KEY_READ, &mut h_steam) }
            != ERROR_SUCCESS
        {
            continue;
        }

        let running_id = read_dword(h_steam, "RunningAppID").unwrap_or(0);
        unsafe {
            RegCloseKey(h_steam);
        }

        if running_id > 0 {
            let app_key_w = to_wide(&format!(r"{sid}\Software\Valve\Steam\Apps\{running_id}"));
            let mut h_app: HKEY = ptr::null_mut();
            let app_name = if unsafe {
                RegOpenKeyExW(HKEY_USERS, app_key_w.as_ptr(), 0, KEY_READ, &mut h_app)
            } == ERROR_SUCCESS
            {
                let n = read_sz(h_app, "Name");
                unsafe {
                    RegCloseKey(h_app);
                }
                n
            } else {
                None
            };
            return Some((running_id, app_name));
        }
    }

    None
}

#[cfg(not(windows))]
fn detect_steam_running_app_from_hku() -> Option<(u32, Option<String>)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_real_steam_game_folders() {
        assert_eq!(
            extract_steam_game_folder(
                r"C:\Program Files (x86)\Steam\steamapps\common\Hollow Knight\hollow_knight.exe"
            ),
            Some("Hollow Knight".to_string())
        );
        assert_eq!(
            extract_steam_game_folder(
                r"D:\SteamLibrary\steamapps\common\Elden Ring\Game\eldenring.exe"
            ),
            Some("Elden Ring".to_string())
        );

        // Steam client / overlays / crash handlers / utilities must NOT count
        assert_eq!(
            extract_steam_game_folder(r"C:\Program Files (x86)\Steam\steam.exe"),
            None
        );
        assert_eq!(
            extract_steam_game_folder(
                r"C:\Program Files (x86)\Steam\bin\cef\cef.win7x64\steamwebhelper.exe"
            ),
            None
        );
        assert_eq!(
            extract_steam_game_folder(
                r"C:\Program Files (x86)\Steam\steamapps\common\Steamworks Shared\_CommonRedist\vcredist\vc_redist.x64.exe"
            ),
            None
        );
        assert_eq!(
            extract_steam_game_folder(
                r"C:\Program Files (x86)\Steam\steamapps\common\wallpaper_engine\wallpaper64.exe"
            ),
            None
        );
        assert_eq!(
            extract_steam_game_folder(
                r"C:\Program Files (x86)\Steam\steamapps\common\MyGame\UnityCrashHandler64.exe"
            ),
            None
        );
        assert_eq!(
            extract_steam_game_folder(r"C:\Program Files\Mozilla Firefox\firefox.exe"),
            None
        );
    }
}

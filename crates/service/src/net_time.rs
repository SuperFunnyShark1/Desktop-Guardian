use shared::steam_budget::LocalClockInfo;

#[cfg(windows)]
mod win_time {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use shared::steam_budget::LocalClockInfo;
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_DATE,
        WINHTTP_QUERY_FLAG_SYSTEMTIME,
    };
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };

    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;
    const TIME_HOSTS: &[&str] = &["www.google.com", "www.cloudflare.com"];

    struct HInternetGuard(*mut core::ffi::c_void);
    impl Drop for HInternetGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn fetch_https_utc_systemtime(host: &str) -> Option<SYSTEMTIME> {
        unsafe {
            let ua_w = to_wide_null("DesktopGuardian/1.0");
            let session = WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
            if session.is_null() {
                return None;
            }
            let _session_guard = HInternetGuard(session);
            WinHttpSetTimeouts(session, 3000, 3000, 3000, 3000);

            let host_w = to_wide_null(host);
            let connect = WinHttpConnect(session, host_w.as_ptr(), 443, 0);
            if connect.is_null() {
                return None;
            }
            let _connect_guard = HInternetGuard(connect);

            let verb_w = to_wide_null("HEAD");
            let path_w = to_wide_null("/");
            let request = WinHttpOpenRequest(
                connect,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            if request.is_null() {
                return None;
            }
            let _req_guard = HInternetGuard(request);

            if WinHttpSendRequest(request, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
                return None;
            }
            if WinHttpReceiveResponse(request, ptr::null_mut()) == 0 {
                return None;
            }

            let mut st: SYSTEMTIME = std::mem::zeroed();
            let mut size = std::mem::size_of::<SYSTEMTIME>() as u32;
            let ok = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_DATE | WINHTTP_QUERY_FLAG_SYSTEMTIME,
                ptr::null(),
                (&mut st as *mut SYSTEMTIME) as *mut core::ffi::c_void,
                &mut size,
                ptr::null_mut(),
            );
            if ok == 0 || st.wYear < 2024 {
                return None;
            }
            Some(st)
        }
    }

    fn systemtime_to_clock_info(utc_st: &SYSTEMTIME, from_internet: bool) -> LocalClockInfo {
        let mut ft: FILETIME = unsafe { std::mem::zeroed() };
        let unix_utc = unsafe {
            if SystemTimeToFileTime(utc_st, &mut ft) != 0 {
                let raw = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
                raw.saturating_sub(WINDOWS_TO_UNIX_EPOCH_100NS) / 10_000_000
            } else {
                shared::schema::unix_now_secs()
            }
        };

        let mut local_st: SYSTEMTIME = *utc_st;
        unsafe {
            let _ = SystemTimeToTzSpecificLocalTime(ptr::null(), utc_st, &mut local_st);
        }

        LocalClockInfo {
            unix_utc,
            local_weekday: local_st.wDayOfWeek as u8,
            local_hour: local_st.wHour as u8,
            local_minute: local_st.wMinute as u8,
            local_second: local_st.wSecond as u8,
            from_internet,
        }
    }

    pub fn current_local_clock_internet_first() -> LocalClockInfo {
        for host in TIME_HOSTS {
            if let Some(utc_st) = fetch_https_utc_systemtime(host) {
                return systemtime_to_clock_info(&utc_st, true);
            }
        }
        let unix = shared::schema::unix_now_secs();
        let raw_100ns = unix
            .saturating_mul(10_000_000)
            .saturating_add(WINDOWS_TO_UNIX_EPOCH_100NS);
        let ft = FILETIME {
            dwLowDateTime: (raw_100ns & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (raw_100ns >> 32) as u32,
        };
        let mut local_utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe {
            let _ = FileTimeToSystemTime(&ft, &mut local_utc);
        }
        systemtime_to_clock_info(&local_utc, false)
    }
}

/// Fetches current UTC + local wall-clock time from HTTPS `Date:` headers first
/// (`www.google.com`, then `www.cloudflare.com`), falling back cleanly to the
/// local system clock when offline.
pub fn current_local_clock_internet_first() -> LocalClockInfo {
    #[cfg(windows)]
    {
        win_time::current_local_clock_internet_first()
    }
    #[cfg(not(windows))]
    {
        LocalClockInfo {
            unix_utc: shared::schema::unix_now_secs(),
            local_weekday: 0,
            local_hour: 12,
            local_minute: 0,
            local_second: 0,
            from_internet: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "performs live HTTPS HEAD request to verify internet Date header parsing"]
    fn live_internet_clock_reads_https_date() {
        let info = current_local_clock_internet_first();
        println!(
            "Clock: unix_utc={}, weekday={}, {:02}:{:02}:{:02}, from_internet={}",
            info.unix_utc,
            info.local_weekday,
            info.local_hour,
            info.local_minute,
            info.local_second,
            info.from_internet
        );
        assert!(info.from_internet, "expected HTTPS Date header from Google or Cloudflare");
        assert!(info.unix_utc > 1_700_000_000);
        assert!(info.local_weekday <= 6);
        assert!(info.local_hour <= 23);
    }
}

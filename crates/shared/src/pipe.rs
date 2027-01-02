use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenAppContainerSid,
    TokenIntegrityLevel, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_APPCONTAINER_INFORMATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, WaitForSingleObject,
};

use crate::ipc::{RequestEnvelope, ResponseEnvelope};

const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const PIPE_BUF_SIZE: u32 = 8192;
const MAX_CONCURRENT_CLIENTS: usize = 16;
/// Stop requests wake the accept loop via `wake_pipe_server`; this is only the fallback.
const ACCEPT_POLL_MS: u32 = 1_000;
pub const DEFAULT_IO_TIMEOUT_MS: u32 = 5_000;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

struct HandleGuard(HANDLE);

unsafe impl Send for HandleGuard {}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn create_manual_event() -> io::Result<HandleGuard> {
    let ev = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if ev.is_null() {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
    }
    Ok(HandleGuard(ev))
}

fn read_line_sync(handle: HANDLE) -> io::Result<String> {
    // Each connection carries exactly one response, so reading past the newline is fine.
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_BROKEN_PIPE || err == ERROR_NO_DATA {
                break;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        if read == 0 {
            break;
        }
        let slice = &chunk[..read as usize];
        let newline = slice.iter().position(|&b| b == b'\n');
        data.extend_from_slice(&slice[..newline.unwrap_or(slice.len())]);
        if data.len() > MAX_MESSAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC message exceeded maximum size",
            ));
        }
        if newline.is_some() {
            break;
        }
    }
    String::from_utf8(data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn write_all_sync(handle: HANDLE, bytes: &[u8]) -> io::Result<()> {
    let mut written_total = 0;
    while written_total < bytes.len() {
        let mut written = 0u32;
        let chunk = &bytes[written_total..];
        let ok = unsafe {
            WriteFile(
                handle,
                chunk.as_ptr(),
                chunk.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
        }
        written_total += written as usize;
    }
    unsafe {
        FlushFileBuffers(handle);
    }
    Ok(())
}

fn wait_overlapped(
    handle: HANDLE,
    overlapped: &mut OVERLAPPED,
    event: HANDLE,
    timeout_ms: u32,
) -> io::Result<u32> {
    let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let mut transferred = 0u32;
        let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        Ok(transferred)
    } else if wait == WAIT_TIMEOUT {
        unsafe {
            CancelIo(handle);
        }
        let mut ignored = 0u32;
        unsafe {
            GetOverlappedResult(handle, overlapped, &mut ignored, 1);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "named pipe I/O timed out",
        ))
    } else {
        Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32))
    }
}

fn read_line_overlapped(handle: HANDLE, timeout: Duration) -> io::Result<String> {
    let event = create_manual_event()?;
    let deadline = Instant::now() + timeout;
    let mut data = Vec::new();
    let mut chunk = [0u8; 512];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "named pipe client stalled before sending complete request",
            ));
        }
        let rem_ms = deadline.duration_since(now).as_millis().min(u32::MAX as u128) as u32;

        unsafe {
            ResetEvent(event.0);
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.0;

        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                &mut overlapped,
            )
        };
        let n = if ok != 0 {
            read
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_BROKEN_PIPE || err == ERROR_NO_DATA {
                break;
            }
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            match wait_overlapped(handle, &mut overlapped, event.0, rem_ms) {
                Ok(bytes) => bytes,
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(x) if x == ERROR_BROKEN_PIPE as i32 || x == ERROR_NO_DATA as i32
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e),
            }
        };

        if n == 0 {
            break;
        }
        let slice = &chunk[..n as usize];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            data.extend_from_slice(&slice[..pos]);
            break;
        }
        data.extend_from_slice(slice);
        if data.len() > MAX_MESSAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC message exceeded maximum size",
            ));
        }
    }

    String::from_utf8(data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn write_all_overlapped(handle: HANDLE, bytes: &[u8], timeout: Duration) -> io::Result<()> {
    let event = create_manual_event()?;
    let deadline = Instant::now() + timeout;
    let mut written_total = 0;

    while written_total < bytes.len() {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "named pipe write timed out",
            ));
        }
        let rem_ms = deadline.duration_since(now).as_millis().min(u32::MAX as u128) as u32;

        unsafe {
            ResetEvent(event.0);
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.0;

        let chunk = &bytes[written_total..];
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                chunk.as_ptr(),
                chunk.len() as u32,
                &mut written,
                &mut overlapped,
            )
        };
        let n = if ok != 0 {
            written
        } else {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            wait_overlapped(handle, &mut overlapped, event.0, rem_ms)?
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "named pipe write returned 0 bytes",
            ));
        }
        written_total += n as usize;
    }

    unsafe {
        FlushFileBuffers(handle);
    }
    Ok(())
}

/// Sends a single request over a Windows Named Pipe and waits for one response.
pub fn send_request(pipe_name: &str, request: &RequestEnvelope) -> io::Result<ResponseEnvelope> {
    let wide = to_wide_null(pipe_name);

    let deadline = Instant::now() + Duration::from_millis(2000);
    let handle = loop {
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                PIPE_CLIENT_ACCESS,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            break HandleGuard(h);
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_BUSY {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for Desktop Guardian named pipe",
                ));
            }
            let rem_ms = deadline.duration_since(now).as_millis().min(2000) as u32;
            let waited = unsafe { WaitNamedPipeW(wide.as_ptr(), rem_ms) };
            if waited == 0 {
                let wait_err = unsafe { GetLastError() };
                // Brief retry if no listening instance was ready during the
                // microsecond handoff between accept and next CreateNamedPipeW.
                if wait_err == 2 || wait_err == 121 || wait_err == ERROR_PIPE_BUSY {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "timed out waiting for Desktop Guardian named pipe (os error {wait_err})"
                    ),
                ));
            }
            continue;
        }
        return Err(io::Error::from_raw_os_error(err as i32));
    };

    let mut payload = serde_json::to_vec(request)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    payload.push(b'\n');
    write_all_sync(handle.0, &payload)?;

    let line = read_line_sync(handle.0)?;
    if line.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "service closed pipe without sending a response",
        ));
    }
    serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Connects briefly to unblock a server waiting on accept during shutdown.
pub fn wake_pipe_server(pipe_name: &str) {
    let wide = to_wide_null(pipe_name);
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            PIPE_CLIENT_ACCESS,
            0,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if h != INVALID_HANDLE_VALUE {
        unsafe {
            CloseHandle(h);
        }
    }
}

/// Named Pipe DACL (SDDL):
/// - `SY` (LocalSystem): Generic All
/// - `BA` (Administrators): Generic All
/// - `OW` (Owner / creator, e.g. dev user in `--console` mode): Generic All
/// - `IU` (Interactive Users): read/write message access (`0x0012019b`),
///   explicitly excluding `FILE_CREATE_PIPE_INSTANCE` (`0x00000004`) so
///   standard users can run `guard-client.exe` while cannot squat the pipe.
///
/// Paired with `PIPE_REJECT_REMOTE_CLIENTS` and `FILE_FLAG_FIRST_PIPE_INSTANCE`
/// on the initial instance. Privileged actions (`RemoveDomain`, `Pause`,
/// `UninstallToken`) are always gated by challenge + single-use unlock token.
/// Access mask granted to local interactive users (`IU`) on the Named Pipe:
/// `READ_CONTROL | SYNCHRONIZE | FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_EA
///  | FILE_WRITE_EA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES` (0x0012019b).
/// Explicitly excludes `FILE_CREATE_PIPE_INSTANCE` (0x0004) so standard users
/// can talk to `guard-service.exe` without being able to squat the pipe name.
const PIPE_CLIENT_ACCESS: u32 = 0x0012_019b;

/// Base Named Pipe SDDL (used by `LocalSystem` service mode):
/// - `SY` (LocalSystem): Generic All
/// - `BA` (Administrators): Generic All
/// - `IU` (Interactive Users): read/write message access (`0x0012019b`),
///   explicitly excluding `FILE_CREATE_PIPE_INSTANCE` (`0x00000004`) so
///   standard users can run `guard-client.exe` without squatting the pipe.
/// - `S:(ML;;NW;;;ME)`: Medium Mandatory Level so standard Medium-IL users can
///   connect to the `LocalSystem` service while Low-IL browser renderers are
///   blocked by Mandatory Integrity Control.
///
/// At runtime, `build_pipe_sddl()` also appends the current process user SID
/// with Generic All when running outside `LocalSystem` (e.g., `--console` dev
/// mode or tests), and matches Low IL if the server itself was launched inside
/// a Low-IL sandbox. Paired with `PIPE_REJECT_REMOTE_CLIENTS` and
/// `FILE_FLAG_FIRST_PIPE_INSTANCE` on the initial instance.
///
/// Privileged actions (`RemoveDomain`, `Pause`, `UninstallToken`) are always
/// gated by challenge + single-use unlock token regardless of caller SID.
pub const PIPE_SECURITY_SDDL: &str =
    "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;IU)S:(ML;;NW;;;ME)";

fn current_token_is_low_integrity(token: HANDLE) -> bool {
    unsafe {
        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenIntegrityLevel, ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return false;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr() as *mut _,
            needed,
            &mut needed,
        ) == 0
        {
            return false;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        if sid.is_null() {
            return false;
        }
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() || *count_ptr == 0 {
            return false;
        }
        let il = *GetSidSubAuthority(sid, (*count_ptr - 1) as u32);
        // SECURITY_MANDATORY_LOW_RID = 0x1000, MEDIUM_RID = 0x2000
        il < 0x2000
    }
}

fn sid_to_string(sid: windows_sys::Win32::Security::PSID) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    unsafe {
        let mut str_sid: *mut u16 = ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut str_sid) == 0 || str_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *str_sid.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(str_sid, len));
        LocalFree(str_sid as *mut _);
        Some(s)
    }
}

fn current_process_pipe_identity() -> (Option<String>, Option<String>, bool) {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return (None, None, false);
        }
        let _token_guard = HandleGuard(token);

        let is_low = current_token_is_low_integrity(token);

        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        let user_sid = if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr() as *mut _,
                needed,
                &mut needed,
            ) != 0
            {
                let user = &*(buf.as_ptr() as *const TOKEN_USER);
                sid_to_string(user.User.Sid)
            } else {
                None
            }
        } else {
            None
        };

        let mut ac_needed: u32 = 0;
        GetTokenInformation(
            token,
            TokenAppContainerSid,
            ptr::null_mut(),
            0,
            &mut ac_needed,
        );
        let appcontainer_sid = if ac_needed > 0 {
            let mut buf = vec![0u8; ac_needed as usize];
            if GetTokenInformation(
                token,
                TokenAppContainerSid,
                buf.as_mut_ptr() as *mut _,
                ac_needed,
                &mut ac_needed,
            ) != 0
            {
                let info = &*(buf.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION);
                sid_to_string(info.TokenAppContainer)
            } else {
                None
            }
        } else {
            None
        };

        (user_sid, appcontainer_sid, is_low)
    }
}

fn build_pipe_sddl() -> String {
    let (user_sid, appcontainer_sid, is_low) = current_process_pipe_identity();
    let label = if is_low { "LW" } else { "ME" };
    let mut dacl = String::from("D:(A;;GA;;;SY)(A;;GA;;;BA)");
    if let Some(sid) = user_sid {
        if sid != "S-1-5-18" {
            dacl.push_str(&format!("(A;;GA;;;{sid})"));
        }
    }
    if let Some(ac_sid) = appcontainer_sid {
        dacl.push_str(&format!("(A;;GA;;;{ac_sid})"));
    }
    dacl.push_str(&format!("(A;;0x0012019b;;;IU)S:(ML;;NW;;;{label})"));
    dacl
}

struct PipeSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl PipeSecurityDescriptor {
    fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide = to_wide_null(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
        }
        Ok(Self(sd))
    }

    fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for PipeSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn create_pipe_instance(wide_name: &[u16], is_first: bool) -> io::Result<HandleGuard> {
    // The process identity never changes, so query the token only once.
    static SDDL: OnceLock<String> = OnceLock::new();
    let sd = PipeSecurityDescriptor::from_sddl(SDDL.get_or_init(build_pipe_sddl))?;
    let sa = sd.as_security_attributes();
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if is_first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }

    let h = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            MAX_CONCURRENT_CLIENTS as u32,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            DEFAULT_IO_TIMEOUT_MS,
            &sa,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
    }
    Ok(HandleGuard(h))
}

/// Runs an overlapped Named Pipe server allowing up to `MAX_CONCURRENT_CLIENTS`
/// simultaneous connections with bounded I/O timeouts so a stalled client or
/// watchdog connection cannot block others.
pub fn run_pipe_server<F>(
    pipe_name: &str,
    stop_flag: &AtomicBool,
    handler: F,
) -> io::Result<()>
where
    F: Fn(RequestEnvelope) -> ResponseEnvelope + Send + Sync + 'static,
{
    run_pipe_server_with_timeout(
        pipe_name,
        stop_flag,
        Duration::from_millis(DEFAULT_IO_TIMEOUT_MS as u64),
        handler,
    )
}

pub fn run_pipe_server_with_timeout<F>(
    pipe_name: &str,
    stop_flag: &AtomicBool,
    io_timeout: Duration,
    handler: F,
) -> io::Result<()>
where
    F: Fn(RequestEnvelope) -> ResponseEnvelope + Send + Sync + 'static,
{
    let wide = to_wide_null(pipe_name);
    let handler = Arc::new(handler);
    let active_workers = Arc::new(AtomicUsize::new(0));
    let connect_event = create_manual_event()?;

    // Keep an initial pipe instance open before looping so clients never race
    // ERROR_FILE_NOT_FOUND between sequential calls. `FILE_FLAG_FIRST_PIPE_INSTANCE`
    // ensures no pre-existing squatter process owns the pipe name.
    let mut pending_pipe = create_pipe_instance(&wide, true)?;

    while !stop_flag.load(Ordering::SeqCst) {
        unsafe {
            ResetEvent(connect_event.0);
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = connect_event.0;

        let connected = unsafe { ConnectNamedPipe(pending_pipe.0, &mut overlapped) };
        let client_connected = if connected != 0 {
            true
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_CONNECTED {
                true
            } else if err == ERROR_IO_PENDING {
                loop {
                    if stop_flag.load(Ordering::SeqCst) {
                        unsafe {
                            CancelIo(pending_pipe.0);
                        }
                        break false;
                    }
                    let wait = unsafe { WaitForSingleObject(connect_event.0, ACCEPT_POLL_MS) };
                    if wait == WAIT_OBJECT_0 {
                        let mut ignored = 0u32;
                        let ok = unsafe {
                            GetOverlappedResult(pending_pipe.0, &mut overlapped, &mut ignored, 0)
                        };
                        break ok != 0;
                    }
                    if wait != WAIT_TIMEOUT {
                        break false;
                    }
                }
            } else {
                false
            }
        };

        if stop_flag.load(Ordering::SeqCst) {
            break;
        }
        if !client_connected {
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        // Wait briefly if all worker slots are saturated.
        while active_workers.load(Ordering::SeqCst) >= MAX_CONCURRENT_CLIENTS
            && !stop_flag.load(Ordering::SeqCst)
        {
            thread::sleep(Duration::from_millis(10));
        }

        if stop_flag.load(Ordering::SeqCst) {
            unsafe {
                DisconnectNamedPipe(pending_pipe.0);
            }
            break;
        }

        // Immediately allocate the next listening instance BEFORE handing off
        // the connected client so subsequent callers never hit a gap.
        let next_pipe = match create_pipe_instance(&wide, false) {
            Ok(p) => p,
            Err(_) => {
                // Pool full temporarily: handle inline then reuse pending_pipe.
                handle_connection(pending_pipe.0, io_timeout, handler.as_ref());
                unsafe {
                    DisconnectNamedPipe(pending_pipe.0);
                }
                continue;
            }
        };

        let client_pipe = std::mem::replace(&mut pending_pipe, next_pipe);
        let worker_handler = Arc::clone(&handler);
        let worker_count = Arc::clone(&active_workers);
        worker_count.fetch_add(1, Ordering::SeqCst);

        thread::spawn(move || {
            handle_connection(client_pipe.0, io_timeout, worker_handler.as_ref());
            unsafe {
                DisconnectNamedPipe(client_pipe.0);
            }
            drop(client_pipe);
            worker_count.fetch_sub(1, Ordering::SeqCst);
        });
    }

    // Drain in-flight worker threads briefly for clean shutdown.
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    while active_workers.load(Ordering::SeqCst) > 0 && Instant::now() < drain_deadline {
        thread::sleep(Duration::from_millis(20));
    }

    Ok(())
}

fn handle_connection<F>(handle: HANDLE, io_timeout: Duration, handler: &F)
where
    F: Fn(RequestEnvelope) -> ResponseEnvelope,
{
    match read_line_overlapped(handle, io_timeout) {
        Ok(line) if !line.trim().is_empty() => {
            let response = match serde_json::from_str::<RequestEnvelope>(&line) {
                Ok(req) => handler(req),
                Err(e) => ResponseEnvelope::new(crate::ipc::Response::Error {
                    code: "invalid_json".to_string(),
                    message: format!("failed to parse IPC request: {e}"),
                }),
            };
            if let Ok(mut out) = serde_json::to_vec(&response) {
                out.push(b'\n');
                let _ = write_all_overlapped(handle, &out, io_timeout);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hmac_util::generate_nonce_hex;
    use crate::ipc::{Request, Response};

    #[test]
    fn pipe_sddl_parses_cleanly() {
        let _base = PipeSecurityDescriptor::from_sddl(PIPE_SECURITY_SDDL).unwrap();
        let effective = build_pipe_sddl();
        let _eff = PipeSecurityDescriptor::from_sddl(&effective).unwrap();
    }

    #[test]
    fn stalled_client_does_not_block_concurrent_request() {
        let nonce = generate_nonce_hex().unwrap();
        let pipe_name = format!(r"\\.\pipe\DesktopGuardianPipeTest-{nonce}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();

        let srv = thread::spawn(move || {
            run_pipe_server_with_timeout(
                &pipe_srv,
                &stop_srv,
                Duration::from_millis(400),
                |_req| {
                    ResponseEnvelope::new(Response::DomainAdded {
                        domain: "ok.test".to_string(),
                        total_blocked: 1,
                    })
                },
            )
            .unwrap();
        });

        // Allow server to create the initial pipe instance
        thread::sleep(Duration::from_millis(100));

        // Open a client that stalls and never sends anything
        let wide = to_wide_null(&pipe_name);
        let stalled = unsafe {
            CreateFileW(
                wide.as_ptr(),
                PIPE_CLIENT_ACCESS,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        assert_ne!(
            stalled,
            INVALID_HANDLE_VALUE,
            "stalled CreateFileW failed: {}",
            io::Error::last_os_error()
        );
        let _stalled_guard = HandleGuard(stalled);

        // Concurrent normal request must still succeed quickly (< 400ms timeout)
        let started = Instant::now();
        let reply = send_request(
            &pipe_name,
            &RequestEnvelope::new(Request::Status),
        )
        .unwrap();
        assert!(started.elapsed() < Duration::from_millis(350));
        assert!(matches!(reply.response, Response::DomainAdded { .. }));

        stop.store(true, Ordering::SeqCst);
        wake_pipe_server(&pipe_name);
        srv.join().unwrap();
    }
}

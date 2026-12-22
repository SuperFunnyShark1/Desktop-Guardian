use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::ipc::{RequestEnvelope, ResponseEnvelope};

const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const PIPE_BUF_SIZE: u32 = 8192;
const MAX_CONCURRENT_CLIENTS: usize = 4;
const ACCEPT_POLL_MS: u32 = 250;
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
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, byte.as_mut_ptr(), 1, &mut read, ptr::null_mut()) };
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
        if byte[0] == b'\n' {
            break;
        }
        data.push(byte[0]);
        if data.len() > MAX_MESSAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC message exceeded maximum size",
            ));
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
                GENERIC_READ | GENERIC_WRITE,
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
            GENERIC_READ | GENERIC_WRITE,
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

fn create_pipe_instance(wide_name: &[u16]) -> io::Result<HandleGuard> {
    let h = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            MAX_CONCURRENT_CLIENTS as u32,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            DEFAULT_IO_TIMEOUT_MS,
            ptr::null(),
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
    // ERROR_FILE_NOT_FOUND between sequential calls.
    let mut pending_pipe = create_pipe_instance(&wide)?;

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
        let next_pipe = match create_pipe_instance(&wide) {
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
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        assert_ne!(stalled, INVALID_HANDLE_VALUE);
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

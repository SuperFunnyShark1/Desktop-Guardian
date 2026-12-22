use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};

use crate::ipc::{RequestEnvelope, ResponseEnvelope};

const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const PIPE_BUF_SIZE: u32 = 8192;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn read_line_from_handle(handle: HANDLE) -> io::Result<String> {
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

fn write_all_to_handle(handle: HANDLE, bytes: &[u8]) -> io::Result<()> {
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

/// Sends a single request over a Windows Named Pipe and waits for one response.
pub fn send_request(pipe_name: &str, request: &RequestEnvelope) -> io::Result<ResponseEnvelope> {
    let wide = to_wide_null(pipe_name);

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
            let waited = unsafe { WaitNamedPipeW(wide.as_ptr(), 2000) };
            if waited == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for Desktop Guardian named pipe",
                ));
            }
            continue;
        }
        return Err(io::Error::from_raw_os_error(err as i32));
    };

    let mut payload = serde_json::to_vec(request)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    payload.push(b'\n');
    write_all_to_handle(handle.0, &payload)?;

    let line = read_line_from_handle(handle.0)?;
    if line.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "service closed pipe without sending a response",
        ));
    }
    serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Connects briefly to unblock a server blocked in `ConnectNamedPipe` on shutdown.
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

/// Runs a single-threaded, low-memory Named Pipe server handling one JSON line
/// request per connection until `stop_flag` is set.
pub fn run_pipe_server<F>(
    pipe_name: &str,
    stop_flag: &AtomicBool,
    mut handler: F,
) -> io::Result<()>
where
    F: FnMut(RequestEnvelope) -> ResponseEnvelope,
{
    let wide = to_wide_null(pipe_name);
    let h = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            0,
            ptr::null(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
    }
    let guard = HandleGuard(h);

    while !stop_flag.load(Ordering::SeqCst) {
        let connected = unsafe { ConnectNamedPipe(guard.0, ptr::null_mut()) };
        if connected == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_PIPE_CONNECTED {
                continue;
            }
        }

        if stop_flag.load(Ordering::SeqCst) {
            unsafe {
                DisconnectNamedPipe(guard.0);
            }
            break;
        }

        match read_line_from_handle(guard.0) {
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
                    let _ = write_all_to_handle(guard.0, &out);
                }
            }
            _ => {}
        }

        unsafe {
            DisconnectNamedPipe(guard.0);
        }
    }

    Ok(())
}

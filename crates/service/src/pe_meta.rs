use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// PE version-info strings extracted from an executable's `VS_VERSION_INFO` resource.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeVersionMetadata {
    pub original_filename: Option<String>,
    pub product_name: Option<String>,
    pub file_description: Option<String>,
    pub internal_name: Option<String>,
}

impl PeVersionMetadata {
    pub fn is_empty(&self) -> bool {
        self.original_filename.is_none()
            && self.product_name.is_none()
            && self.file_description.is_none()
            && self.internal_name.is_none()
    }
}

const MAX_PE_CACHE_ENTRIES: usize = 512;

/// In-memory cache of PE version metadata keyed by lowercased image path and
/// validated against `(file_len, modified_unix_secs)` so replaced binaries
/// invalidate automatically and repeated polls avoid disk I/O.
#[derive(Default)]
pub struct PeMetaCache {
    entries: HashMap<String, (u64, u64, PeVersionMetadata)>,
}

impl PeMetaCache {
    pub fn get_or_query(&mut self, path_str: &str) -> Option<PeVersionMetadata> {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return None;
        }

        let path = Path::new(trimmed);
        let meta = fs::metadata(path).ok()?;
        let len = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let key = trimmed.to_ascii_lowercase();
        if let Some((cached_len, cached_mtime, cached_pe)) = self.entries.get(&key) {
            if *cached_len == len && *cached_mtime == mtime {
                return (!cached_pe.is_empty()).then(|| cached_pe.clone());
            }
        }

        let parsed = read_pe_version_metadata(path).unwrap_or_default();
        if self.entries.len() >= MAX_PE_CACHE_ENTRIES {
            self.entries.clear();
        }
        self.entries.insert(key, (len, mtime, parsed.clone()));
        (!parsed.is_empty()).then_some(parsed)
    }
}

#[cfg(windows)]
pub fn read_pe_version_metadata(path: &Path) -> Option<PeVersionMetadata> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe fn query_string_value(block: &[u8], subblock: &str) -> Option<String> {
        let sub_w: Vec<u16> = OsStr::new(subblock)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut ptr_val: *mut core::ffi::c_void = ptr::null_mut();
        let mut len_chars: u32 = 0;
        let ok = VerQueryValueW(
            block.as_ptr().cast(),
            sub_w.as_ptr(),
            &mut ptr_val,
            &mut len_chars,
        );
        if ok == 0 || ptr_val.is_null() || len_chars == 0 {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr_val as *const u16, len_chars as usize);
        let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..nul_pos]).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    let path_w = to_wide_null(path.as_os_str());
    let mut dummy_handle: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(path_w.as_ptr(), &mut dummy_handle) };
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }

    let mut buffer = vec![0u8; size as usize];
    let ok = unsafe {
        GetFileVersionInfoW(path_w.as_ptr(), 0, size, buffer.as_mut_ptr().cast())
    };
    if ok == 0 {
        return None;
    }

    let mut codepages: Vec<String> = Vec::new();
    let trans_w = to_wide_null(OsStr::new(r"\VarFileInfo\Translation"));
    let mut trans_ptr: *mut core::ffi::c_void = ptr::null_mut();
    let mut trans_bytes: u32 = 0;
    let has_trans = unsafe {
        VerQueryValueW(
            buffer.as_ptr().cast(),
            trans_w.as_ptr(),
            &mut trans_ptr,
            &mut trans_bytes,
        )
    };
    if has_trans != 0 && !trans_ptr.is_null() && trans_bytes >= 4 {
        let count = (trans_bytes as usize) / 4;
        let pairs = unsafe { std::slice::from_raw_parts(trans_ptr as *const [u16; 2], count) };
        for &[lang, cp] in pairs {
            codepages.push(format!("{lang:04x}{cp:04x}"));
        }
    }
    for fallback in ["040904b0", "040904e4", "000004b0"] {
        if !codepages.iter().any(|c| c.eq_ignore_ascii_case(fallback)) {
            codepages.push(fallback.to_string());
        }
    }

    let mut out = PeVersionMetadata::default();
    for cp in &codepages {
        if out.original_filename.is_none() {
            out.original_filename = unsafe {
                query_string_value(&buffer, &format!(r"\StringFileInfo\{cp}\OriginalFilename"))
            };
        }
        if out.product_name.is_none() {
            out.product_name = unsafe {
                query_string_value(&buffer, &format!(r"\StringFileInfo\{cp}\ProductName"))
            };
        }
        if out.file_description.is_none() {
            out.file_description = unsafe {
                query_string_value(&buffer, &format!(r"\StringFileInfo\{cp}\FileDescription"))
            };
        }
        if out.internal_name.is_none() {
            out.internal_name = unsafe {
                query_string_value(&buffer, &format!(r"\StringFileInfo\{cp}\InternalName"))
            };
        }
        if out.original_filename.is_some()
            && out.product_name.is_some()
            && out.file_description.is_some()
            && out.internal_name.is_some()
        {
            break;
        }
    }

    (!out.is_empty()).then_some(out)
}

#[cfg(not(windows))]
pub fn read_pe_version_metadata(_path: &Path) -> Option<PeVersionMetadata> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_missing_and_non_pe_files_gracefully() {
        let missing = Path::new(r"C:\nonexistent\definitely_missing_binary.exe");
        assert_eq!(read_pe_version_metadata(missing), None);

        let mut cache = PeMetaCache::default();
        assert_eq!(
            cache.get_or_query(r"C:\nonexistent\definitely_missing_binary.exe"),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn reads_real_windows_system_exe_version_info_and_caches_it() {
        let notepad = Path::new(r"C:\Windows\System32\notepad.exe");
        if notepad.is_file() {
            let meta = read_pe_version_metadata(notepad).expect("notepad.exe has version info");
            assert!(
                meta.original_filename
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("notepad")),
                "unexpected OriginalFilename: {:?}",
                meta.original_filename
            );
            let mut cache = PeMetaCache::default();
            let first = cache.get_or_query(r"C:\Windows\System32\notepad.exe");
            let second = cache.get_or_query(r"C:\Windows\System32\notepad.exe");
            assert_eq!(first, second);
        }
    }
}

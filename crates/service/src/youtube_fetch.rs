use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use catguard_core::{MetadataProvider, ProviderError, ThumbnailProvider, VideoMetadata};
use serde_json::Value;

const MAX_META_LOOKUP_ENTRIES: usize = 512;

#[cfg(windows)]
mod win_http {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use catguard_core::ProviderError;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    const ERROR_WINHTTP_TIMEOUT: u32 = 12002;
    const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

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

    fn map_winhttp_error(context: &str, err: u32) -> ProviderError {
        let msg = format!("{context}: winhttp error {err}");
        if err == ERROR_WINHTTP_TIMEOUT {
            ProviderError::Timeout(msg)
        } else {
            ProviderError::NetworkOrTransient(msg)
        }
    }

    pub fn https_request(
        verb: &str,
        host: &str,
        path_and_query: &str,
        extra_headers: &str,
        request_body: Option<&[u8]>,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ProviderError> {
        unsafe {
            let ua_w = to_wide_null(USER_AGENT);
            let session = WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
            if session.is_null() {
                return Err(map_winhttp_error("WinHttpOpen", GetLastError()));
            }
            let _session_guard = HInternetGuard(session);

            // Resolve=6s, Connect=6s, Send=6s, Receive=10s
            WinHttpSetTimeouts(session, 6000, 6000, 6000, 10000);

            let host_w = to_wide_null(host);
            let connect = WinHttpConnect(session, host_w.as_ptr(), 443, 0);
            if connect.is_null() {
                return Err(map_winhttp_error("WinHttpConnect", GetLastError()));
            }
            let _connect_guard = HInternetGuard(connect);

            let verb_w = to_wide_null(verb);
            let path_w = to_wide_null(path_and_query);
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
                return Err(map_winhttp_error("WinHttpOpenRequest", GetLastError()));
            }
            let _req_guard = HInternetGuard(request);

            let headers_w = if extra_headers.is_empty() {
                None
            } else {
                Some(to_wide_null(extra_headers))
            };
            let (hdr_ptr, hdr_len) = match headers_w.as_ref() {
                Some(buf) => (buf.as_ptr(), (buf.len().saturating_sub(1)) as u32),
                None => (ptr::null(), 0),
            };
            let (body_ptr, body_len) = match request_body {
                Some(b) => (b.as_ptr().cast(), b.len() as u32),
                None => (ptr::null(), 0),
            };

            let sent = WinHttpSendRequest(
                request,
                hdr_ptr,
                hdr_len,
                body_ptr,
                body_len,
                body_len,
                0,
            );
            if sent == 0 {
                return Err(map_winhttp_error("WinHttpSendRequest", GetLastError()));
            }

            if WinHttpReceiveResponse(request, ptr::null_mut()) == 0 {
                return Err(map_winhttp_error("WinHttpReceiveResponse", GetLastError()));
            }

            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let ok_status = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status_code as *mut u32).cast(),
                &mut status_len,
                ptr::null_mut(),
            );
            if ok_status == 0 {
                return Err(map_winhttp_error("WinHttpQueryHeaders", GetLastError()));
            }
            if status_code == 404 || status_code == 410 {
                return Err(ProviderError::NotFound(format!(
                    "HTTP {status_code} for https://{host}{path_and_query}"
                )));
            }
            if !(200..300).contains(&status_code) {
                return Err(ProviderError::NetworkOrTransient(format!(
                    "HTTP {status_code} for https://{host}{path_and_query}"
                )));
            }

            let mut body = Vec::new();
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(request, &mut avail) == 0 {
                    return Err(map_winhttp_error(
                        "WinHttpQueryDataAvailable",
                        GetLastError(),
                    ));
                }
                if avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(64 * 1024);
                let remaining = max_bytes.saturating_sub(body.len());
                if remaining == 0 {
                    break;
                }
                let mut chunk = vec![0u8; to_read.min(remaining)];
                let mut downloaded: u32 = 0;
                if WinHttpReadData(
                    request,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut downloaded,
                ) == 0
                {
                    return Err(map_winhttp_error("WinHttpReadData", GetLastError()));
                }
                if downloaded == 0 {
                    break;
                }
                chunk.truncate(downloaded as usize);
                body.extend_from_slice(&chunk);
            }

            Ok(body)
        }
    }

    pub fn https_get(
        host: &str,
        path_and_query: &str,
        extra_headers: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ProviderError> {
        https_request("GET", host, path_and_query, extra_headers, None, max_bytes)
    }

    pub fn https_post_json(
        host: &str,
        path_and_query: &str,
        extra_headers: &str,
        json_body: &[u8],
        max_bytes: usize,
    ) -> Result<Vec<u8>, ProviderError> {
        https_request(
            "POST",
            host,
            path_and_query,
            extra_headers,
            Some(json_body),
            max_bytes,
        )
    }
}

#[cfg(not(windows))]
mod win_http {
    use catguard_core::ProviderError;
    pub fn https_get(
        _host: &str,
        _path_and_query: &str,
        _extra_headers: &str,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::NetworkOrTransient(
            "WinHTTP is only available on Windows".to_string(),
        ))
    }

    pub fn https_post_json(
        _host: &str,
        _path_and_query: &str,
        _extra_headers: &str,
        _json_body: &[u8],
        _max_bytes: usize,
    ) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::NetworkOrTransient(
            "WinHTTP is only available on Windows".to_string(),
        ))
    }
}

/// Scans a balanced JSON object starting at `start_brace` (`'{'`), respecting
/// JSON string literals and backslash escapes.
pub fn extract_json_object_from(text: &str, start_brace: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.get(start_brace) != Some(&b'{') {
        return None;
    }

    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (offset, &b) in bytes[start_brace..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start_brace..=start_brace + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_player_response_json(html: &str) -> Option<&str> {
    let mut search_from = 0usize;
    while let Some(rel) = html[search_from..].find("ytInitialPlayerResponse") {
        let pos = search_from + rel + "ytInitialPlayerResponse".len();
        let tail = &html[pos..html.len().min(pos + 64)];
        if let Some(eq_rel) = tail.find('=') {
            let after_eq = pos + eq_rel + 1;
            let ws_tail = &html[after_eq..html.len().min(after_eq + 32)];
            if let Some(brace_rel) = ws_tail.find('{') {
                let brace_pos = after_eq + brace_rel;
                if let Some(obj) = extract_json_object_from(html, brace_pos) {
                    return Some(obj);
                }
            }
        }
        search_from = pos;
    }
    None
}

fn video_metadata_from_details(video_id: &str, details: &Value, is_short_hint: bool) -> Result<VideoMetadata, ProviderError> {
    let channel_id = details
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let title = details
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let channel_name = details
        .get("author")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let description = details
        .get("shortDescription")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let duration_sec = details
        .get("lengthSeconds")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u32>().ok())
                .or_else(|| v.as_u64().map(|n| n as u32))
        });

    if channel_id.is_empty() || title.is_empty() {
        return Err(ProviderError::InvalidData(format!(
            "missing channelId or title in videoDetails for '{video_id}'"
        )));
    }

    let is_short = is_short_hint || duration_sec.is_some_and(|d| d <= 60);
    Ok(VideoMetadata {
        video_id: video_id.to_string(),
        channel_id,
        channel_name,
        title,
        description,
        duration_sec,
        is_short: Some(is_short),
    })
}

/// Parses YouTube InnerTube `/youtubei/v1/player` JSON into [`VideoMetadata`].
pub fn parse_innertube_player_metadata(
    video_id: &str,
    json_str: &str,
) -> Result<VideoMetadata, ProviderError> {
    let root: Value = serde_json::from_str(json_str).map_err(|e| {
        ProviderError::InvalidData(format!(
            "invalid InnerTube JSON for '{video_id}': {e}"
        ))
    })?;
    if let Some(details) = root.get("videoDetails") {
        return video_metadata_from_details(video_id, details, false);
    }
    if let Some(status) = root
        .get("playabilityStatus")
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str)
    {
        if status.eq_ignore_ascii_case("ERROR") {
            return Err(ProviderError::NotFound(format!(
                "YouTube video '{video_id}' is unavailable (status={status})"
            )));
        }
    }
    Err(ProviderError::InvalidData(format!(
        "missing videoDetails in InnerTube response for '{video_id}'"
    )))
}

/// Parses YouTube `/oembed` JSON into [`VideoMetadata`] as a rate-limit-resilient fallback.
pub fn parse_oembed_metadata(
    video_id: &str,
    json_str: &str,
) -> Result<VideoMetadata, ProviderError> {
    let root: Value = serde_json::from_str(json_str).map_err(|e| {
        ProviderError::InvalidData(format!("invalid oEmbed JSON for '{video_id}': {e}"))
    })?;
    let title = root
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let author = root
        .get("author_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if title.is_empty() {
        return Err(ProviderError::InvalidData(format!(
            "missing title in oEmbed response for '{video_id}'"
        )));
    }
    let channel_id = if author.is_empty() {
        "oembed:unknown".to_string()
    } else {
        format!("oembed:{author}")
    };
    Ok(VideoMetadata {
        video_id: video_id.to_string(),
        channel_id,
        channel_name: author,
        title,
        description: String::new(),
        duration_sec: None,
        is_short: Some(false),
    })
}

/// Parses YouTube watch-page HTML to extract [`VideoMetadata`].
pub fn parse_watch_page_metadata(video_id: &str, html: &str) -> Result<VideoMetadata, ProviderError> {
    let is_short_hint = html.contains(&format!("youtube.com/shorts/{video_id}"));

    if let Some(json_str) = find_player_response_json(html) {
        if let Ok(root) = serde_json::from_str::<Value>(json_str) {
            if let Some(details) = root.get("videoDetails") {
                return video_metadata_from_details(video_id, details, is_short_hint);
            }
            if let Some(status) = root
                .get("playabilityStatus")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str)
            {
                if status.eq_ignore_ascii_case("ERROR") {
                    return Err(ProviderError::NotFound(format!(
                        "YouTube video '{video_id}' is unavailable (status={status})"
                    )));
                }
            }
        }
    }

    // Fallback: locate `"videoDetails":{...}` directly in the document.
    let marker = "\"videoDetails\":";
    if let Some(pos) = html.find(marker) {
        let after = pos + marker.len();
        let ws_tail = &html[after..html.len().min(after + 16)];
        if let Some(brace_rel) = ws_tail.find('{') {
            if let Some(obj_str) = extract_json_object_from(html, after + brace_rel) {
                if let Ok(details) = serde_json::from_str::<Value>(obj_str) {
                    return video_metadata_from_details(video_id, &details, is_short_hint);
                }
            }
        }
    }

    Err(ProviderError::InvalidData(format!(
        "could not locate ytInitialPlayerResponse.videoDetails for '{video_id}'"
    )))
}

/// Decodes common XML/HTML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#NNN;`, `&#xHHH;`).
pub fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn extract_tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some(&xml[start..end])
}

/// Parses YouTube's public channel Atom RSS feed (`/feeds/videos.xml?channel_id=...`).
pub fn parse_channel_rss_videos(channel_id: &str, xml: &str, limit: usize) -> Vec<VideoMetadata> {
    let mut out = Vec::new();
    let mut rest = xml;
    while out.len() < limit {
        let Some(start) = rest.find("<entry>") else {
            break;
        };
        let after_start = &rest[start + "<entry>".len()..];
        let Some(end) = after_start.find("</entry>") else {
            break;
        };
        let entry = &after_start[..end];
        rest = &after_start[end + "</entry>".len()..];

        let Some(vid_raw) = extract_tag_text(entry, "yt:videoId") else {
            continue;
        };
        let video_id = decode_xml_entities(vid_raw).trim().to_string();
        if video_id.is_empty() {
            continue;
        }
        let ch_id = extract_tag_text(entry, "yt:channelId")
            .map(|s| decode_xml_entities(s).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| channel_id.to_string());
        let title = extract_tag_text(entry, "title")
            .map(|s| decode_xml_entities(s).trim().to_string())
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let channel_name = extract_tag_text(entry, "author")
            .and_then(|author_xml| extract_tag_text(author_xml, "name"))
            .map(|s| decode_xml_entities(s).trim().to_string())
            .unwrap_or_default();
        let description = extract_tag_text(entry, "media:description")
            .map(|s| decode_xml_entities(s).trim().to_string())
            .unwrap_or_default();
        let is_short = entry.contains("/shorts/");

        out.push(VideoMetadata {
            video_id,
            channel_id: ch_id,
            channel_name,
            title,
            description,
            duration_sec: None,
            is_short: Some(is_short),
        });
    }
    out
}

/// Shared lookup map storing `video_id -> (title, channel_name)` for UI/logging display.
pub type MetaLookup = Arc<Mutex<HashMap<String, (String, String)>>>;

pub struct YouTubeMetadataProvider {
    meta_lookup: MetaLookup,
}

impl YouTubeMetadataProvider {
    pub fn new(meta_lookup: MetaLookup) -> Self {
        Self { meta_lookup }
    }

    fn remember(&self, meta: &VideoMetadata) {
        if let Ok(mut map) = self.meta_lookup.lock() {
            if map.len() >= MAX_META_LOOKUP_ENTRIES {
                map.clear();
            }
            map.insert(
                meta.video_id.clone(),
                (meta.title.clone(), meta.channel_name.clone()),
            );
        }
    }
}

impl MetadataProvider for YouTubeMetadataProvider {
    fn fetch_video_metadata(&self, video_id: &str) -> Result<VideoMetadata, ProviderError> {
        // 1. Primary: InnerTube player JSON (avoids HTML /watch HTTP 429 rate limits).
        let payload = serde_json::json!({
            "videoId": video_id,
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20250101.00.00",
                    "hl": "en"
                }
            }
        });
        let payload_bytes = serde_json::to_vec(&payload).unwrap_or_default();
        let it_headers = "Content-Type: application/json\r\nAccept-Language: en-US,en;q=0.9\r\n";
        let it_err = match win_http::https_post_json(
            "www.youtube.com",
            "/youtubei/v1/player?prettyPrint=false",
            it_headers,
            &payload_bytes,
            2 * 1024 * 1024,
        ) {
            Ok(body) => {
                let text = String::from_utf8_lossy(&body);
                match parse_innertube_player_metadata(video_id, &text) {
                    Ok(meta) => {
                        self.remember(&meta);
                        return Ok(meta);
                    }
                    Err(e) => e,
                }
            }
            Err(e) => e,
        };

        // 2. Fallback 1: /watch HTML scraping.
        let path = format!("/watch?v={video_id}&hl=en");
        let headers = "Accept-Language: en-US,en;q=0.9\r\nCookie: SOCS=CAI\r\n";
        let watch_err = match win_http::https_get("www.youtube.com", &path, headers, 4 * 1024 * 1024)
        {
            Ok(body) => {
                let html = String::from_utf8_lossy(&body);
                match parse_watch_page_metadata(video_id, &html) {
                    Ok(meta) => {
                        self.remember(&meta);
                        return Ok(meta);
                    }
                    Err(e) => e,
                }
            }
            Err(e) => e,
        };

        // 3. Fallback 2: lightweight /oembed JSON (keeps title/channel/thumbnail scoring working).
        let oembed_path =
            format!("/oembed?url=https://www.youtube.com/watch?v={video_id}&format=json");
        let oembed_err = match win_http::https_get(
            "www.youtube.com",
            &oembed_path,
            "Accept-Language: en-US,en;q=0.9\r\n",
            256 * 1024,
        ) {
            Ok(body) => {
                let text = String::from_utf8_lossy(&body);
                match parse_oembed_metadata(video_id, &text) {
                    Ok(meta) => {
                        self.remember(&meta);
                        return Ok(meta);
                    }
                    Err(e) => e,
                }
            }
            Err(e) => e,
        };

        Err(ProviderError::NetworkOrTransient(format!(
            "all metadata endpoints failed for '{video_id}' (innertube: {it_err}; watch: {watch_err}; oembed: {oembed_err})"
        )))
    }

    fn fetch_channel_recent_videos(
        &self,
        channel_id: &str,
        limit: usize,
    ) -> Result<Vec<VideoMetadata>, ProviderError> {
        if channel_id.starts_with("oembed:") {
            return Ok(Vec::new());
        }
        let path = format!("/feeds/videos.xml?channel_id={channel_id}");
        let headers = "Accept-Language: en-US,en;q=0.9\r\n";
        match win_http::https_get("www.youtube.com", &path, headers, 1024 * 1024) {
            Ok(body) => {
                let xml = String::from_utf8_lossy(&body);
                Ok(parse_channel_rss_videos(channel_id, &xml, limit))
            }
            // Some topic/system channels have no public RSS feed, or RSS may temporarily return 429;
            // continue with per-video title + thumbnail scoring instead of failing open.
            Err(ProviderError::NotFound(_)) => Ok(Vec::new()),
            Err(ProviderError::NetworkOrTransient(msg)) if msg.contains("HTTP 429") => {
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }
}

pub struct YouTubeThumbnailProvider;

impl ThumbnailProvider for YouTubeThumbnailProvider {
    fn fetch_thumbnail(&self, video_id: &str) -> Result<Vec<u8>, ProviderError> {
        let mq_path = format!("/vi/{video_id}/mqdefault.jpg");
        match win_http::https_get("i.ytimg.com", &mq_path, "", 2 * 1024 * 1024) {
            Ok(bytes) => Ok(bytes),
            Err(ProviderError::NotFound(_)) => {
                let hq_path = format!("/vi/{video_id}/hqdefault.jpg");
                win_http::https_get("i.ytimg.com", &hq_path, "", 2 * 1024 * 1024)
            }
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balanced_json_extractor_handles_nested_and_escaped_braces() {
        let sample = r#"var ytInitialPlayerResponse = {"videoDetails":{"title":"Say \"{hi}\" \\ ok","channelId":"UC123"},"playabilityStatus":{"status":"OK"}}; var other = {};"#;
        let obj = find_player_response_json(sample).unwrap();
        let val: Value = serde_json::from_str(obj).unwrap();
        assert_eq!(val["videoDetails"]["channelId"], "UC123");
        assert_eq!(val["videoDetails"]["title"], "Say \"{hi}\" \\ ok");
    }

    #[test]
    fn parses_watch_page_metadata_and_shorts_flag() {
        let html = r#"
        <html><head><link rel="canonical" href="https://www.youtube.com/watch?v=aircAruvnKk"></head>
        <body><script>
        var ytInitialPlayerResponse = {"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"aircAruvnKk","title":"But what is a neural network?","lengthSeconds":"1153","channelId":"UCYO_jab_esuFRV4b17AJtAw","shortDescription":"Learn deep learning!","author":"3Blue1Brown"}};
        </script></body></html>"#;
        let meta = parse_watch_page_metadata("aircAruvnKk", html).unwrap();
        assert_eq!(meta.video_id, "aircAruvnKk");
        assert_eq!(meta.channel_id, "UCYO_jab_esuFRV4b17AJtAw");
        assert_eq!(meta.channel_name, "3Blue1Brown");
        assert_eq!(meta.title, "But what is a neural network?");
        assert_eq!(meta.description, "Learn deep learning!");
        assert_eq!(meta.duration_sec, Some(1153));
        assert_eq!(meta.is_short, Some(false));
    }

    #[test]
    fn parses_fallback_video_details_without_player_response_var() {
        let html = r#"<script>window.x = {"videoDetails":{"videoId":"abc12345678","title":"Quick Short","lengthSeconds":"42","channelId":"UC_S","author":"Maker"}};</script>"#;
        let meta = parse_watch_page_metadata("abc12345678", html).unwrap();
        assert_eq!(meta.is_short, Some(true));
        assert_eq!(meta.duration_sec, Some(42));
    }

    #[test]
    fn decodes_xml_entities_and_parses_channel_rss() {
        assert_eq!(decode_xml_entities("A &amp; B &lt;3&gt; &quot;x&quot; &#39;y&#39; &#x21;"), "A & B <3> \"x\" 'y' !");
        let xml = r#"
        <feed>
          <entry>
            <yt:videoId>vid00000001</yt:videoId>
            <yt:channelId>UC_TEST</yt:channelId>
            <title>Intro to Rust &amp; Lifetimes</title>
            <link rel="alternate" href="https://www.youtube.com/watch?v=vid00000001"/>
            <author><name>Rust Lab</name></author>
            <media:group><media:description>Learn ownership &amp; borrowing.</media:description></media:group>
          </entry>
          <entry>
            <yt:videoId>vid00000002</yt:videoId>
            <yt:channelId>UC_TEST</yt:channelId>
            <title>Short clip</title>
            <link rel="alternate" href="https://www.youtube.com/shorts/vid00000002"/>
            <author><name>Rust Lab</name></author>
            <media:group><media:description>Fast tip</media:description></media:group>
          </entry>
        </feed>"#;
        let items = parse_channel_rss_videos("UC_TEST", xml, 5);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Intro to Rust & Lifetimes");
        assert_eq!(items[0].channel_name, "Rust Lab");
        assert_eq!(items[0].is_short, Some(false));
        assert_eq!(items[1].is_short, Some(true));
    }

    #[test]
    fn parses_innertube_and_oembed_metadata() {
        let it_json = r#"{"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"2SalCpcfdJI","title":"Atrioc Reacts to Europe","lengthSeconds":"1234","channelId":"UCU04k19bgQ9uVDkLWog-B_w","shortDescription":"React stream","author":"Coffee Cow"}}"#;
        let meta = parse_innertube_player_metadata("2SalCpcfdJI", it_json).unwrap();
        assert_eq!(meta.title, "Atrioc Reacts to Europe");
        assert_eq!(meta.channel_id, "UCU04k19bgQ9uVDkLWog-B_w");
        assert_eq!(meta.channel_name, "Coffee Cow");
        assert_eq!(meta.description, "React stream");
        assert_eq!(meta.duration_sec, Some(1234));
        assert_eq!(meta.is_short, Some(false));

        let unavail = r#"{"playabilityStatus":{"status":"ERROR"}}"#;
        assert!(matches!(
            parse_innertube_player_metadata("bad00000000", unavail),
            Err(ProviderError::NotFound(_))
        ));

        let oembed = r#"{"title":"Fallback Video Title","author_name":"Some Channel","author_url":"https://www.youtube.com/@SomeChannel"}"#;
        let om = parse_oembed_metadata("2SalCpcfdJI", oembed).unwrap();
        assert_eq!(om.title, "Fallback Video Title");
        assert_eq!(om.channel_name, "Some Channel");
        assert_eq!(om.channel_id, "oembed:Some Channel");
        assert!(om.validate().is_ok());
    }

    #[test]
    #[ignore = "live network check against YouTube InnerTube player endpoint"]
    fn live_fetches_youtube_metadata_via_innertube() {
        let lookup: MetaLookup = Arc::new(Mutex::new(HashMap::new()));
        let prov = YouTubeMetadataProvider::new(lookup);
        let meta = prov
            .fetch_video_metadata("2SalCpcfdJI")
            .expect("expected InnerTube/fallback metadata for 2SalCpcfdJI");
        println!(
            "Fetched: id={} ch={} ({}) title={:?} desc_len={}",
            meta.video_id,
            meta.channel_name,
            meta.channel_id,
            meta.title,
            meta.description.len()
        );
        assert!(!meta.title.is_empty());
        assert!(!meta.channel_id.is_empty());
    }
}

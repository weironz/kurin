use std::fmt;

use serde::de::DeserializeOwned;

#[cfg(all(feature = "web", target_arch = "wasm32"))]
mod wasm;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
use wasm as imp;

#[cfg(all(feature = "desktop", not(target_arch = "wasm32")))]
mod native;
#[cfg(all(feature = "desktop", not(target_arch = "wasm32")))]
use native as imp;

#[cfg(not(any(
    all(feature = "web", target_arch = "wasm32"),
    all(feature = "desktop", not(target_arch = "wasm32"))
)))]
mod stub {
    use super::{ClientApiError, HttpMethod, SseStatus};

    pub struct SseHandleInner;

    impl SseHandleInner {
        pub fn close(&mut self) {}
    }

    pub async fn api_request(
        _method: HttpMethod,
        _url_path: &str,
        _json_body: Option<String>,
        _content_type_json: bool,
    ) -> Result<(u16, String), ClientApiError> {
        Err(ClientApiError::network(
            "kurin-ui built without a runtime platform feature (--features web or --features desktop)",
        ))
    }

    pub fn subscribe_operation_events(
        _operation_id: String,
        _initial_last_seq: u64,
        _on_event: impl Fn(serde_json::Value) + 'static,
        _on_status: impl Fn(SseStatus) + 'static,
    ) -> SseHandleInner {
        SseHandleInner
    }

    pub async fn sleep_ms(_ms: u32) {}

    pub fn read_hash_token() -> Option<String> {
        None
    }

    pub fn strip_url_hash() {}

    pub fn load_locale() -> Option<String> {
        None
    }

    pub fn save_locale(_locale: &str) {}

    pub fn set_document_title(_title: &str) {}

    pub fn download_text(_filename: &str, _content: &str, _mime: &str) {}

    pub fn server_url() -> String {
        String::new()
    }

    pub fn set_server_url(_url: &str) {}

    pub fn is_desktop() -> bool {
        false
    }

    pub fn now_epoch_ms() -> u64 {
        0
    }
}

#[cfg(not(any(
    all(feature = "web", target_arch = "wasm32"),
    all(feature = "desktop", not(target_arch = "wasm32"))
)))]
use stub as imp;

pub const API_PREFIX: &str = "/api/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClientApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub diagnostics_json: serde_json::Value,
}

impl ClientApiError {
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    pub fn network(msg: impl Into<String>) -> Self {
        Self {
            status: 0,
            code: "network".to_string(),
            message: msg.into(),
            diagnostics_json: serde_json::Value::Array(Vec::new()),
        }
    }

    pub fn from_response(status: u16, body: &str) -> Self {
        let mut code = default_error_code(status).to_string();
        let mut message = format!("HTTP {status}");
        let mut diagnostics_json = serde_json::Value::Array(Vec::new());

        if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
            if let Some(obj) = value.as_object() {
                if let Some(c) = obj.get("code").and_then(|v| v.as_str()) {
                    code = c.to_string();
                }
                if let Some(m) = obj.get("message").and_then(|v| v.as_str()) {
                    message = m.to_string();
                }
                if let Some(d) = obj.get("diagnostics") {
                    diagnostics_json = d.clone();
                }
            }
        } else if !body.trim().is_empty() {
            message = body.trim().to_string();
        }

        Self {
            status,
            code,
            message,
            diagnostics_json,
        }
    }
}

impl fmt::Display for ClientApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ClientApiError {}

pub fn default_error_code(status: u16) -> String {
    match status {
        400 => "invalid-request".to_string(),
        401 => "unauthorized".to_string(),
        403 => "forbidden-host".to_string(),
        404 => "not-found".to_string(),
        409 => "conflict".to_string(),
        422 => "validation-failed".to_string(),
        503 => "unavailable".to_string(),
        _ => format!("http-{status}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SseStatus {
    Connecting,
    Open,
    Reconnecting,
}

/// Active SSE subscription handle. Closing or dropping immediately tears down the underlying stream.
pub struct SseHandle {
    inner: imp::SseHandleInner,
}

impl SseHandle {
    pub fn close(&mut self) {
        self.inner.close();
    }
}

impl Drop for SseHandle {
    fn drop(&mut self) {
        self.inner.close();
    }
}

/// Returns whether `Content-Type: application/json` must be sent to satisfy `kurin-server`'s guard.
///
/// `POST` and `PUT` always require JSON `Content-Type` even with an empty body; `DELETE` requires
/// it when a non-empty body is attached; `GET` never requires it.
pub fn is_json_content_type_required(method: HttpMethod, has_body: bool) -> bool {
    match method {
        HttpMethod::Post | HttpMethod::Put => true,
        HttpMethod::Delete => has_body,
        HttpMethod::Get => false,
    }
}

/// Percent-decode a URL component (e.g. token from `#token=...`).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-encode a query parameter key or value.
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(hex_char(byte >> 4));
                out.push(hex_char(byte & 0x0f));
            }
        }
    }
    out
}

fn hex_char(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

/// Extract a login token from a URL fragment like `#token=abc` (or `#token=abc&foo=bar`).
pub fn extract_hash_token(hash: &str) -> Option<String> {
    let trimmed = hash.trim();
    let raw = trimmed.strip_prefix("#token=")?;
    let value = raw.split('&').next().unwrap_or(raw);
    let decoded = percent_decode(value);
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Parse login input accepting either a raw token or a full URL like `http://host:port/#token=...`.
/// Returns `(optional_base_url, token)`.
pub fn parse_token_input(input: &str) -> (Option<String>, String) {
    let trimmed = input.trim();
    if let Some((before_hash, after_hash)) = trimmed.split_once('#') {
        let hash = format!("#{after_hash}");
        if let Some(token) = extract_hash_token(&hash) {
            if before_hash.contains("://") {
                let origin = extract_origin(before_hash);
                return (Some(origin), token);
            }
            return (None, token);
        }
    }
    (None, trimmed.to_string())
}

fn extract_origin(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.trim_end_matches('/').to_string();
    };
    let after_scheme = &url[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    format!(
        "{}{}",
        &url[..scheme_end + 3],
        &after_scheme[..authority_end]
    )
}

/// Normalize a server base URL by trimming whitespace and trailing slashes.
pub fn normalize_base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// Build an API path with `/api/v1` prefix and URL-encoded query parameters (skipping empty values).
pub fn build_api_url_path(path: &str, query: &[(&str, &str)]) -> String {
    let normalized = if path.starts_with(API_PREFIX) {
        path.to_string()
    } else if path.starts_with('/') {
        format!("{API_PREFIX}{path}")
    } else {
        format!("{API_PREFIX}/{path}")
    };
    let pairs: Vec<String> = query
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect();
    if pairs.is_empty() {
        normalized
    } else {
        format!("{normalized}?{}", pairs.join("&"))
    }
}

/// Incremental SSE frame parser handling `\r\n`/`\n`, comments, `id:`, multi-line `data:`, and chunk splits.
#[derive(Default)]
pub struct SseFrameParser {
    buffer: String,
    current_id: Option<u64>,
    data_lines: Vec<String>,
}

impl SseFrameParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<(Option<u64>, String)> {
        self.buffer.push_str(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let mut line = self.buffer.drain(..=pos).collect::<String>();
            if line.ends_with('\n') {
                line.pop();
            }
            if line.ends_with('\r') {
                line.pop();
            }
            if let Some(ev) = self.process_line(&line) {
                events.push(ev);
            }
        }
        events
    }

    fn process_line(&mut self, line: &str) -> Option<(Option<u64>, String)> {
        if line.is_empty() {
            if self.data_lines.is_empty() {
                self.current_id = None;
                return None;
            }
            let data = self.data_lines.join("\n");
            self.data_lines.clear();
            let id = self.current_id.take();
            return Some((id, data));
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            let val = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if let Ok(parsed) = val.parse::<u64>() {
                self.current_id = Some(parsed);
            }
        } else if let Some(rest) = line.strip_prefix("data:") {
            let val = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(val.to_string());
        }
        None
    }
}

/// Extract sequence number from an SSE frame id field and/or parsed JSON event envelope.
pub fn resolve_sse_seq(frame_id: Option<u64>, payload: &serde_json::Value) -> Option<u64> {
    if let Some(id) = frame_id {
        if id > 0 {
            return Some(id);
        }
    }
    payload.get("seq").and_then(|v| v.as_u64())
}

/// Execute an HTTP request under `/api/v1` and return `(status, raw_body)`.
///
/// Always attaches `Content-Type: application/json` for `POST` and `PUT` (sending `"{}"` when
/// `body` is `None`), and for `DELETE` when `body` is `Some`.
pub async fn api_fetch_raw(
    method: HttpMethod,
    path: &str,
    query: &[(&str, &str)],
    body: Option<&serde_json::Value>,
) -> Result<(u16, String), ClientApiError> {
    let url_path = build_api_url_path(path, query);
    let need_json_ct = is_json_content_type_required(method, body.is_some());
    let json_body = match body {
        Some(value) => Some(serde_json::to_string(value).map_err(|e| {
            ClientApiError::network(format!("failed to serialize request body: {e}"))
        })?),
        None if need_json_ct => Some("{}".to_string()),
        None => None,
    };
    let (status, text) = imp::api_request(method, &url_path, json_body, need_json_ct).await?;
    if !(200..300).contains(&status) {
        return Err(ClientApiError::from_response(status, &text));
    }
    Ok((status, text))
}

/// Execute an HTTP request under `/api/v1` and deserialize the JSON response body.
pub async fn api_fetch_json<T: DeserializeOwned>(
    method: HttpMethod,
    path: &str,
    query: &[(&str, &str)],
    body: Option<&serde_json::Value>,
) -> Result<T, ClientApiError> {
    let (status, text) = api_fetch_raw(method, path, query, body).await?;
    serde_json::from_str::<T>(&text).map_err(|e| ClientApiError {
        status,
        code: "invalid-response".to_string(),
        message: format!("failed to decode JSON response: {e}"),
        diagnostics_json: serde_json::Value::Array(Vec::new()),
    })
}

/// Execute an HTTP request under `/api/v1` when no JSON response body is needed (e.g. 204).
pub async fn api_fetch_empty(
    method: HttpMethod,
    path: &str,
    query: &[(&str, &str)],
    body: Option<&serde_json::Value>,
) -> Result<(), ClientApiError> {
    let _ = api_fetch_raw(method, path, query, body).await?;
    Ok(())
}

pub fn subscribe_operation_events(
    operation_id: String,
    initial_last_seq: u64,
    on_event: impl Fn(serde_json::Value) + 'static,
    on_status: impl Fn(SseStatus) + 'static,
) -> SseHandle {
    SseHandle {
        inner: imp::subscribe_operation_events(operation_id, initial_last_seq, on_event, on_status),
    }
}

pub async fn sleep_ms(ms: u32) {
    imp::sleep_ms(ms).await;
}

pub fn read_hash_token() -> Option<String> {
    imp::read_hash_token()
}

pub fn strip_url_hash() {
    imp::strip_url_hash();
}

pub fn load_locale() -> Option<String> {
    imp::load_locale()
}

pub fn save_locale(locale: &str) {
    imp::save_locale(locale);
}

pub fn set_document_title(title: &str) {
    imp::set_document_title(title);
}

pub fn download_text(filename: &str, content: &str, mime: &str) {
    imp::download_text(filename, content, mime);
}

pub fn server_url() -> String {
    imp::server_url()
}

pub fn set_server_url(url: &str) {
    imp::set_server_url(url);
}

pub fn is_desktop() -> bool {
    imp::is_desktop()
}

pub fn now_epoch_ms() -> u64 {
    imp::now_epoch_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_hash_token_cases() {
        assert_eq!(
            extract_hash_token("#token=abc123"),
            Some("abc123".to_string())
        );
        assert_eq!(
            extract_hash_token("#token=a%2Bb%3Dc"),
            Some("a+b=c".to_string())
        );
        assert_eq!(
            extract_hash_token("#token=xyz&foo=bar"),
            Some("xyz".to_string())
        );
        assert_eq!(extract_hash_token("#token="), None);
        assert_eq!(extract_hash_token("#other=abc"), None);
        assert_eq!(extract_hash_token(""), None);
    }

    #[test]
    fn parse_token_input_cases() {
        assert_eq!(
            parse_token_input("  raw-token-123  "),
            (None, "raw-token-123".to_string())
        );
        assert_eq!(
            parse_token_input("http://127.0.0.1:7080/#token=my%20tok"),
            (
                Some("http://127.0.0.1:7080".to_string()),
                "my tok".to_string()
            )
        );
        assert_eq!(
            parse_token_input("https://kurin.example.com:8443/ui?a=1#token=sec42"),
            (
                Some("https://kurin.example.com:8443".to_string()),
                "sec42".to_string()
            )
        );
        assert_eq!(
            parse_token_input("#token=only-hash"),
            (None, "only-hash".to_string())
        );
    }

    #[test]
    fn json_content_type_rules() {
        assert!(!is_json_content_type_required(HttpMethod::Get, false));
        assert!(!is_json_content_type_required(HttpMethod::Get, true));
        assert!(is_json_content_type_required(HttpMethod::Post, false));
        assert!(is_json_content_type_required(HttpMethod::Post, true));
        assert!(is_json_content_type_required(HttpMethod::Put, false));
        assert!(is_json_content_type_required(HttpMethod::Put, true));
        assert!(!is_json_content_type_required(HttpMethod::Delete, false));
        assert!(is_json_content_type_required(HttpMethod::Delete, true));
    }

    #[test]
    fn sse_frame_parser_handles_chunks_comments_and_multiline() {
        let mut parser = SseFrameParser::new();
        assert!(parser.feed(":ping\n\n").is_empty());
        assert!(parser.feed("id: 7\r\nda").is_empty());
        let events = parser.feed("ta: {\"seq\":7,\"kind\":\"log\"}\r\n\r\n");
        assert_eq!(
            events,
            vec![(Some(7), "{\"seq\":7,\"kind\":\"log\"}".to_string())]
        );
        let multi = parser.feed("id: 8\ndata: line1\ndata: line2\n\n");
        assert_eq!(multi, vec![(Some(8), "line1\nline2".to_string())]);
    }

    #[test]
    fn url_builder_encodes_and_skips_empty() {
        assert_eq!(
            build_api_url_path("/operations", &[("cluster", "prod 1"), ("state", "")]),
            "/api/v1/operations?cluster=prod%201"
        );
        assert_eq!(
            build_api_url_path("/api/v1/session", &[]),
            "/api/v1/session"
        );
    }
}

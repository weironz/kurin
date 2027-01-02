use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::{
    normalize_base_url, percent_encode, resolve_sse_seq, ClientApiError, HttpMethod,
    SseFrameParser, SseStatus,
};

const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:7080";
const BASE_DELAY_MS: u64 = 500;
const MAX_DELAY_MS: u64 = 15_000;

static SERVER_URL: OnceLock<RwLock<String>> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static TOKEN_CONSUMED: AtomicBool = AtomicBool::new(false);

fn server_url_lock() -> &'static RwLock<String> {
    SERVER_URL.get_or_init(|| {
        let initial = std::env::var("KURIN_SERVER_URL")
            .ok()
            .map(|s| normalize_base_url(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SERVER_URL.to_string());
        RwLock::new(initial)
    })
}

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .cookie_store(true)
            .build()
            .expect("failed to build reqwest client")
    })
}

fn full_url(url_path: &str) -> String {
    format!("{}{}", server_url(), url_path)
}

pub async fn api_request(
    method: HttpMethod,
    url_path: &str,
    json_body: Option<String>,
    content_type_json: bool,
) -> Result<(u16, String), ClientApiError> {
    let client = http_client();
    let url = full_url(url_path);
    let mut req = match method {
        HttpMethod::Get => client.get(&url),
        HttpMethod::Post => client.post(&url),
        HttpMethod::Put => client.put(&url),
        HttpMethod::Delete => client.delete(&url),
    };
    if content_type_json {
        req = req.header(reqwest::header::CONTENT_TYPE, "application/json");
    }
    if let Some(body) = json_body {
        req = req.body(body);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ClientApiError::network(format!("request failed: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| ClientApiError::network(format!("failed to read response body: {e}")))?;
    Ok((status, text))
}

enum SseMsg {
    Event(serde_json::Value),
    Status(SseStatus),
}

pub struct SseHandleInner {
    closed: Arc<AtomicBool>,
    net_abort: Option<AbortHandle>,
}

impl SseHandleInner {
    pub fn close(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(handle) = self.net_abort.take() {
            handle.abort();
        }
    }
}

pub fn subscribe_operation_events(
    operation_id: String,
    initial_last_seq: u64,
    on_event: impl Fn(serde_json::Value) + 'static,
    on_status: impl Fn(SseStatus) + 'static,
) -> SseHandleInner {
    let closed = Arc::new(AtomicBool::new(false));
    let (tx, mut rx) = mpsc::unbounded_channel::<SseMsg>();
    let net_closed = Arc::clone(&closed);

    let net_handle = tokio::spawn(async move {
        let client = http_client().clone();
        let mut last_seq = initial_last_seq;
        let mut retries: u32 = 0;

        while !net_closed.load(Ordering::Relaxed) {
            let _ = tx.send(SseMsg::Status(if retries == 0 {
                SseStatus::Connecting
            } else {
                SseStatus::Reconnecting
            }));

            let base = format!(
                "{}/api/v1/operations/{}/events",
                server_url(),
                percent_encode(&operation_id)
            );
            let url = if last_seq > 0 {
                format!("{base}?after={last_seq}")
            } else {
                base
            };

            let resp = client.get(&url).send().await;
            match resp {
                Ok(mut response) if response.status().is_success() => {
                    retries = 0;
                    let _ = tx.send(SseMsg::Status(SseStatus::Open));
                    let mut parser = SseFrameParser::new();
                    let mut utf8_tail = Vec::<u8>::new();

                    loop {
                        if net_closed.load(Ordering::Relaxed) {
                            return;
                        }
                        match response.chunk().await {
                            Ok(Some(chunk)) => {
                                utf8_tail.extend_from_slice(&chunk);
                                let mut text = String::new();
                                loop {
                                    match std::str::from_utf8(&utf8_tail) {
                                        Ok(s) => {
                                            text.push_str(s);
                                            utf8_tail.clear();
                                            break;
                                        }
                                        Err(err) => {
                                            let valid_up_to = err.valid_up_to();
                                            if valid_up_to > 0 {
                                                text.push_str(
                                                    std::str::from_utf8(&utf8_tail[..valid_up_to])
                                                        .unwrap_or_default(),
                                                );
                                                utf8_tail.drain(..valid_up_to);
                                            }
                                            if let Some(error_len) = err.error_len() {
                                                text.push('\u{FFFD}');
                                                utf8_tail.drain(..error_len);
                                            } else {
                                                break;
                                            }
                                        }
                                    }
                                }
                                for (frame_id, data) in parser.feed(&text) {
                                    let Ok(payload) =
                                        serde_json::from_str::<serde_json::Value>(&data)
                                    else {
                                        continue;
                                    };
                                    let Some(seq) = resolve_sse_seq(frame_id, &payload) else {
                                        continue;
                                    };
                                    if seq <= last_seq {
                                        continue;
                                    }
                                    last_seq = seq;
                                    if tx.send(SseMsg::Event(payload)).is_err() {
                                        return;
                                    }
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
                _ => {}
            }

            if net_closed.load(Ordering::Relaxed) {
                return;
            }
            let factor = 1u64.checked_shl(retries.min(10)).unwrap_or(u64::MAX);
            let delay = BASE_DELAY_MS.saturating_mul(factor).min(MAX_DELAY_MS);
            retries = retries.saturating_add(1);
            let _ = tx.send(SseMsg::Status(SseStatus::Reconnecting));
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    });

    if dioxus::core::Runtime::try_current().is_some() {
        let ui_closed = Arc::clone(&closed);
        dioxus::prelude::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if ui_closed.load(Ordering::Relaxed) {
                    break;
                }
                match msg {
                    SseMsg::Event(ev) => on_event(ev),
                    SseMsg::Status(st) => on_status(st),
                }
            }
        });
    }

    SseHandleInner {
        closed,
        net_abort: Some(net_handle.abort_handle()),
    }
}

pub async fn sleep_ms(ms: u32) {
    tokio::time::sleep(Duration::from_millis(ms as u64)).await;
}

pub fn read_hash_token() -> Option<String> {
    if TOKEN_CONSUMED.swap(true, Ordering::Relaxed) {
        return None;
    }
    std::env::var("KURIN_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn strip_url_hash() {}

fn locale_file_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return Some(PathBuf::from(xdg).join("kurin").join("ui-locale"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("kurin")
            .join("ui-locale"),
    )
}

pub fn load_locale() -> Option<String> {
    let path = locale_file_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn save_locale(locale: &str) {
    let Some(path) = locale_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, locale);
}

pub fn set_document_title(_title: &str) {}

pub fn download_text(filename: &str, content: &str, _mime: &str) {
    let safe_name = std::path::Path::new(filename)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("kurin-export.txt");
    let target_dir = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|h| PathBuf::from(h).join("Downloads"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let path = target_dir.join(safe_name);
    let _ = std::fs::write(path, content);
}

pub fn server_url() -> String {
    server_url_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| DEFAULT_SERVER_URL.to_string())
}

pub fn set_server_url(url: &str) {
    let normalized = normalize_base_url(url);
    if normalized.is_empty() {
        return;
    }
    if let Ok(mut guard) = server_url_lock().write() {
        *guard = normalized;
    }
}

pub fn is_desktop() -> bool {
    true
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

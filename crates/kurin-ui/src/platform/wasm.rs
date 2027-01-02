use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::Array;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobPropertyBag, ErrorEvent, Event, EventSource, Headers, HtmlAnchorElement,
    MessageEvent, Request, RequestCredentials, RequestInit, Response, Url,
};

use super::{
    extract_hash_token, percent_encode, resolve_sse_seq, ClientApiError, HttpMethod, SseStatus,
};

const LOCALE_KEY: &str = "kurin.locale";
const BASE_DELAY_MS: u32 = 500;
const MAX_DELAY_MS: u32 = 15_000;
const HEARTBEAT_TIMEOUT_MS: i32 = 45_000;

fn window() -> Result<web_sys::Window, ClientApiError> {
    web_sys::window().ok_or_else(|| ClientApiError::network("window is unavailable"))
}

pub async fn api_request(
    method: HttpMethod,
    url_path: &str,
    json_body: Option<String>,
    content_type_json: bool,
) -> Result<(u16, String), ClientApiError> {
    let win = window()?;
    let init = RequestInit::new();
    init.set_method(method.as_str());
    init.set_credentials(RequestCredentials::SameOrigin);

    if content_type_json {
        let headers = Headers::new()
            .map_err(|e| ClientApiError::network(format!("failed to create headers: {e:?}")))?;
        headers
            .set("Content-Type", "application/json")
            .map_err(|e| ClientApiError::network(format!("failed to set header: {e:?}")))?;
        init.set_headers(&headers);
    }

    if let Some(body) = json_body {
        init.set_body(&JsValue::from_str(&body));
    }

    let request = Request::new_with_str_and_init(url_path, &init)
        .map_err(|e| ClientApiError::network(format!("failed to create request: {e:?}")))?;
    let resp_val = JsFuture::from(win.fetch_with_request(&request))
        .await
        .map_err(|e| ClientApiError::network(format!("fetch failed: {e:?}")))?;
    let resp: Response = resp_val
        .dyn_into()
        .map_err(|_| ClientApiError::network("invalid fetch response object"))?;
    let status = resp.status();
    let text_promise = resp
        .text()
        .map_err(|e| ClientApiError::network(format!("failed to read response text: {e:?}")))?;
    let text_val = JsFuture::from(text_promise)
        .await
        .map_err(|e| ClientApiError::network(format!("failed to await response text: {e:?}")))?;
    Ok((status, text_val.as_string().unwrap_or_default()))
}

struct StreamState {
    operation_id: String,
    last_seq: u64,
    retries: u32,
    closed: bool,
    es: Option<EventSource>,
    retry_timer: Option<i32>,
    heartbeat_timer: Option<i32>,
    on_open: Option<Closure<dyn FnMut(Event)>>,
    on_message: Option<Closure<dyn FnMut(MessageEvent)>>,
    on_error: Option<Closure<dyn FnMut(ErrorEvent)>>,
    on_retry_tick: Option<Closure<dyn FnMut()>>,
    on_heartbeat_tick: Option<Closure<dyn FnMut()>>,
    on_event: Rc<dyn Fn(serde_json::Value)>,
    on_status: Rc<dyn Fn(SseStatus)>,
}

impl StreamState {
    fn clear_timers(&mut self) {
        if let Some(win) = web_sys::window() {
            if let Some(id) = self.retry_timer.take() {
                win.clear_timeout_with_handle(id);
            }
            if let Some(id) = self.heartbeat_timer.take() {
                win.clear_timeout_with_handle(id);
            }
        }
        self.on_retry_tick = None;
        self.on_heartbeat_tick = None;
    }

    fn teardown(&mut self) {
        self.clear_timers();
        if let Some(es) = self.es.take() {
            es.set_onopen(None);
            es.set_onmessage(None);
            es.set_onerror(None);
            es.close();
        }
        self.on_open = None;
        self.on_message = None;
        self.on_error = None;
    }
}

fn arm_heartbeat(state: &Rc<RefCell<StreamState>>) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let mut st = state.borrow_mut();
    if st.closed {
        return;
    }
    if let Some(id) = st.heartbeat_timer.take() {
        win.clear_timeout_with_handle(id);
    }
    let state_weak = Rc::downgrade(state);
    let cb = Closure::<dyn FnMut()>::new(move || {
        if let Some(rc) = state_weak.upgrade() {
            if rc.borrow().closed {
                return;
            }
            rc.borrow_mut().teardown();
            schedule_retry(&rc);
        }
    });
    if let Ok(id) = win.set_timeout_with_callback_and_timeout_and_arguments_0(
        cb.as_ref().unchecked_ref(),
        HEARTBEAT_TIMEOUT_MS,
    ) {
        st.heartbeat_timer = Some(id);
        st.on_heartbeat_tick = Some(cb);
    }
}

fn schedule_retry(state: &Rc<RefCell<StreamState>>) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let (closed, retries, on_status) = {
        let st = state.borrow();
        (st.closed, st.retries, Rc::clone(&st.on_status))
    };
    if closed {
        return;
    }
    let factor = 1u32.checked_shl(retries.min(10)).unwrap_or(u32::MAX);
    let delay = BASE_DELAY_MS.saturating_mul(factor).min(MAX_DELAY_MS);
    state.borrow_mut().retries = retries.saturating_add(1);
    on_status(SseStatus::Reconnecting);

    let state_weak = Rc::downgrade(state);
    let cb = Closure::<dyn FnMut()>::new(move || {
        if let Some(rc) = state_weak.upgrade() {
            connect(&rc);
        }
    });
    if let Ok(id) = win.set_timeout_with_callback_and_timeout_and_arguments_0(
        cb.as_ref().unchecked_ref(),
        delay as i32,
    ) {
        let mut st = state.borrow_mut();
        st.retry_timer = Some(id);
        st.on_retry_tick = Some(cb);
    }
}

fn connect(state: &Rc<RefCell<StreamState>>) {
    let (closed, url, on_status) = {
        let st = state.borrow();
        let base = format!(
            "/api/v1/operations/{}/events",
            percent_encode(&st.operation_id)
        );
        let url = if st.last_seq > 0 {
            format!("{base}?after={}", st.last_seq)
        } else {
            base
        };
        (st.closed, url, Rc::clone(&st.on_status))
    };
    if closed {
        return;
    }

    on_status(if state.borrow().retries == 0 {
        SseStatus::Connecting
    } else {
        SseStatus::Reconnecting
    });

    let Ok(es) = EventSource::new(&url) else {
        schedule_retry(state);
        return;
    };

    let open_weak = Rc::downgrade(state);
    let on_open = Closure::<dyn FnMut(Event)>::new(move |_| {
        if let Some(rc) = open_weak.upgrade() {
            let status_cb = {
                let mut st = rc.borrow_mut();
                if st.closed {
                    return;
                }
                st.retries = 0;
                Rc::clone(&st.on_status)
            };
            arm_heartbeat(&rc);
            status_cb(SseStatus::Open);
        }
    });

    let msg_weak = Rc::downgrade(state);
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        if let Some(rc) = msg_weak.upgrade() {
            if rc.borrow().closed {
                return;
            }
            arm_heartbeat(&rc);
            let Some(raw) = ev.data().as_string() else {
                return;
            };
            let Ok(payload) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return;
            };
            let frame_id = ev.last_event_id().parse::<u64>().ok();
            let Some(seq) = resolve_sse_seq(frame_id, &payload) else {
                return;
            };
            let event_cb = {
                let mut st = rc.borrow_mut();
                if seq <= st.last_seq {
                    return;
                }
                st.last_seq = seq;
                Rc::clone(&st.on_event)
            };
            event_cb(payload);
        }
    });

    let err_weak = Rc::downgrade(state);
    let on_error = Closure::<dyn FnMut(ErrorEvent)>::new(move |_| {
        if let Some(rc) = err_weak.upgrade() {
            if rc.borrow().closed {
                return;
            }
            rc.borrow_mut().teardown();
            schedule_retry(&rc);
        }
    });

    es.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    es.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    es.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let mut st = state.borrow_mut();
    st.es = Some(es);
    st.on_open = Some(on_open);
    st.on_message = Some(on_message);
    st.on_error = Some(on_error);
}

pub struct SseHandleInner {
    state: Rc<RefCell<StreamState>>,
    closed: Cell<bool>,
}

impl SseHandleInner {
    pub fn close(&mut self) {
        if self.closed.replace(true) {
            return;
        }
        let mut st = self.state.borrow_mut();
        st.closed = true;
        st.teardown();
    }
}

pub fn subscribe_operation_events(
    operation_id: String,
    initial_last_seq: u64,
    on_event: impl Fn(serde_json::Value) + 'static,
    on_status: impl Fn(SseStatus) + 'static,
) -> SseHandleInner {
    let state = Rc::new(RefCell::new(StreamState {
        operation_id,
        last_seq: initial_last_seq,
        retries: 0,
        closed: false,
        es: None,
        retry_timer: None,
        heartbeat_timer: None,
        on_open: None,
        on_message: None,
        on_error: None,
        on_retry_tick: None,
        on_heartbeat_tick: None,
        on_event: Rc::new(on_event),
        on_status: Rc::new(on_status),
    }));
    connect(&state);
    SseHandleInner {
        state,
        closed: Cell::new(false),
    }
}

pub async fn sleep_ms(ms: u32) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
    });
    let _ = JsFuture::from(promise).await;
}

pub fn read_hash_token() -> Option<String> {
    let hash = web_sys::window()?.location().hash().ok()?;
    extract_hash_token(&hash)
}

pub fn strip_url_hash() {
    let Some(win) = web_sys::window() else {
        return;
    };
    let location = win.location();
    let pathname = location.pathname().unwrap_or_else(|_| "/".to_string());
    let search = location.search().unwrap_or_default();
    if let Ok(history) = win.history() {
        let _ = history.replace_state_with_url(
            &JsValue::NULL,
            "",
            Some(&format!("{pathname}{search}")),
        );
    }
}

pub fn load_locale() -> Option<String> {
    web_sys::window()?
        .local_storage()
        .ok()??
        .get_item(LOCALE_KEY)
        .ok()?
}

pub fn save_locale(locale: &str) {
    if let Some(storage) = web_sys::window()
        .and_then(|w| w.local_storage().ok())
        .flatten()
    {
        let _ = storage.set_item(LOCALE_KEY, locale);
    }
}

pub fn set_document_title(title: &str) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        doc.set_title(title);
    }
}

pub fn download_text(filename: &str, content: &str, mime: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let parts = Array::new();
    parts.push(&JsValue::from_str(content));
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let Ok(blob) = Blob::new_with_str_sequence_and_options(&parts, &bag) else {
        return;
    };
    let Ok(url) = Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(el) = doc.create_element("a") {
        if let Ok(anchor) = el.dyn_into::<HtmlAnchorElement>() {
            anchor.set_href(&url);
            anchor.set_download(filename);
            if let Some(body) = doc.body() {
                let _ = body.append_child(&anchor);
                anchor.click();
                let _ = body.remove_child(&anchor);
            } else {
                anchor.click();
            }
        }
    }
    let _ = Url::revoke_object_url(&url);
}

pub fn server_url() -> String {
    String::new()
}

pub fn set_server_url(_url: &str) {}

pub fn is_desktop() -> bool {
    false
}

pub fn now_epoch_ms() -> u64 {
    js_sys::Date::now() as u64
}

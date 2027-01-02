use dioxus::prelude::*;
use kurin_api::{ConfigView, Diagnostic, SaveConfig, Saved, ValidResponse, ValidateBody};
use serde_json::{json, Value};

use crate::components::primitives::{Alert, Spinner, Tag};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, percent_encode, sleep_ms, HttpMethod};

const VALIDATE_DEBOUNCE_MS: u32 = 500;

/// Convert a UTF-8 byte offset within `text` into a 1-based `(line, col)` pair where `col` counts
/// Unicode scalar values. Out-of-bounds offsets are clamped to `text.len()`.
pub fn byte_offset_to_line_col(text: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(text.len());
    let mut line = 1usize;
    let mut col = 1usize;
    for (idx, ch) in text.char_indices() {
        if idx >= clamped || idx + ch.len_utf8() > clamped {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn parse_diagnostics(value: &Value, fallback_message: &str) -> Vec<Diagnostic> {
    if let Ok(parsed) = serde_json::from_value::<Vec<Diagnostic>>(value.clone()) {
        if !parsed.is_empty() {
            return parsed;
        }
    }
    vec![Diagnostic::message(fallback_message.to_string())]
}

fn format_diagnostic_location(text: &str, diag: &Diagnostic) -> Option<String> {
    let label = diag.labels.first()?;
    let (start_line, start_col) = byte_offset_to_line_col(text, label.offset);
    if label.len > 0 {
        let end_offset = label.offset.saturating_add(label.len);
        let (end_line, end_col) = byte_offset_to_line_col(text, end_offset);
        if (end_line, end_col) != (start_line, start_col) {
            return Some(format!("{start_line}:{start_col}-{end_line}:{end_col}"));
        }
    }
    Some(format!("{start_line}:{start_col}"))
}

fn line_gutter_text(line_count: usize) -> String {
    (1..=line_count.max(1))
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[component]
pub fn TomlEditor(cluster: String) -> Element {
    let _locale = use_locale();

    let mut loaded = use_signal(|| false);
    let mut text = use_signal(String::new);
    let mut rev = use_signal(|| 0i64);
    let mut load_error = use_signal(|| None::<String>);
    let mut diagnostics = use_signal(Vec::<Diagnostic>::new);
    let mut validating = use_signal(|| false);
    let mut validate_gen = use_signal(|| 0u64);
    let mut saving = use_signal(|| false);
    let mut saved_rev = use_signal(|| None::<i64>);
    let mut conflict = use_signal(|| false);
    let mut save_error = use_signal(|| None::<String>);
    let mut reload_tick = use_signal(|| 0u64);

    let mut schedule_validate = move |doc: String| {
        let next_gen = *validate_gen.read() + 1;
        validate_gen.set(next_gen);
        validating.set(true);
        spawn(async move {
            sleep_ms(VALIDATE_DEBOUNCE_MS).await;
            if *validate_gen.read() != next_gen {
                return;
            }
            let body =
                serde_json::to_value(ValidateBody { toml: doc }).unwrap_or_else(|_| json!({}));
            let outcome = api_fetch_json::<ValidResponse>(
                HttpMethod::Post,
                "/configs/validate",
                &[],
                Some(&body),
            )
            .await;
            if *validate_gen.read() != next_gen {
                return;
            }
            match outcome {
                Ok(_) => diagnostics.set(Vec::new()),
                Err(err) => {
                    diagnostics.set(parse_diagnostics(&err.diagnostics_json, &err.message));
                }
            }
            validating.set(false);
        });
    };

    let cluster_for_load = cluster.clone();
    use_future(move || {
        let _ = *reload_tick.read();
        let target = cluster_for_load.clone();
        async move {
            load_error.set(None);
            let path = format!("/clusters/{}/config", percent_encode(&target));
            match api_fetch_json::<ConfigView>(HttpMethod::Get, &path, &[], None).await {
                Ok(cfg) => {
                    let body = cfg.toml.clone();
                    text.set(cfg.toml);
                    rev.set(cfg.rev);
                    loaded.set(true);
                    conflict.set(false);
                    save_error.set(None);
                    saved_rev.set(None);
                    schedule_validate(body);
                }
                Err(err) => {
                    load_error.set(Some(err.message));
                }
            }
        }
    });

    let cluster_for_save = cluster.clone();
    let on_save = move |_| {
        if !*loaded.read() || *saving.read() {
            return;
        }
        let target = cluster_for_save.clone();
        let toml = text.read().clone();
        let base_rev = *rev.read();
        saving.set(true);
        conflict.set(false);
        save_error.set(None);
        saved_rev.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/config", percent_encode(&target));
            let body =
                serde_json::to_value(SaveConfig { toml, base_rev }).unwrap_or_else(|_| json!({}));
            match api_fetch_json::<Saved>(HttpMethod::Put, &path, &[], Some(&body)).await {
                Ok(saved) => {
                    rev.set(saved.rev);
                    saved_rev.set(Some(saved.rev));
                    conflict.set(false);
                    save_error.set(None);
                }
                Err(err) if err.status == 409 => {
                    conflict.set(true);
                    save_error.set(None);
                }
                Err(err) => {
                    conflict.set(false);
                    save_error.set(Some(err.message));
                }
            }
            saving.set(false);
        });
    };

    let trigger_reload = move |_| {
        let next = *reload_tick.read() + 1;
        reload_tick.set(next);
    };

    let is_loaded = *loaded.read();
    let current_text = text.read().clone();
    let current_rev = *rev.read();
    let current_load_err = load_error.read().clone();
    let current_diags = diagnostics.read().clone();
    let is_validating = *validating.read();
    let is_saving = *saving.read();
    let last_saved_rev = *saved_rev.read();
    let has_conflict = *conflict.read();
    let current_save_err = save_error.read().clone();
    let line_count = current_text.split('\n').count().max(1);
    let gutter = line_gutter_text(line_count);
    let textarea_rows = line_count.max(18);

    if let Some(msg) = current_load_err.filter(|_| !is_loaded) {
        return rsx! {
            div { class: "card card-sm",
                div { class: "card-header", "{t(\"clusterDetail.config.editorTitle\")}" }
                div { class: "card-body flex-col gap-sm", "data-testid": "toml-load-error",
                    Alert {
                        kind: "error".to_string(),
                        message: t_vars("toml.loadFailed", &[("message", &msg)]),
                    }
                    div {
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            onclick: trigger_reload,
                            "{t(\"common.retry\")}"
                        }
                    }
                }
            }
        };
    }

    rsx! {
        div { class: "card card-sm", "data-testid": "toml-editor-card",
            div { class: "card-header",
                span { "{t(\"clusterDetail.config.editorTitle\")}" }
                div { class: "flex items-center gap-sm flex-wrap",
                    span { "data-testid": "toml-rev",
                        Tag { "{t_vars(\"toml.baseRev\", &[(\"rev\", &current_rev.to_string())])}" }
                    }
                    button {
                        class: "btn btn-sm",
                        r#type: "button",
                        disabled: !is_loaded,
                        "data-testid": "toml-reload",
                        onclick: trigger_reload,
                        "{t(\"toml.reload\")}"
                    }
                    button {
                        class: "btn btn-primary btn-sm",
                        r#type: "button",
                        disabled: !is_loaded || is_saving,
                        "data-testid": "toml-save",
                        onclick: on_save,
                        "{t(\"toml.save\")}"
                    }
                }
            }

            div { class: "card-body flex-col gap-sm",
                if !is_loaded {
                    div { class: "flex items-center gap-sm", style: "padding: 24px 0; justify-content: center;",
                        Spinner {}
                        span { class: "text-muted", "{t(\"common.loading\")}" }
                    }
                } else {
                    div {
                        class: "toml-editor-wrap",
                        style: "max-height: 480px; overflow: auto; align-items: stretch;",
                        div { class: "toml-gutter", aria_hidden: "true", "{gutter}" }
                        textarea {
                            class: "toml-textarea",
                            style: "overflow-x: auto; overflow-y: hidden; resize: none; height: auto;",
                            rows: "{textarea_rows}",
                            spellcheck: "false",
                            "data-testid": "toml-editor",
                            value: "{current_text}",
                            oninput: move |ev| {
                                let next = ev.value();
                                text.set(next.clone());
                                saved_rev.set(None);
                                schedule_validate(next);
                            },
                        }
                    }

                    div { class: "flex items-center gap-sm flex-wrap",
                        if is_validating {
                            span { class: "text-muted", "{t(\"toml.validating\")}" }
                        } else if current_diags.is_empty() {
                            span { class: "text-success", "{t(\"toml.valid\")}" }
                        } else {
                            span { class: "text-danger",
                                "{t_vars(\"toml.invalid\", &[(\"n\", &current_diags.len().to_string())])}"
                            }
                        }
                    }

                    if let Some(srev) = last_saved_rev {
                        Alert {
                            kind: "success".to_string(),
                            message: t_vars("toml.saved", &[("rev", &srev.to_string())]),
                        }
                    }

                    if !current_diags.is_empty() {
                        div { class: "alert alert-error", role: "alert",
                            div { class: "alert-body",
                                div { class: "alert-message", "{t(\"toml.diagnostics\")}" }
                                ul {
                                    class: "toml-diagnostic-list",
                                    style: "padding-left: 18px; margin: 8px 0 0;",
                                    "data-testid": "toml-diagnostics",
                                    for (idx, diag) in current_diags.iter().enumerate() {
                                        {
                                            let loc = format_diagnostic_location(&current_text, diag);
                                            let help = diag.help.clone();
                                            let snippet = diag.labels.first().map(|l| l.text.clone()).filter(|s| !s.is_empty());
                                            rsx! {
                                                li { key: "{idx}", class: "toml-diagnostic-item",
                                                    div {
                                                        if let Some(pos) = loc {
                                                            code { style: "margin-right: 6px;", "{pos}" }
                                                        }
                                                        span { "{diag.message}" }
                                                        if let Some(h) = help {
                                                            span { class: "text-secondary", " ({h})" }
                                                        }
                                                    }
                                                    if let Some(snip) = snippet {
                                                        div { class: "text-muted text-mono", style: "margin-top: 2px;", "{snip}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if has_conflict {
                        div { class: "alert alert-warning", role: "alert", "data-testid": "toml-conflict",
                            div { class: "alert-body flex-between gap-sm flex-wrap",
                                div {
                                    div { class: "alert-message", "{t(\"toml.conflict\")}" }
                                    div { class: "alert-description", "{t(\"toml.conflictDescription\")}" }
                                }
                                button {
                                    class: "btn btn-sm",
                                    r#type: "button",
                                    onclick: trigger_reload,
                                    "{t(\"toml.conflictReload\")}"
                                }
                            }
                        }
                    }

                    if let Some(msg) = current_save_err {
                        div { "data-testid": "toml-save-error",
                            Alert {
                                kind: "error".to_string(),
                                message: t_vars("toml.saveFailed", &[("message", &msg)]),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_offset_to_line_col_ascii_and_multiline() {
        let src = "name = \"demo\"\n[nodes]\naddr = \"10.0.0.1\"";
        assert_eq!(byte_offset_to_line_col(src, 0), (1, 1));
        assert_eq!(byte_offset_to_line_col(src, 7), (1, 8));
        assert_eq!(byte_offset_to_line_col(src, 13), (1, 14));
        assert_eq!(byte_offset_to_line_col(src, 14), (2, 1));
        assert_eq!(byte_offset_to_line_col(src, 22), (3, 1));
    }

    #[test]
    fn byte_offset_to_line_col_handles_cjk_multibyte_and_mid_char() {
        let src = "中文\n甲b";
        // '中': 0..3, '文': 3..6, '\n': 6..7, '甲': 7..10, 'b': 10..11
        assert_eq!(byte_offset_to_line_col(src, 0), (1, 1));
        assert_eq!(byte_offset_to_line_col(src, 1), (1, 1));
        assert_eq!(byte_offset_to_line_col(src, 3), (1, 2));
        assert_eq!(byte_offset_to_line_col(src, 4), (1, 2));
        assert_eq!(byte_offset_to_line_col(src, 6), (1, 3));
        assert_eq!(byte_offset_to_line_col(src, 7), (2, 1));
        assert_eq!(byte_offset_to_line_col(src, 10), (2, 2));
        assert_eq!(byte_offset_to_line_col(src, 11), (2, 3));
    }

    #[test]
    fn byte_offset_to_line_col_clamps_out_of_bounds() {
        assert_eq!(byte_offset_to_line_col("", 0), (1, 1));
        assert_eq!(byte_offset_to_line_col("", 42), (1, 1));
        assert_eq!(byte_offset_to_line_col("ab\ncd", 999), (2, 3));
    }
}

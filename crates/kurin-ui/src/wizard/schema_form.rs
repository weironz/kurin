use dioxus::prelude::*;
use serde_json::{Map, Value};

use crate::i18n::t;

const MAX_REF_DEPTH: usize = 16;

/// Resolve local JSON Pointer `$ref` entries (such as `#/$defs/service`) against `root`.
///
/// Caps pointer hops at [`MAX_REF_DEPTH`] so cyclic schemas never loop forever.
pub fn resolve_schema_node<'a>(root: &'a Value, mut schema: &'a Value) -> &'a Value {
    for _ in 0..MAX_REF_DEPTH {
        let Some(reference) = schema.get("$ref").and_then(Value::as_str) else {
            return schema;
        };
        let Some(target) = resolve_json_pointer(root, reference) else {
            return schema;
        };
        schema = target;
    }
    schema
}

fn resolve_json_pointer<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    if reference == "#" {
        return Some(root);
    }
    let pointer = reference.strip_prefix("#/")?;
    let mut current = root;
    for raw_seg in pointer.split('/') {
        let seg = unescape_pointer_segment(raw_seg);
        match current {
            Value::Object(map) => {
                current = map.get(&seg)?;
            }
            Value::Array(items) => {
                let idx = seg.parse::<usize>().ok()?;
                current = items.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn unescape_pointer_segment(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

fn is_bare_toml_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Format a JSON value as a TOML literal accepted by `kurin_config::quick::parse_literal`.
pub fn toml_literal(value: &Value) -> String {
    match value {
        Value::Null => "\"\"".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(toml_literal).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            let pairs: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    let key = if is_bare_toml_key(k) {
                        k.clone()
                    } else {
                        serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string())
                    };
                    format!("{key} = {}", toml_literal(v))
                })
                .collect();
            format!("{{ {} }}", pairs.join(", "))
        }
    }
}

/// Flatten nested JSON objects into dotted `key=toml_literal` assignments for `--addon-set`.
pub fn flatten_addon_values(prefix: &str, value: &Value, out: &mut Vec<String>) {
    if let Value::Object(map) = value {
        for (key, child) in map {
            let next_prefix = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            flatten_addon_values(&next_prefix, child, out);
        }
        return;
    }
    out.push(format!("{prefix}={}", toml_literal(value)));
}

fn with_object_field(obj_val: &Value, key: &str, child: Option<Value>) -> Value {
    let mut map: Map<String, Value> = obj_val.as_object().cloned().unwrap_or_default();
    match child {
        Some(v) => {
            map.insert(key.to_string(), v);
        }
        None => {
            map.remove(key);
        }
    }
    Value::Object(map)
}

fn is_field_required(parent_schema: &Value, key: &str) -> bool {
    parent_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|item| item.as_str() == Some(key)))
        .unwrap_or(false)
}

fn infer_schema_type(node: &Value) -> Option<&str> {
    if let Some(ty) = node.get("type").and_then(Value::as_str) {
        return Some(ty);
    }
    if node.get("properties").and_then(Value::as_object).is_some() {
        return Some("object");
    }
    if node.get("enum").and_then(Value::as_array).is_some() {
        return Some("string");
    }
    None
}

/// Pure-Rust recursive Draft 2020-12 JSON Schema values form.
///
/// Returns an empty element when `properties` is absent or empty.
#[component]
pub fn AddonValuesForm(
    schema: serde_json::Value,
    values: serde_json::Value,
    on_change: EventHandler<serde_json::Value>,
) -> Element {
    let resolved_root = resolve_schema_node(&schema, &schema);
    let has_properties = resolved_root
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| !props.is_empty())
        .unwrap_or(false);
    if !has_properties {
        return rsx! {};
    }

    let root_schema = schema.clone();
    let active_schema = resolved_root.clone();

    rsx! {
        div {
            "data-testid": "wizard-addon-values",
            style: "max-width: 560px;",
            SchemaObjectFields {
                root: root_schema,
                schema: active_schema,
                values: values,
                path_prefix: String::new(),
                depth: 0,
                on_change: on_change,
            }
            div {
                class: "form-extra mt-sm",
                "{t(\"wizard.components.addonValues\")}"
            }
        }
    }
}

#[component]
fn SchemaObjectFields(
    root: Value,
    schema: Value,
    values: Value,
    path_prefix: String,
    depth: usize,
    on_change: EventHandler<Value>,
) -> Element {
    if depth >= MAX_REF_DEPTH {
        return rsx! {};
    }
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return rsx! {};
    };
    let entries: Vec<(String, Value)> = props.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

    rsx! {
        div { class: "form",
            for (key, raw_prop) in entries {
                {
                    let resolved = resolve_schema_node(&root, &raw_prop).clone();
                    let child_val = values
                        .as_object()
                        .and_then(|m| m.get(&key))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let required = is_field_required(&schema, &key);
                    let field_path = if path_prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{path_prefix}.{key}")
                    };
                    let parent_values = values.clone();
                    let key_for_cb = key.clone();
                    let on_field_change = EventHandler::new(move |next: Option<Value>| {
                        on_change.call(with_object_field(&parent_values, &key_for_cb, next));
                    });
                    rsx! {
                        SchemaFieldNode {
                            key: "{field_path}",
                            root: root.clone(),
                            prop_name: key,
                            field_path: field_path,
                            schema: resolved,
                            value: child_val,
                            required: required,
                            depth: depth + 1,
                            on_change: on_field_change,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SchemaFieldNode(
    root: Value,
    prop_name: String,
    field_path: String,
    schema: Value,
    value: Value,
    required: bool,
    depth: usize,
    on_change: EventHandler<Option<Value>>,
) -> Element {
    let label = schema
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&prop_name)
        .to_string();
    let description = schema
        .get("description")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let label_class = if required {
        "form-label form-required"
    } else {
        "form-label"
    };
    let field_type = infer_schema_type(&schema);

    match field_type {
        Some("object") => {
            let has_props = schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| !m.is_empty())
                .unwrap_or(false);
            if !has_props {
                return rsx! {};
            }
            let obj_value = if value.is_object() {
                value.clone()
            } else {
                Value::Object(Map::new())
            };
            let on_obj_change = EventHandler::new(move |next: Value| {
                let empty = next.as_object().map(Map::is_empty).unwrap_or(true);
                if empty {
                    on_change.call(None);
                } else {
                    on_change.call(Some(next));
                }
            });
            rsx! {
                div { class: "card card-sm",
                    div { class: "card-header", "{label}" }
                    div { class: "card-body",
                        if let Some(desc) = description {
                            div { class: "form-extra mb-sm", "{desc}" }
                        }
                        SchemaObjectFields {
                            root: root,
                            schema: schema,
                            values: obj_value,
                            path_prefix: field_path,
                            depth: depth,
                            on_change: on_obj_change,
                        }
                    }
                }
            }
        }
        Some("boolean") => {
            let default_bool = schema
                .get("default")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let checked = value.as_bool().unwrap_or(default_bool);
            rsx! {
                div { class: "form-item",
                    label { class: "checkbox",
                        input {
                            r#type: "checkbox",
                            checked: checked,
                            onchange: move |ev| {
                                on_change.call(Some(Value::Bool(ev.checked())));
                            },
                        }
                        span { "{label}" }
                    }
                    if let Some(desc) = description {
                        span { class: "form-extra", "{desc}" }
                    }
                }
            }
        }
        Some("integer") | Some("number") => {
            let is_integer = field_type == Some("integer");
            let current_text = match &value {
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            let default_placeholder = schema
                .get("default")
                .and_then(|v| {
                    if v.is_number() {
                        Some(v.to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let min_attr = schema.get("minimum").map(ToString::to_string);
            let max_attr = schema.get("maximum").map(ToString::to_string);
            let step_attr = if is_integer { "1" } else { "any" };
            let input_id = format!("addon-val-{field_path}");
            rsx! {
                div { class: "form-item",
                    label { class: "{label_class}", r#for: "{input_id}", "{label}" }
                    input {
                        id: "{input_id}",
                        class: "input",
                        r#type: "number",
                        step: "{step_attr}",
                        min: min_attr.as_deref().unwrap_or(""),
                        max: max_attr.as_deref().unwrap_or(""),
                        placeholder: "{default_placeholder}",
                        value: "{current_text}",
                        oninput: move |ev| {
                            let raw = ev.value();
                            let trimmed = raw.trim();
                            if trimmed.is_empty() {
                                on_change.call(None);
                            } else if is_integer {
                                if let Ok(parsed) = trimmed.parse::<i64>() {
                                    on_change.call(Some(Value::Number(parsed.into())));
                                }
                            } else if let Ok(parsed) = trimmed.parse::<f64>() {
                                if let Some(num) = serde_json::Number::from_f64(parsed) {
                                    on_change.call(Some(Value::Number(num)));
                                }
                            }
                        },
                    }
                    if let Some(desc) = description {
                        span { class: "form-extra", "{desc}" }
                    }
                }
            }
        }
        Some("array") => {
            let items_schema = schema
                .get("items")
                .map(|raw| resolve_schema_node(&root, raw))
                .cloned()
                .unwrap_or(Value::Null);
            let item_placeholder = items_schema
                .get("description")
                .or_else(|| items_schema.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let current_items: Vec<String> = value
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let items_for_add = current_items.clone();
            rsx! {
                div { class: "form-item",
                    span { class: "{label_class}", "{label}" }
                    div { class: "flex-col gap-xs",
                        for (idx, item) in current_items.iter().cloned().enumerate() {
                            {
                                let items_for_edit = current_items.clone();
                                let items_for_remove = current_items.clone();
                                rsx! {
                                    div { key: "{field_path}-{idx}", class: "flex items-center gap-xs",
                                        input {
                                            class: "input input-sm flex-1",
                                            r#type: "text",
                                            placeholder: "{item_placeholder}",
                                            value: "{item}",
                                            oninput: move |ev| {
                                                let mut next = items_for_edit.clone();
                                                if let Some(slot) = next.get_mut(idx) {
                                                    *slot = ev.value();
                                                }
                                                let json_arr = next
                                                    .into_iter()
                                                    .map(Value::String)
                                                    .collect();
                                                on_change.call(Some(Value::Array(json_arr)));
                                            },
                                        }
                                        button {
                                            class: "btn btn-sm btn-danger-outline",
                                            r#type: "button",
                                            onclick: move |_| {
                                                let mut next = items_for_remove.clone();
                                                if idx < next.len() {
                                                    next.remove(idx);
                                                }
                                                if next.is_empty() {
                                                    on_change.call(None);
                                                } else {
                                                    let json_arr = next
                                                        .into_iter()
                                                        .map(Value::String)
                                                        .collect();
                                                    on_change.call(Some(Value::Array(json_arr)));
                                                }
                                            },
                                            "{t(\"wizard.nodes.removeNode\")}"
                                        }
                                    }
                                }
                            }
                        }
                        div {
                            button {
                                class: "btn btn-sm",
                                r#type: "button",
                                onclick: move |_| {
                                    let mut next = items_for_add.clone();
                                    next.push(String::new());
                                    let json_arr = next.into_iter().map(Value::String).collect();
                                    on_change.call(Some(Value::Array(json_arr)));
                                },
                                "+"
                            }
                        }
                    }
                    if let Some(desc) = description {
                        span { class: "form-extra", "{desc}" }
                    }
                }
            }
        }
        _ => {
            // String (with optional enum) or fallback text field.
            let enum_options: Option<Vec<String>> =
                schema.get("enum").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                });
            let default_str = schema
                .get("default")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let current_str = value.as_str().unwrap_or("").to_string();
            let input_id = format!("addon-val-{field_path}");

            if let Some(options) = enum_options {
                let effective = if current_str.is_empty() {
                    default_str.clone()
                } else {
                    current_str.clone()
                };
                rsx! {
                    div { class: "form-item",
                        label { class: "{label_class}", r#for: "{input_id}", "{label}" }
                        select {
                            id: "{input_id}",
                            class: "select",
                            value: "{effective}",
                            onchange: move |ev| {
                                let next = ev.value();
                                if next.is_empty() {
                                    on_change.call(None);
                                } else {
                                    on_change.call(Some(Value::String(next)));
                                }
                            },
                            if default_str.is_empty() && current_str.is_empty() {
                                option { value: "", "—" }
                            }
                            for opt in options {
                                {
                                    let is_selected = opt == effective;
                                    rsx! {
                                        option {
                                            key: "{opt}",
                                            value: "{opt}",
                                            selected: is_selected,
                                            "{opt}"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(desc) = description {
                            span { class: "form-extra", "{desc}" }
                        }
                    }
                }
            } else {
                rsx! {
                    div { class: "form-item",
                        label { class: "{label_class}", r#for: "{input_id}", "{label}" }
                        input {
                            id: "{input_id}",
                            class: "input",
                            r#type: "text",
                            placeholder: "{default_str}",
                            value: "{current_str}",
                            oninput: move |ev| {
                                let next = ev.value();
                                if next.is_empty() {
                                    on_change.call(None);
                                } else {
                                    on_change.call(Some(Value::String(next)));
                                }
                            },
                        }
                        if let Some(desc) = description {
                            span { class: "form-extra", "{desc}" }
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
    use serde_json::json;

    fn load_addon_schema(addon: &str) -> Value {
        let path = format!(
            "{}/../../addons/{addon}/values.schema.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"));
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid json in {path}: {e}"))
    }

    #[test]
    fn resolve_all_builtin_real_addon_schemas() {
        let cert = load_addon_schema("cert-manager");
        let cert_props = resolve_schema_node(&cert, &cert)
            .get("properties")
            .and_then(Value::as_object)
            .expect("cert-manager properties object");
        assert!(cert_props.is_empty());

        let headlamp = load_addon_schema("headlamp");
        let hl_props = headlamp
            .get("properties")
            .and_then(Value::as_object)
            .unwrap();
        assert_eq!(hl_props["replicaCount"]["type"], "integer");
        assert_eq!(hl_props["replicaCount"]["minimum"], 1);
        assert_eq!(hl_props["replicaCount"]["maximum"], 4);
        assert_eq!(hl_props["service"]["properties"]["type"]["type"], "string");
        assert!(hl_props["service"]["properties"]["type"]["enum"].is_array());

        let ingress = load_addon_schema("ingress-nginx");
        let raw_svc = &ingress["properties"]["controller"]["properties"]["service"];
        assert_eq!(raw_svc["$ref"], "#/$defs/service");
        let resolved_svc = resolve_schema_node(&ingress, raw_svc);
        assert_eq!(resolved_svc["type"], "object");
        assert_eq!(
            resolved_svc["properties"]["type"]["enum"],
            json!(["ClusterIP", "NodePort", "LoadBalancer"])
        );

        let prom = load_addon_schema("kube-prometheus-stack");
        let raw_grafana = &prom["properties"]["grafana"];
        assert_eq!(raw_grafana["$ref"], "#/$defs/grafana");
        let resolved_grafana = resolve_schema_node(&prom, raw_grafana);
        assert_eq!(resolved_grafana["type"], "object");
        assert_eq!(
            resolved_grafana["properties"]["adminPassword"]["type"],
            "string"
        );

        let local_path = load_addon_schema("local-path");
        assert_eq!(local_path["properties"]["default-class"]["type"], "boolean");

        let metallb = load_addon_schema("metallb");
        assert_eq!(metallb["properties"]["addresses"]["type"], "array");
        assert_eq!(
            metallb["properties"]["addresses"]["items"]["type"],
            "string"
        );

        let metrics = load_addon_schema("metrics-server");
        assert_eq!(metrics["properties"]["replicas"]["type"], "integer");
        assert_eq!(metrics["properties"]["replicas"]["default"], 1);

        let nfs = load_addon_schema("nfs-subdir");
        assert_eq!(nfs["properties"]["server"]["type"], "string");

        let eg = load_addon_schema("envoy-gateway");
        assert_eq!(
            eg["properties"]["deployment"]["properties"]["replicas"]["type"],
            "integer"
        );
        assert_eq!(eg["properties"]["gatewayClass"]["type"], "string");
        assert_eq!(
            eg["properties"]["topologyInjector"]["properties"]["enabled"]["type"],
            "boolean"
        );

        assert_eq!(nfs["properties"]["path"]["type"], "string");
        assert_eq!(nfs["properties"]["default-class"]["type"], "boolean");
    }

    #[test]
    fn resolve_schema_node_handles_cycles_safely() {
        let cyclic = json!({
            "$defs": {
                "a": { "$ref": "#/$defs/b" },
                "b": { "$ref": "#/$defs/a" }
            },
            "properties": {
                "loop": { "$ref": "#/$defs/a" }
            }
        });
        let node = resolve_schema_node(&cyclic, &cyclic["properties"]["loop"]);
        assert!(node.get("$ref").is_some());
    }

    #[test]
    fn toml_literal_and_flatten_addon_values() {
        assert_eq!(toml_literal(&json!("a b")), "\"a b\"");
        assert_eq!(toml_literal(&json!(3)), "3");
        assert_eq!(toml_literal(&json!(true)), "true");
        assert_eq!(toml_literal(&json!(null)), "\"\"");
        assert_eq!(
            toml_literal(&json!(["192.168.10.0/24", "192.168.10.100-192.168.10.120"])),
            "[\"192.168.10.0/24\", \"192.168.10.100-192.168.10.120\"]"
        );
        assert_eq!(
            toml_literal(&json!({ "env": "GRAFANA_PW" })),
            "{ env = \"GRAFANA_PW\" }"
        );

        let mut out = Vec::new();
        flatten_addon_values(
            "",
            &json!({
                "replicas": 2,
                "controller": { "service": { "type": "NodePort" } },
                "addresses": ["192.168.10.100-192.168.10.120"],
                "default-class": true,
                "empty": {}
            }),
            &mut out,
        );
        assert_eq!(
            out,
            vec![
                "addresses=[\"192.168.10.100-192.168.10.120\"]",
                "controller.service.type=\"NodePort\"",
                "default-class=true",
                "replicas=2",
            ]
        );
    }
}

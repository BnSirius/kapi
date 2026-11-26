//! The JSON-schema-subset validator and `Contract` (P.1): `spec/openapi/kapi.json` against real
//! responses. Shared by `contract.rs` and the live-response checks of the feature tests (P.8a).
#![allow(dead_code)]
use serde_json::Value;
use std::collections::BTreeMap;

pub const METHODS: [&str; 5] = ["get", "post", "put", "delete", "patch"];

pub fn load() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("spec/openapi/kapi.json");
    let text = std::fs::read_to_string(&path).expect("spec/openapi/kapi.json");
    serde_json::from_str(&text).expect("kapi.json is valid JSON")
}

/// `(METHOD, path template)` -> operation.
pub fn operations(doc: &Value) -> BTreeMap<(String, String), &Value> {
    let mut out = BTreeMap::new();
    for (path, item) in doc["paths"].as_object().expect("paths") {
        for (method, operation) in item.as_object().expect("path item") {
            assert!(
                METHODS.contains(&method.as_str()),
                "{path}: unexpected key {method}"
            );
            out.insert((method.to_uppercase(), path.clone()), operation);
        }
    }
    out
}

pub fn collect_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if key == "$ref" {
                    out.push(item.as_str().expect("$ref is a string").to_owned());
                } else {
                    collect_refs(item, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_refs(item, out)),
        _ => {}
    }
}

pub fn resolve<'a>(doc: &'a Value, reference: &str) -> Option<&'a Value> {
    doc.pointer(reference.strip_prefix('#')?)
}

pub fn digits(text: &[u8], mask: &str) -> bool {
    text.len() == mask.len()
        && text.iter().zip(mask.bytes()).all(|(c, m)| match m {
            b'd' => c.is_ascii_digit(),
            other => *c == other,
        })
}

/// The three timestamp patterns and the nonce pattern; any other pattern is not checked.
pub fn pattern_ok(pattern: &str, text: &str) -> bool {
    let bytes = text.as_bytes();
    let base = "dddd-dd-ddTdd:dd:dd";
    let fraction = |tail: &[u8]| {
        tail.len() == 7 && tail[0] == b'.' && tail[1..].iter().all(u8::is_ascii_digit)
    };
    let timestamp = |suffix: &str, always: bool| {
        let Some(stem) = text.strip_suffix(suffix) else {
            return false;
        };
        let stem = stem.as_bytes();
        stem.len() >= base.len()
            && digits(&stem[..base.len()], base)
            && match &stem[base.len()..] {
                [] => !always,
                tail => fraction(tail),
            }
    };
    if pattern.contains(r"(\.\d{6})?Z$") {
        return timestamp("Z", false);
    }
    if pattern.contains(r"\.\d{6}Z$") {
        return timestamp("Z", true);
    }
    if pattern.contains(r"\+00:00$") {
        return timestamp("+00:00", false);
    }
    if pattern == "^[A-Za-z0-9_-]+$" {
        return bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
    }
    true
}

pub fn type_ok(name: &str, value: &Value) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        other => panic!("unsupported type {other}"),
    }
}

pub fn validate(doc: &Value, schema: &Value, value: &Value, at: &str, errors: &mut Vec<String>) {
    let Some(map) = schema.as_object() else {
        return; // `true` / `{}`: anything goes
    };
    if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
        let target = resolve(doc, reference).unwrap_or_else(|| panic!("unresolved {reference}"));
        return validate(doc, target, value, at, errors);
    }
    let sub = |schema: &Value| {
        let mut found = Vec::new();
        validate(doc, schema, value, at, &mut found);
        found
    };
    if let Some(options) = map.get("anyOf").and_then(Value::as_array) {
        if !options.iter().any(|option| sub(option).is_empty()) {
            errors.push(format!("{at}: matches none of anyOf"));
            return;
        }
    }
    if let Some(options) = map.get("oneOf").and_then(Value::as_array) {
        let matching = options
            .iter()
            .filter(|option| sub(option).is_empty())
            .count();
        if matching != 1 {
            errors.push(format!("{at}: matches {matching} of oneOf (want 1)"));
            return;
        }
    }
    if let Some(wanted) = map.get("type") {
        let names: Vec<&str> = match wanted {
            Value::String(one) => vec![one.as_str()],
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !names.iter().any(|name| type_ok(name, value)) {
            errors.push(format!("{at}: expected {names:?}, got {value}"));
            return;
        }
    }
    if let Some(options) = map.get("enum").and_then(Value::as_array) {
        if !options.contains(value) {
            errors.push(format!("{at}: {value} not in enum {options:?}"));
        }
    }
    if let Some(expected) = map.get("const") {
        if expected != value {
            errors.push(format!("{at}: {value} != const {expected}"));
        }
    }
    if let (Some(text), Some(pattern)) =
        (value.as_str(), map.get("pattern").and_then(Value::as_str))
    {
        if !pattern_ok(pattern, text) {
            errors.push(format!("{at}: {text:?} does not match {pattern}"));
        }
    }
    if let Some(text) = value.as_str() {
        let length = text.chars().count() as u64;
        if map
            .get("minLength")
            .and_then(Value::as_u64)
            .is_some_and(|m| length < m)
        {
            errors.push(format!("{at}: shorter than minLength"));
        }
        if map
            .get("maxLength")
            .and_then(Value::as_u64)
            .is_some_and(|m| length > m)
        {
            errors.push(format!("{at}: longer than maxLength"));
        }
    }
    if let Some(number) = value.as_f64().filter(|_| value.is_number()) {
        if map
            .get("minimum")
            .and_then(Value::as_f64)
            .is_some_and(|m| number < m)
        {
            errors.push(format!("{at}: below minimum"));
        }
        if map
            .get("maximum")
            .and_then(Value::as_f64)
            .is_some_and(|m| number > m)
        {
            errors.push(format!("{at}: above maximum"));
        }
    }
    if let Some(items) = value.as_array() {
        if map
            .get("minItems")
            .and_then(Value::as_u64)
            .is_some_and(|m| (items.len() as u64) < m)
        {
            errors.push(format!("{at}: fewer than minItems"));
        }
        if map
            .get("maxItems")
            .and_then(Value::as_u64)
            .is_some_and(|m| items.len() as u64 > m)
        {
            errors.push(format!("{at}: more than maxItems"));
        }
        if let Some(item_schema) = map.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate(doc, item_schema, item, &format!("{at}[{index}]"), errors);
            }
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = map.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(key) {
                    errors.push(format!("{at}: missing required `{key}`"));
                }
            }
        }
        let props = map.get("properties").and_then(Value::as_object);
        for (key, item) in object {
            let child = format!("{at}.{key}");
            match props.and_then(|p| p.get(key)) {
                Some(schema) => validate(doc, schema, item, &child, errors),
                None => match map.get("additionalProperties") {
                    Some(Value::Bool(false)) => {
                        errors.push(format!("{at}: undocumented field `{key}`"))
                    }
                    Some(schema @ Value::Object(_)) => validate(doc, schema, item, &child, errors),
                    _ => {}
                },
            }
        }
    }
}

/// The JSON schema documented for `status` of `METHOD template` (content type `ctype`).
pub fn response_schema<'a>(
    doc: &'a Value,
    operation: &'a Value,
    status: u16,
    ctype: &str,
) -> Result<Option<&'a Value>, String> {
    let entry = operation["responses"]
        .get(status.to_string())
        .ok_or_else(|| format!("status {status} is not documented"))?;
    let entry = match entry.get("$ref").and_then(Value::as_str) {
        Some(reference) => resolve(doc, reference).ok_or("unresolved response $ref")?,
        None => entry,
    };
    Ok(entry.pointer(&format!("/content/{}/schema", ctype.replace('/', "~1"))))
}

pub struct Contract {
    pub doc: Value,
}

impl Contract {
    /// `reply` must be documented for `METHOD template`, and its JSON body must satisfy the schema.
    pub fn check_raw(&self, method: &str, template: &str, status: u16, raw: &[u8]) {
        let operations = operations(&self.doc);
        let operation = operations
            .get(&(method.to_owned(), template.to_owned()))
            .unwrap_or_else(|| panic!("{method} {template} is not in kapi.json"));
        let label = format!("{method} {template} -> {}", status);
        let schema = response_schema(&self.doc, operation, status, "application/json")
            .unwrap_or_else(|why| panic!("{label}: {why}\nbody: {}", String::from_utf8_lossy(raw)));
        let Some(schema) = schema else {
            assert!(
                raw.is_empty() || status == 302,
                "{label}: documented without a JSON body but the reply has one: {}",
                String::from_utf8_lossy(raw)
            );
            return;
        };
        let body: Value = serde_json::from_slice(raw).unwrap_or_else(|_| {
            panic!(
                "{label}: body is not JSON: {}",
                String::from_utf8_lossy(raw)
            )
        });
        let mut errors = Vec::new();
        validate(&self.doc, schema, &body, "$", &mut errors);
        assert!(
            errors.is_empty(),
            "{label}: schema violations {errors:#?}\nbody: {body}"
        );
    }

    /// The documented path template that matches a concrete request path (query ignored),
    /// preferring the template with the most literal segments.
    pub fn template_for(&self, method: &str, path: &str) -> Option<String> {
        let path = path.split('?').next().unwrap_or(path);
        let segments: Vec<&str> = path.split('/').collect();
        let mut best: Option<(usize, String)> = None;
        for (m, template) in operations(&self.doc).keys() {
            if m != method {
                continue;
            }
            let parts: Vec<&str> = template.split('/').collect();
            if parts.len() != segments.len() {
                continue;
            }
            let mut literal = 0;
            let fits = parts.iter().zip(&segments).all(|(t, s)| {
                if t.starts_with('{') {
                    true
                } else {
                    literal += 1;
                    t == s
                }
            });
            if fits && best.as_ref().is_none_or(|(l, _)| literal > *l) {
                best = Some((literal, template.clone()));
            }
        }
        best.map(|(_, template)| template)
    }

    /// `check_raw` for a concrete request path. A path that is not a documented route may
    /// only answer 404/405 (the tests probe such routes on purpose).
    pub fn check_path(&self, method: &str, path: &str, status: u16, raw: &[u8]) {
        match self.template_for(method, path) {
            Some(template) => self.check_raw(method, &template, status, raw),
            None => assert!(
                matches!(status, 404 | 405),
                "{method} {path} -> {status}: not a documented route"
            ),
        }
    }

    /// A value that never travels alone (a provider record, an item) against a named
    /// `components/schemas/<name>` entry.
    pub fn check_schema(&self, name: &str, value: &Value) {
        let schema = self
            .doc
            .pointer(&format!("/components/schemas/{name}"))
            .unwrap_or_else(|| panic!("schema {name} is not in kapi.json"));
        let mut errors = Vec::new();
        validate(&self.doc, schema, value, "$", &mut errors);
        assert!(
            errors.is_empty(),
            "{name}: schema violations {errors:#?}\nvalue: {value}"
        );
    }

    /// A request body we are about to send must satisfy the documented request schema.
    pub fn check_request(&self, method: &str, template: &str, body: &Value) {
        let operations = operations(&self.doc);
        let operation = operations
            .get(&(method.to_owned(), template.to_owned()))
            .unwrap_or_else(|| panic!("{method} {template} is not in kapi.json"));
        let schema = operation["requestBody"]["content"]["application/json"]
            .get("schema")
            .unwrap_or_else(|| panic!("{method} {template}: no JSON request body documented"));
        let mut errors = Vec::new();
        validate(&self.doc, schema, body, "$", &mut errors);
        assert!(
            errors.is_empty(),
            "{method} {template}: request violates schema {errors:#?}"
        );
    }
}

impl Contract {
    pub fn load() -> Self {
        Self { doc: load() }
    }
}

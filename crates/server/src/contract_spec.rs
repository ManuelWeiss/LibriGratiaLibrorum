//! Served-spec access + schema/problem/header assertions.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};

use crate::contract_client::{content_type, get};
use crate::doc::ApiDoc;
use utoipa::OpenApi;

/// `ApiDoc::openapi()` parsed as a JSON value (the same document served
/// live at `GET /openapi.json`).
pub(crate) fn spec_value() -> serde_json::Value {
    serde_json::from_str(&ApiDoc::openapi().to_json().expect("ApiDoc must serialize"))
        .expect("ApiDoc must serialize to valid JSON")
}

/// Deterministic canonical rendering of the spec for the checked-in
/// `docs/openapi.json`: sorted keys at every depth, pretty-printed,
/// newline-terminated. Semantic equality with the live document is
/// asserted separately (`spec_value()` equality); key order is
/// normalized here so diffs are reviewable and byte-stable across
/// `utoipa`/derived-field reordering and any future `preserve_order`
/// feature unification (the Map is rebuilt in sorted insertion order).
pub(crate) fn canonical_spec_json() -> String {
    let sorted = sort_value(spec_value());
    let mut pretty = serde_json::to_string_pretty(&sorted).expect("spec must pretty-print");
    pretty.push('\n');
    pretty
}

fn sort_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut pairs: Vec<(String, serde_json::Value)> = map.into_iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = serde_json::Map::new();
            for (key, sub) in pairs {
                out.insert(key, sort_value(sub));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sort_value).collect())
        }
        other => other,
    }
}

/// Validator for the full OpenAPI 3.1 meta-schema (offline). The schema
/// is the official `spec.openapis.org/oas/3.1/schema/2022-10-07`
/// document vendored at `crates/server/src/openapi31.schema.json`
/// (`$id` asserted by the test); no network is needed because its only
/// metaschema dependency is draft 2020-12, embedded in `jsonschema`.
pub(crate) fn openapi31_validator() -> jsonschema::Validator {
    let schema: serde_json::Value = serde_json::from_str(include_str!("openapi31.schema.json"))
        .expect("vendored OpenAPI 3.1 schema must be valid JSON");
    assert_eq!(
        schema["$id"].as_str(),
        Some("https://spec.openapis.org/oas/3.1/schema/2022-10-07"),
        "vendored schema must be the official OpenAPI 3.1 schema"
    );
    jsonschema::draft202012::options()
        .offline()
        .build(&schema)
        .expect("OpenAPI 3.1 schema must build offline as a draft 2020-12 validator")
}
pub(crate) async fn served_spec(app: Router) -> serde_json::Value {
    let (status, headers, body) = get(app, "/openapi.json").await;
    assert_eq!(status, StatusCode::OK, "served spec must be 200");
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    let spec: serde_json::Value =
        serde_json::from_slice(&body).expect("served spec must be valid JSON");
    assert!(
        spec["openapi"]
            .as_str()
            .is_some_and(|v| v.starts_with("3.1")),
        "served spec is OpenAPI 3.1, got {:?}",
        spec["openapi"]
    );
    spec
}

pub(crate) fn spec_operation<'a>(
    spec: &'a serde_json::Value,
    method: &str,
    path: &str,
) -> &'a serde_json::Value {
    let entry = &spec["paths"][path][method];
    assert!(
        entry.is_object(),
        "spec must declare {method} {path}: {entry}"
    );
    entry
}

pub(crate) fn assert_declared_status(
    spec: &serde_json::Value,
    method: &str,
    path: &str,
    status: StatusCode,
) {
    let op = spec_operation(spec, method, path);
    let key = status.as_u16().to_string();
    assert!(
        op["responses"][&key].is_object(),
        "spec must declare {status} for {method} {path}, got responses {:?}",
        op["responses"]
    );
}

pub(crate) fn validator_for_fragment(
    spec: &serde_json::Value,
    fragment: &serde_json::Value,
    context: &str,
) -> jsonschema::Validator {
    let root = serde_json::json!({"components": spec["components"], "allOf": [fragment]});
    jsonschema::options()
        .offline()
        .build(&root)
        .unwrap_or_else(|e| panic!("validator for {context} must build from served spec: {e}"))
}

pub(crate) fn assert_valid_named_schema(
    spec: &serde_json::Value,
    schema_name: &str,
    instance: &serde_json::Value,
) {
    let fragment = &spec["components"]["schemas"][schema_name];
    assert!(
        fragment.is_object(),
        "spec must define schema {schema_name}"
    );
    let validator = validator_for_fragment(spec, fragment, &format!("schema {schema_name}"));
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|e| e.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "body must validate against #{schema_name}: {errors:?}; instance={instance}"
    );
}

pub(crate) fn assert_valid_response_body(
    spec: &serde_json::Value,
    method: &str,
    path: &str,
    status: StatusCode,
    body: &[u8],
) {
    assert_declared_status(spec, method, path, status);
    let op = spec_operation(spec, method, path);
    let key = status.as_u16().to_string();
    let content = &op["responses"][&key]["content"];
    assert!(
        content.is_object(),
        "spec must declare a body for {method} {path} {status}"
    );
    let schema = if content.get("application/json").is_some() {
        &content["application/json"]["schema"]
    } else {
        let m = content
            .as_object()
            .unwrap()
            .values()
            .next()
            .expect("spec content has a media type");
        &m["schema"]
    };
    let instance: serde_json::Value = serde_json::from_slice(body)
        .unwrap_or_else(|_| panic!("{method} {path} {status} body must be JSON"));
    let validator = validator_for_fragment(spec, schema, &format!("{method} {path} {status}"));
    let errors: Vec<String> = validator
        .iter_errors(&instance)
        .map(|e| e.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{method} {path} {status} body must validate against served schema: {errors:?}; instance={instance}"
    );
}

pub(crate) fn assert_problem(
    spec: &serde_json::Value,
    headers: &HeaderMap,
    body: &[u8],
    expected: StatusCode,
) -> serde_json::Value {
    assert_eq!(
        content_type(headers).as_deref(),
        Some("application/problem+json"),
        "errors must be application/problem+json, got {:?}",
        content_type(headers)
    );
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_else(|_| {
        panic!(
            "error body must be JSON: {:?}",
            String::from_utf8_lossy(body)
        )
    });
    for field in ["type", "title", "status", "detail"] {
        assert!(
            v.get(field).is_some(),
            "problem body must carry {field}: {v}"
        );
    }
    assert_eq!(
        v["status"],
        serde_json::json!(expected.as_u16()),
        "problem status must echo the HTTP status: {v}"
    );
    for field in ["type", "title", "detail"] {
        assert!(
            v[field].as_str().is_some_and(|s| !s.is_empty()),
            "problem {field} must be a non-empty string: {v}"
        );
    }
    assert_valid_named_schema(spec, "ProblemDetails", &v);
    assert_security_headers(headers);
    v
}

pub(crate) fn assert_security_headers(headers: &HeaderMap) {
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers.get("referrer-policy").and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let csp = headers
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        csp.contains("frame-ancestors 'none'"),
        "CSP must contain frame-ancestors 'none', got {csp:?}"
    );
}

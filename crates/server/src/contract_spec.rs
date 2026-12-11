//! Served-spec access + schema/problem/header assertions.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};

use crate::contract_client::{content_type, get};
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

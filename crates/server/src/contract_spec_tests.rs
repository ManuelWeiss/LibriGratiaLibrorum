//! Spec-coverage + wrong-method contract tests.

use axum::http::StatusCode;

use crate::app::route_paths;
use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_map::{CONTRACT_MAP, NONEXISTENT_UUID};
use crate::contract_spec::*;

#[tokio::test]
async fn spec_coverage_every_path_has_a_contract_test() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app).await;
    // Operations actually in the served spec.
    let mut actual: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            if [
                "get", "post", "put", "patch", "delete", "head", "options", "trace",
            ]
            .contains(&method.as_str())
            {
                actual.push((method.clone(), path.clone()));
            }
        }
    }
    assert!(!actual.is_empty(), "spec must list its operations");
    let mapped: Vec<(String, String)> = CONTRACT_MAP
        .iter()
        .map(|(m, p, t)| {
            assert!(
                !t.is_empty(),
                "CONTRACT_MAP {m} {p} must name its contract test"
            );
            (m.to_string(), p.to_string())
        })
        .collect();
    // Every spec operation has a contract test.
    let missing: Vec<String> = actual
        .iter()
        .filter(|op| !mapped.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        missing.is_empty(),
        "spec operations without a contract test (add a CONTRACT_MAP entry + test): {missing:?}"
    );
    // No stale map entries (route removed but map kept).
    let stale: Vec<String> = mapped
        .iter()
        .filter(|op| !actual.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        stale.is_empty(),
        "CONTRACT_MAP entries gone from the served spec (remove them or restore the route): {stale:?}"
    );
    assert_eq!(
        mapped.len(),
        actual.len(),
        "map and spec must cover exactly the same operations"
    );
}

/// Concretize a spec path for live probing: every `{placeholder}`
/// segment is replaced (uuid-like with a nonexistent UUID, others
/// with `1`); any non-slash segment matches the router template, so
/// the probed URI always hits the intended route.
fn concrete(spec_path: &str) -> String {
    spec_path
        .split('/')
        .map(|seg| match seg {
            "{uuid}" | "{book_uuid}" => NONEXISTENT_UUID,
            s if s.starts_with('{') && s.ends_with('}') => "1",
            s => s,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[tokio::test]
async fn served_routes_match_spec_wrong_method_is_405() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    // Wrong-method probes prove the router *serves* every spec path:
    // a dropped route would answer 404 (fallback), a kept route
    // answers 405 from its method fallback (frontend fallback never
    // serves HTML for wrong-method on known API paths).
    let mut probes: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        let declared: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|m| ["get", "post", "put", "patch", "delete", "head", "options"].contains(m))
            .collect();
        let probe = ["post", "delete", "put", "get"]
            .into_iter()
            .find(|m| !declared.contains(m))
            .expect("some undeclared method exists");
        probes.push((probe.to_string(), concrete(path)));
    }
    for (method, uri) in &probes {
        let (status, headers, body) = send(app.clone(), method, uri, None, None, None).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {uri} must be 405 (route served but method not declared)"
        );
        // 405 is not declared in the spec (see module docs); the
        // shape itself is still contractual problem+json.
        let v = assert_problem(&spec, &headers, &body, status);
        assert_eq!(v["title"], "method_not_allowed");
    }
    // Documented non-spec served routes (fixtures for the SPA and the
    // spec endpoint itself; see module docs).
    let (status, headers, _) = get(app.clone(), "/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    let (status, headers, body) = get(app.clone(), "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type(&headers).is_some_and(|ct| ct.starts_with("text/html")),
        "SPA root serves HTML, got {:?}",
        content_type(&headers)
    );
    assert!(!body.is_empty());
}

#[test]
fn spec_validates_against_openapi31_schema() {
    let doc = spec_value();
    assert!(
        doc["openapi"]
            .as_str()
            .is_some_and(|v| v.starts_with("3.1")),
        "spec is OpenAPI 3.1, got {:?}",
        doc["openapi"]
    );
    let validator = openapi31_validator();
    let errors: Vec<String> = validator.iter_errors(&doc).map(|e| e.to_string()).collect();
    assert!(
        errors.is_empty(),
        "ApiDoc must validate against the OpenAPI 3.1 schema: {errors:?}"
    );
    // Negative canary: the validator is not vacuous.
    let invalid = serde_json::json!({"openapi": "3.1.0"});
    assert!(
        !validator.is_valid(&invalid),
        "validator must reject a document missing info"
    );
}

#[tokio::test]
async fn router_routes_are_documented_in_spec() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    let mut spec_ops: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            if ["get", "post", "put", "patch", "delete"].contains(&method.as_str()) {
                spec_ops.push((method.clone(), path.clone()));
            }
        }
    }
    assert!(!spec_ops.is_empty(), "spec must list its operations");
    let templates = route_paths();
    assert!(!templates.is_empty(), "router table must list its paths");
    // Discover served methods by probing: a served (method, path)
    // answers anything but 405; an unserved method answers 405 from
    // `method_not_allowed`. HEAD is ignored (auto-derived from GET,
    // never declared separately in the spec).
    let mut served_ops: Vec<(String, String)> = Vec::new();
    for template in &templates {
        let uri = concrete(template);
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            let (status, _, _) = send(app.clone(), method, &uri, None, None, None).await;
            if status != StatusCode::METHOD_NOT_ALLOWED {
                served_ops.push((method.to_lowercase(), template.to_string()));
            }
        }
    }
    // `/openapi.json` serves GET but cannot declare itself in `paths`.
    // (The SPA fallback serves HTML for unmatched non-API paths and is
    // not a route-table entry at all.)
    served_ops.retain(|(_, path)| path != "/openapi.json");
    let undocumented: Vec<String> = served_ops
        .iter()
        .filter(|op| !spec_ops.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        undocumented.is_empty(),
        "router serves operations missing from the spec (add a utoipa \
         annotation + ApiDoc paths entry): {undocumented:?}"
    );
    let unserved: Vec<String> = spec_ops
        .iter()
        .filter(|op| !served_ops.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        unserved.is_empty(),
        "spec declares operations the router does not serve: {unserved:?}"
    );
    assert_eq!(served_ops.len(), spec_ops.len());
}

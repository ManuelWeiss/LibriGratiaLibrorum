use crate::{ApiError, ProblemDetails};

#[test]
fn api_error_to_problem_keeps_shapes() {
    let err = ApiError::new("not_found", "resource not found");
    assert_eq!(err.code, "not_found");
    assert_eq!(err.message, "resource not found");
    let p = err.to_problem_details(404);
    assert_eq!(p.type_url, "about:blank");
    assert_eq!(p.title, "not_found");
    assert_eq!(p.status, 404);
    assert_eq!(p.detail, "resource not found");
    assert_eq!(p.instance, None);
}

#[test]
fn problem_serializes_with_type_field() {
    let p = ProblemDetails::new(503, "database_unavailable", "database is not ready");
    let v: serde_json::Value = serde_json::to_value(&p).unwrap();
    assert_eq!(v["type"], "about:blank");
    assert_eq!(v["title"], "database_unavailable");
    assert_eq!(v["status"], 503);
    assert_eq!(v["detail"], "database is not ready");
    assert!(v.get("instance").is_none());
}

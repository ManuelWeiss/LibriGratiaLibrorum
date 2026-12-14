//! Spec media-type + mutation-canary tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn spec_media_types_are_accurate() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app).await;
    fn content_keys(
        spec: &serde_json::Value,
        method: &str,
        path: &str,
        status: &str,
    ) -> Vec<String> {
        spec_operation(spec, method, path)["responses"][status]["content"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }
    // SSE + OPDS say exactly what the handlers serve (no text/plain).
    assert_eq!(
        content_keys(&spec, "get", "/api/v1/events", "200"),
        vec!["text/event-stream"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds", "200"),
        vec!["application/atom+xml; charset=utf-8"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds/collections/{uuid}", "200"),
        vec!["application/atom+xml; charset=utf-8"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds/opensearch.xml", "200"),
        vec!["application/opensearchdescription+xml"]
    );
    // Cover is a single accurate type; downloads declare every
    // sniffed type (spec order is declaration order).
    assert_eq!(
        content_keys(&spec, "get", "/api/v1/books/{uuid}/cover", "200"),
        vec!["image/png"]
    );
    let mut dl_keys = content_keys(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        "200",
    );
    dl_keys.sort();
    assert_eq!(
        dl_keys,
        vec![
            "application/epub+zip",
            "application/octet-stream",
            "application/x-mobipocket-ebook"
        ]
    );
    // Inline content declares the same sniffed types as download.
    let mut content_keys_sorted = content_keys(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/content",
        "200",
    );
    content_keys_sorted.sort();
    assert_eq!(
        content_keys_sorted,
        vec![
            "application/epub+zip",
            "application/octet-stream",
            "application/x-mobipocket-ebook"
        ]
    );
    // Reader config is JSON with mode + nullable base url.
    let reader_cfg = &spec["components"]["schemas"]["ReaderConfigDto"];
    assert_eq!(
        reader_cfg["properties"]["reader_base_url"]["type"],
        serde_json::json!(["string", "null"])
    );
    assert!(
        reader_cfg["properties"].get("mode").is_some(),
        "{reader_cfg}"
    );
    // Errors are problem+json everywhere the spec declares them.
    for (method, path, status) in [
        ("get", "/api/v1/auth/me", "401"),
        ("patch", "/api/v1/books/{uuid}", "422"),
        ("get", "/opds", "401"),
        ("get", "/opds/collections/{uuid}", "404"),
    ] {
        assert_eq!(
            content_keys(&spec, method, path, status),
            vec!["application/problem+json"],
            "{method} {path} {status}"
        );
    }
    // Examples are present where promised.
    let dl = &spec["paths"]["/api/v1/books/{uuid}/files/{file_id}/download"]["get"]["responses"]["200"]
        ["content"]["application/epub+zip"];
    assert!(dl.get("example").is_some(), "download epub example: {dl}");
    let content = &spec["paths"]["/api/v1/books/{uuid}/files/{file_id}/content"]["get"]["responses"]
        ["200"]["content"]["application/epub+zip"];
    assert!(
        content.get("example").is_some(),
        "content epub example: {content}"
    );
    let cover = &spec["paths"]["/api/v1/books/{uuid}/cover"]["get"]["responses"]["200"]["content"]
        ["image/png"];
    assert!(cover.get("example").is_some(), "cover example: {cover}");
    let sse =
        &spec["paths"]["/api/v1/events"]["get"]["responses"]["200"]["content"]["text/event-stream"];
    assert!(sse.get("example").is_some(), "sse example: {sse}");
    // The relation fields are in the patch schema (array/map, nullable).
    let patch = &spec["components"]["schemas"]["BookPatch"];
    assert_eq!(
        patch["properties"]["authors"]["type"],
        serde_json::json!(["array", "null"])
    );
    assert_eq!(
        patch["properties"]["tags"]["type"],
        serde_json::json!(["array", "null"])
    );
    assert_eq!(
        patch["properties"]["identifiers"]["type"],
        serde_json::json!(["object", "null"])
    );
    // Detail carries the new fields.
    let detail = &spec["components"]["schemas"]["BookDetailDto"];
    assert!(detail["properties"].get("tags").is_some(), "{detail}");
    assert!(
        detail["properties"].get("identifiers").is_some(),
        "{detail}"
    );
    assert_eq!(
        detail["properties"]["editable"]["type"],
        serde_json::json!("boolean"),
        "{detail}"
    );
    // Filename fallback is in every book-carrying schema: nullable
    // string with a filename example. The happy-path schema
    // validations in `books_list_contract` / `search_contract` /
    // `shelves_contract` / `book_detail_contract` enforce the served
    // values against these schemas (same routes, map unchanged).
    for schema_name in ["BookDto", "SearchHitDto", "BookDetailDto"] {
        let schema = &spec["components"]["schemas"][schema_name];
        let prop = &schema["properties"]["file_name"];
        assert_eq!(
            prop["type"],
            serde_json::json!(["string", "null"]),
            "{schema_name}.file_name type: {schema}"
        );
        assert_eq!(
            prop["example"], "metadata-less-book.epub",
            "{schema_name}.file_name example: {schema}"
        );
    }
}

#[tokio::test]
async fn mutation_breakage_turns_suite_red() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let mut v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Healthy: validates.
    assert_valid_named_schema(&spec, "CurrentUser", &v);
    // Canary breakage: the server stops sending a required field.
    let obj = v.as_object_mut().unwrap();
    obj.remove("username");
    let validator = validator_for_fragment(
        &spec,
        &spec["components"]["schemas"]["CurrentUser"],
        "mutation canary",
    );
    let errors: Vec<String> = validator.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(
        !errors.is_empty(),
        "canary: removing required CurrentUser.username must FAIL validation"
    );
    println!("mutation canary correctly fails: {errors:?}");
}

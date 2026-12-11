//! SSE helper unit tests.

use axum::http::{HeaderMap, HeaderValue};

use crate::events::parse_last_event_id;

#[test]
fn last_event_id_parses_only_nonnegative_decimals() {
    let mut headers = HeaderMap::new();
    headers.insert("last-event-id", HeaderValue::from_static("42"));
    assert_eq!(parse_last_event_id(&headers), Some(42));
    headers.insert("last-event-id", HeaderValue::from_static("abc"));
    assert_eq!(parse_last_event_id(&headers), None);
    headers.insert("last-event-id", HeaderValue::from_static("-1"));
    assert_eq!(parse_last_event_id(&headers), None);
    headers.remove("last-event-id");
    assert_eq!(parse_last_event_id(&headers), None);
    headers.insert("last-event-id", HeaderValue::from_static("0"));
    assert_eq!(parse_last_event_id(&headers), Some(0));
}

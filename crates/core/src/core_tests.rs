//! Domain core tests.

use crate::{ExecutionContext, Versioned};
use uuid::Uuid;
#[test]
fn execution_context_records_initiator() {
    let uid = Uuid::now_v7();
    let ctx = ExecutionContext::system("scan_collection", Some(uid));
    assert_eq!(ctx.initiated_by, Some(uid));
}
#[test]
fn versioned_payload_roundtrips() {
    let p = Versioned {
        v: 1,
        data: serde_json::json!({"a": 1}),
    };
    let s = serde_json::to_string(&p).unwrap();
    let back: Versioned<serde_json::Value> = serde_json::from_str(&s).unwrap();
    assert_eq!(back.v, 1);
}

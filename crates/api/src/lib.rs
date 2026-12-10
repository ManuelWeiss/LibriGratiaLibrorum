//! API shared types (routers land in Phase 3). Phase 0: error + health DTOs.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Health {
    pub status: String,
    pub version: String,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            status: "ok".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn to_problem_details(&self, status: u16) -> ProblemDetails {
        ProblemDetails::new(status, self.code.clone(), self.message.clone())
    }
}

/// RFC 9457 problem details (`application/problem+json`).
///
/// `code` on [`ApiError`] becomes `title`; `message` becomes `detail`.
/// `type` defaults to `about:blank` (no custom type URI in this slice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    pub type_url: String,
    pub title: String,
    pub status: u16,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

impl ProblemDetails {
    pub fn new(status: u16, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            type_url: "about:blank".to_string(),
            title: title.into(),
            status,
            detail: detail.into(),
            instance: None,
        }
    }

    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

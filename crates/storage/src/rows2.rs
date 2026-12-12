//! Stored-row types: outbox, jobs, search hits, users, sessions, tokens, fields.

use sqlx::FromRow;

#[derive(Debug, Clone, FromRow)]
pub struct OutboxRow {
    pub id: i64,
    pub topic: String,
    pub payload_json: String,
    pub claim: Option<String>,
    pub claimed_until: Option<String>,
    pub attempts: i64,
    pub delivered_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub idempotency_key: String,
    pub payload_json: String,
    pub state: String,
    pub priority: i64,
    pub attempts: i64,
    pub max_attempts: i64,
    pub error: Option<String>,
    pub run_after: String,
    pub lease_until: Option<String>,
    pub worker_claim: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct SearchHit {
    pub book_id: i64,
    pub title: String,
    pub rank: f64,
    pub snippet: String,
}
#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub id: i64,
    pub uuid: String,
    pub username: String,
    pub display_name: Option<String>,
    pub password_hash: Option<String>,
    pub role: String,
    pub disabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct SessionRow {
    pub id: String,
    pub prefix: Option<String>,
    pub user_id: i64,
    pub expires_at: String,
    pub absolute_expires_at: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct TokenRow {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub prefix: Option<String>,
    pub token_hash: String,
    pub scopes: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MemberRow {
    pub user_id: i64,
    pub username: String,
    pub level: String,
    pub granted_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldDefinitionRow {
    pub id: i64,
    pub key: String,
    pub label: String,
    #[sqlx(rename = "type")]
    pub field_type: String,
    pub multi: bool,
    pub owner: String,
    pub config_json: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldValueRow {
    pub book_id: i64,
    pub field_id: i64,
    pub value_json: String,
    pub field_key: String,
}

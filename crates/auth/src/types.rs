// ---- authentication ----

#[derive(Debug, Clone)]
pub enum Presented {
    SessionCookie(String),
    BearerToken(String),
    Basic { username: String, password: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Admin,
    User,
}

impl Role {
    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(Role::Admin),
            "user" => Some(Role::User),
            _ => None,
        }
    }
}

/// Who was authenticated and with what. `token_scopes` is `None` for
/// sessions and Basic auth (full user rights); `Some` for API tokens.
#[derive(Debug, Clone)]
pub struct AuthnContext {
    pub user_id: i64,
    pub username: String,
    pub role: Role,
    pub token_scopes: Option<Vec<String>>,
    pub credential: String,
}

impl AuthnContext {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

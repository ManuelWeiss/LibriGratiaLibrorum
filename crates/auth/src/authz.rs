use crate::password::{dummy_hash, sha256_hex, verify_password};
use crate::session::hash_session_secret;
use crate::token::{secret_matches, split_token};
use crate::types::{AuthnContext, Presented, Role};
use crate::{
    AuthError, SESSION_IDLE_DAYS, SESSION_TOUCH_AFTER_DAYS, TOKEN_TOUCH_AFTER_HOURS, now_plus,
};
use lgl_storage::Db;
use time::Duration;

pub struct DbAuthz {
    db: Db,
}

impl std::fmt::Debug for DbAuthz {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbAuthz").finish_non_exhaustive()
    }
}

impl DbAuthz {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn authenticate(&self, presented: Presented) -> Result<AuthnContext, AuthError> {
        match presented {
            Presented::SessionCookie(secret) => self.auth_session(&secret).await,
            Presented::BearerToken(token) => self.auth_token(&token).await,
            Presented::Basic { username, password } => self.auth_basic(&username, &password).await,
        }
    }

    async fn user_ctx(
        &self,
        user_id: i64,
        token_scopes: Option<Vec<String>>,
        credential: String,
    ) -> Result<AuthnContext, AuthError> {
        let u = self.db.get_user(user_id).await?;
        if u.disabled {
            return Err(AuthError::Disabled);
        }
        let role = Role::from_db(&u.role)
            .ok_or_else(|| AuthError::InvalidInput(format!("bad role {}", u.role)))?;
        Ok(AuthnContext {
            user_id: u.id,
            username: u.username,
            role,
            token_scopes,
            credential,
        })
    }

    async fn auth_session(&self, secret: &str) -> Result<AuthnContext, AuthError> {
        let row = self
            .db
            .get_session(&sha256_hex(secret))
            .await?
            .ok_or(AuthError::InvalidCredentials)?;
        let ctx = self
            .user_ctx(
                row.user_id,
                None,
                format!("session:{}", row.prefix.clone().unwrap_or_default()),
            )
            .await?;
        // Sliding idle window: only rewrite expiry if the idle deadline is
        // old enough to matter, avoiding a write on every single request.
        // The idle renewal never extends past the absolute deadline.
        if row.expires_at < now_plus(Duration::days(SESSION_TOUCH_AFTER_DAYS)) {
            let idle = now_plus(Duration::days(SESSION_IDLE_DAYS));
            let new_expiry = match row.absolute_expires_at.as_deref() {
                Some(abs) if abs < idle.as_str() => abs.to_string(),
                _ => idle,
            };
            self.db
                .touch_session(&hash_session_secret(secret), &new_expiry)
                .await?;
        }
        Ok(ctx)
    }

    async fn auth_token(&self, presented: &str) -> Result<AuthnContext, AuthError> {
        let (prefix, body) = split_token(presented).ok_or(AuthError::InvalidCredentials)?;
        let row = self
            .db
            .get_token_by_prefix(prefix)
            .await?
            .filter(|t| secret_matches(body, &t.token_hash))
            .ok_or(AuthError::InvalidCredentials)?;
        let scopes: Vec<String> = serde_json::from_str(&row.scopes)
            .map_err(|e| AuthError::InvalidInput(format!("bad token scopes: {e}")))?;
        let ctx = self
            .user_ctx(
                row.user_id,
                Some(scopes),
                format!("token:{}", row.prefix.clone().unwrap_or_default()),
            )
            .await?;
        let touch_after = now_plus(-Duration::hours(TOKEN_TOUCH_AFTER_HOURS));
        if row
            .last_used_at
            .as_deref()
            .is_none_or(|t| t < touch_after.as_str())
        {
            self.db.touch_token(row.id).await?;
        }
        Ok(ctx)
    }

    async fn auth_basic(&self, username: &str, password: &str) -> Result<AuthnContext, AuthError> {
        match self.db.get_user_by_name(username).await {
            Ok(u) => {
                let hash = u.password_hash.clone().unwrap_or_else(dummy_hash);
                if !verify_password(password, &hash) {
                    return Err(AuthError::InvalidCredentials);
                }
                self.user_ctx(u.id, None, "basic".to_string()).await
            }
            Err(_) => {
                // Same work as a real check: no user enumeration via timing.
                verify_password(password, &dummy_hash());
                Err(AuthError::InvalidCredentials)
            }
        }
    }

    fn scope_allows(&self, ctx: &AuthnContext, need: &str) -> bool {
        match &ctx.token_scopes {
            None => true,
            Some(scopes) => scopes.iter().any(|s| s == need),
        }
    }

    /// Shared collection-access check behind the read/write helpers:
    /// scope gate, then admin bypass, then the stored grant.
    async fn access_allows(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
        scope: &str,
        accepted: &[&str],
    ) -> Result<bool, AuthError> {
        if !self.scope_allows(ctx, scope) {
            return Ok(false);
        }
        if ctx.is_admin() {
            return Ok(true);
        }
        Ok(self
            .db
            .get_access(collection_id, ctx.user_id)
            .await?
            .as_deref()
            .is_some_and(|grant| accepted.contains(&grant)))
    }

    pub async fn can_read_collection(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
    ) -> Result<bool, AuthError> {
        self.access_allows(ctx, collection_id, "read", &["read", "write"])
            .await
    }

    pub async fn can_write_collection(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
    ) -> Result<bool, AuthError> {
        self.access_allows(ctx, collection_id, "write", &["write"])
            .await
    }

    pub fn can_manage_users(&self, ctx: &AuthnContext) -> bool {
        ctx.is_admin() && self.scope_allows(ctx, "write")
    }

    /// Collection ids the actor may read (admins: everything, with write).
    pub async fn readable_collections(
        &self,
        ctx: &AuthnContext,
    ) -> Result<Vec<(i64, String)>, AuthError> {
        if !self.scope_allows(ctx, "read") {
            return Ok(Vec::new());
        }
        if ctx.is_admin() {
            return Ok(self
                .db
                .list_collections()
                .await?
                .into_iter()
                .map(|c| (c.id, "write".to_string()))
                .collect());
        }
        Ok(self.db.user_collection_ids(ctx.user_id).await?)
    }

    pub async fn writable_collections(
        &self,
        ctx: &AuthnContext,
    ) -> Result<Vec<(i64, String)>, AuthError> {
        Ok(self
            .readable_collections(ctx)
            .await?
            .into_iter()
            .filter(|(_, level)| level == "write" && self.scope_allows(ctx, "write"))
            .collect())
    }

    pub fn db(&self) -> &Db {
        &self.db
    }
}

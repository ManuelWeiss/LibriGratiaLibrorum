//! API token helpers.

use lgl_storage::{Db, TokenRow};
use std::path::Path;

pub(crate) async fn token_mint(
    db: &Db,
    data_dir: &Path,
    username: &str,
    name: &str,
    scopes: &[String],
    expires_days: Option<i64>,
) -> anyhow::Result<(TokenRow, String)> {
    let _ = data_dir;
    let empty;
    let effective: &[String] = if scopes.is_empty() {
        empty = vec!["read".to_string()];
        &empty
    } else {
        scopes
    };
    for s in effective {
        if s != "read" && s != "write" {
            anyhow::bail!("invalid scope {s:?}: use read|write");
        }
    }
    let user = db.get_user_by_name(username).await?;
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    let expires_at = expires_days.map(lgl_auth::expiry_after_days);
    let scopes_json = serde_json::to_string(effective)?;
    let row = db
        .create_token(
            user.id,
            name,
            &prefix,
            &token_hash,
            &scopes_json,
            expires_at.as_deref(),
        )
        .await?;
    let prefix_out = row.prefix.as_deref().unwrap_or(&prefix);
    println!(
        "token id={} name={} prefix={}",
        row.id, row.name, prefix_out
    );
    println!("secret: {presented}");
    println!("WARNING: shown once and never stored.");
    Ok((row, presented))
}

pub(crate) async fn token_list(
    db: &Db,
    data_dir: &Path,
    username: &str,
) -> anyhow::Result<Vec<TokenRow>> {
    let _ = data_dir;
    let user = db.get_user_by_name(username).await?;
    let toks = db.list_user_tokens(user.id).await?;
    for t in &toks {
        let prefix = t.prefix.as_deref().unwrap_or("");
        let expires = t.expires_at.as_deref().unwrap_or("never");
        let last_used = t.last_used_at.as_deref().unwrap_or("-");
        println!(
            "id={} name={} prefix={} scopes={} expires={} last_used={}",
            t.id, t.name, prefix, t.scopes, expires, last_used
        );
    }
    Ok(toks)
}

pub(crate) async fn token_revoke(db: &Db, data_dir: &Path, id: i64) -> anyhow::Result<()> {
    let _ = data_dir;
    db.revoke_token(id).await?;
    println!("ok");
    Ok(())
}

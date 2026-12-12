//! User management helpers.

use lgl_storage::{Db, UserRow};
use std::path::Path;

pub(crate) async fn user_add(
    db: &Db,
    data_dir: &Path,
    username: &str,
    admin: bool,
    display_name: Option<&str>,
    password: &str,
) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let n = username.chars().count();
    if n == 0 || n > 64 {
        anyhow::bail!("username must be 1-64 characters");
    }
    if password.chars().count() < 12 {
        anyhow::bail!("password must be at least 12 characters");
    }
    let is_first = db.list_users().await?.is_empty();
    let role = if is_first || admin { "admin" } else { "user" };
    if is_first {
        println!("first user: granted admin");
    }
    let hash = lgl_auth::hash_password(password)?;
    let row = db.create_user(username, display_name, &hash, role).await?;
    println!(
        "user {} id={} uuid={} role={}",
        row.username, row.id, row.uuid, row.role
    );
    Ok(row)
}

pub(crate) async fn user_list(db: &Db, data_dir: &Path) -> anyhow::Result<Vec<UserRow>> {
    let _ = data_dir;
    let users = db.list_users().await?;
    for u in &users {
        println!("{} {} {} disabled={}", u.id, u.username, u.role, u.disabled);
    }
    Ok(users)
}

pub(crate) async fn user_disable(
    db: &Db,
    data_dir: &Path,
    username: &str,
) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let u = db.get_user_by_name(username).await?;
    db.disable_user(u.id, true).await?;
    println!("disabled user {username}");
    Ok(db.get_user(u.id).await?)
}

pub(crate) async fn user_enable(
    db: &Db,
    data_dir: &Path,
    username: &str,
) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let u = db.get_user_by_name(username).await?;
    db.disable_user(u.id, false).await?;
    println!("enabled user {username}");
    Ok(db.get_user(u.id).await?)
}

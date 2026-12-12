//! Collection sharing helpers.

use lgl_storage::{Db, MemberRow};
use std::path::Path;

pub(crate) async fn share_add(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    user: &str,
    level: &str,
) -> anyhow::Result<()> {
    let _ = data_dir;
    if level != "read" && level != "write" {
        anyhow::bail!("invalid level {level:?}: use read|write");
    }
    let coll = db.get_collection_by_name(collection).await?;
    let u = db.get_user_by_name(user).await?;
    db.grant_access(coll.id, u.id, level, Some("cli")).await?;
    println!("granted {level} on {collection} to {user}");
    Ok(())
}

pub(crate) async fn share_remove(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    user: &str,
) -> anyhow::Result<()> {
    let _ = data_dir;
    let coll = db.get_collection_by_name(collection).await?;
    let u = db.get_user_by_name(user).await?;
    db.revoke_access(coll.id, u.id).await?;
    println!("ok");
    Ok(())
}

pub(crate) async fn share_list(
    db: &Db,
    data_dir: &Path,
    collection: &str,
) -> anyhow::Result<Vec<MemberRow>> {
    let _ = data_dir;
    let coll = db.get_collection_by_name(collection).await?;
    let members = db.list_members(coll.id).await?;
    for m in &members {
        println!("{} {} {}", m.username, m.level, m.granted_at);
    }
    Ok(members)
}

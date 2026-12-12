//! Admin subcommand dispatch.

use crate::backend::{open_db, rt};
use crate::cmd_helpers::{read_password_stdin, worker_run};
use crate::shares::{share_add, share_list, share_remove};
use crate::tokens::{token_list, token_mint, token_revoke};
use crate::users::{user_add, user_disable, user_enable, user_list};
use crate::{ShareCmd, TokenCmd, UserCmd, WorkerCmd};
use std::path::PathBuf;

pub(crate) fn user(cmd: UserCmd, dir: &PathBuf) -> anyhow::Result<()> {
    match cmd {
        UserCmd::Add {
            username,
            admin,
            display_name,
            password_stdin,
        } => {
            if !password_stdin {
                anyhow::bail!("--password-stdin is required");
            }
            let password = read_password_stdin()?;
            let db = open_db(dir)?;
            rt().block_on(user_add(
                &db,
                dir.as_path(),
                &username,
                admin,
                display_name.as_deref(),
                &password,
            ))?;
        }
        UserCmd::List => {
            let db = open_db(dir)?;
            rt().block_on(user_list(&db, dir.as_path()))?;
        }
        UserCmd::Disable { username } => {
            let db = open_db(dir)?;
            rt().block_on(user_disable(&db, dir.as_path(), &username))?;
        }
        UserCmd::Enable { username } => {
            let db = open_db(dir)?;
            rt().block_on(user_enable(&db, dir.as_path(), &username))?;
        }
    }
    Ok(())
}

pub(crate) fn token(cmd: TokenCmd, dir: &PathBuf) -> anyhow::Result<()> {
    match cmd {
        TokenCmd::Mint {
            username,
            name,
            scopes,
            expires_days,
        } => {
            let db = open_db(dir)?;
            let scopes_vec: Vec<String> = match scopes {
                Some(s) => s
                    .split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect(),
                None => vec!["read".to_string()],
            };
            rt().block_on(token_mint(
                &db,
                dir.as_path(),
                &username,
                &name,
                &scopes_vec,
                expires_days,
            ))?;
        }
        TokenCmd::List { username } => {
            let db = open_db(dir)?;
            rt().block_on(token_list(&db, dir.as_path(), &username))?;
        }
        TokenCmd::Revoke { id } => {
            let db = open_db(dir)?;
            rt().block_on(token_revoke(&db, dir.as_path(), id))?;
        }
    }
    Ok(())
}

pub(crate) fn share(cmd: ShareCmd, dir: &PathBuf) -> anyhow::Result<()> {
    match cmd {
        ShareCmd::Add {
            collection,
            user,
            level,
        } => {
            let db = open_db(dir)?;
            rt().block_on(share_add(&db, dir.as_path(), &collection, &user, &level))?;
        }
        ShareCmd::Remove { collection, user } => {
            let db = open_db(dir)?;
            rt().block_on(share_remove(&db, dir.as_path(), &collection, &user))?;
        }
        ShareCmd::List { collection } => {
            let db = open_db(dir)?;
            rt().block_on(share_list(&db, dir.as_path(), &collection))?;
        }
    }
    Ok(())
}

pub(crate) fn worker(cmd: WorkerCmd, dir: &PathBuf) -> anyhow::Result<()> {
    match cmd {
        WorkerCmd::Run {
            once,
            until_idle,
            kinds,
            lease_secs,
        } => {
            if once && until_idle {
                anyhow::bail!("--once and --until-idle are mutually exclusive");
            }
            let db = open_db(dir)?;
            let kinds_vec: Vec<String> = match kinds {
                Some(s) => s
                    .split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect(),
                None => vec!["scan_collection".to_string(), "reindex".to_string()],
            };
            rt().block_on(worker_run(
                &db,
                dir.as_path(),
                once,
                until_idle,
                kinds_vec,
                lease_secs,
            ))?;
        }
    }
    Ok(())
}

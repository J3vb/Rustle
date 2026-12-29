//! A copy of the database from just before a new version of Rustle changes its layout,
//! kept next to it. The older version cannot read the changed one: with this copy and
//! the older rustle.exe there is a way back.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use tracing::{info, warn};

use crate::{Result, StoreError};

/// Where the copy of the database at `db` is kept.
pub fn update_backup_path(db: &Path) -> PathBuf {
    let mut name = OsString::from(db.as_os_str());
    name.push(".before-update");
    PathBuf::from(name)
}

/// Copy the database, encrypted with the same key. A failure stops the update of the
/// layout: the database is left as it was.
pub(crate) fn make(conn: &Connection, db: &Path) -> Result<()> {
    let to = update_backup_path(db);
    let mut part = to.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let _ = std::fs::remove_file(&part);
    let copied = conn
        .execute("VACUUM INTO ?1", [part.to_string_lossy()])
        .map_err(|e| e.to_string())
        .and_then(|_| std::fs::rename(&part, &to).map_err(|e| e.to_string()));
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&part);
        return Err(StoreError::Io(format!(
            "Rustle could not make a safety copy of your mail before this update, so nothing was changed. \
             Check that the disk has room, then try again. ({e})"
        )));
    }
    info!("database copied before the update");
    Ok(())
}

/// Delete the copy: it holds the mail of an account that is being removed.
pub(crate) fn forget(conn: &Connection) {
    let Some(db) = conn.path().filter(|p| !p.is_empty()) else { return };
    match std::fs::remove_file(update_backup_path(Path::new(db))) {
        Ok(()) => info!("safety copy from before an update deleted"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!(error = %e, "could not delete the safety copy from before an update"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::tests::sample_config;
    use crate::vault::DbKey;
    use crate::{MIGRATIONS, apply_migration};

    #[test]
    fn an_update_of_the_layout_keeps_a_copy_that_opens_with_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = DbKey::generate().unwrap();

        // A database of the version before the newest one, with an account in it.
        let older = MIGRATIONS.len() - 1;
        let mut conn = Store::open_raw(&db, &key).unwrap();
        let tx = conn.transaction().unwrap();
        for (i, sql) in MIGRATIONS[..older].iter().enumerate() {
            apply_migration(&tx, i as u32 + 1, sql).unwrap();
        }
        tx.pragma_update(None, "user_version", older as u32).unwrap();
        tx.commit().unwrap();
        drop(conn);

        let store = Store::open(&db, &key).unwrap();
        let id = store.insert_account(&sample_config("me@example.com")).unwrap();
        let backup = update_backup_path(&db);
        assert!(!crate::encrypt::is_plain_database(&backup));
        let copy = Store::open_raw(&backup, &key).unwrap();
        let version: u32 = copy.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(version as usize, older, "the copy is from before the update");
        drop(copy);

        // Removing an account takes the copy with it.
        let account = store.get_account(id).unwrap();
        store
            .delete_account_after_check::<StoreError, fn() -> Result<()>>(
                id,
                &account.config,
                || Ok(()),
                || Ok(|| Ok(())),
            )
            .unwrap();
        assert!(!backup.exists());

        // Without an update of the layout there is no copy, nor for a new database.
        drop(store);
        drop(Store::open(&db, &key).unwrap());
        assert!(!backup.exists());
        let fresh = dir.path().join("fresh.db");
        drop(Store::open(&fresh, &key).unwrap());
        assert!(!update_backup_path(&fresh).exists());
    }
}

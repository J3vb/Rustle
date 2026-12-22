//! Encrypting an old database when something else is in the way.

use super::*;

#[test]
fn a_database_that_is_busy_does_not_cost_the_encrypted_copy() {
    // Cut off while the old file was being zeroed, and at the next start the good copy is
    // busy for a while: that is no sign of a wrong key.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    store_with_marker(&Store::open(&path, &test_key()).unwrap());
    let old = dir.path().join("rustle.db.wiping");
    std::fs::write(&old, [0u8; 4096]).unwrap();

    let holder = rusqlite::Connection::open(&path).unwrap();
    holder.execute_batch(&format!("PRAGMA key = {};", test_key().sql_literal().as_str())).unwrap();
    holder.execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE").unwrap();
    encrypt::prepare(&path, &test_key()).unwrap();
    assert!(old.exists() && path.exists(), "nothing is moved");
    drop(holder);

    let store = Store::open(&path, &test_key()).unwrap();
    assert_eq!(store.search(MARKER, 10).unwrap().len(), 1);
    assert!(!old.exists());
}

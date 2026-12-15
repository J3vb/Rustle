//! A migration that has shipped never changes: people's databases already ran it.

use aws_lc_rs::digest::{SHA256, digest};
use rustle_storage::MIGRATIONS;

const LIST: &str = include_str!("../shipped-migrations.txt");

fn fingerprint(sql: &str) -> String {
    hex::encode(digest(&SHA256, sql.replace("\r\n", "\n").as_bytes()))
}

fn listed() -> Vec<(usize, String)> {
    LIST.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (number, hash) =
                line.split_once(' ').unwrap_or_else(|| panic!("`{line}` should be `<number> <sha-256>`"));
            let number = number.parse().unwrap_or_else(|_| panic!("`{number}` is not a migration number"));
            (number, hash.trim().to_owned())
        })
        .collect()
}

#[test]
fn shipped_migrations_never_change() {
    let listed = listed();
    for (number, hash) in &listed {
        let sql = number
            .checked_sub(1)
            .and_then(|i| MIGRATIONS.get(i))
            .unwrap_or_else(|| panic!("migration {number} is listed but gone: never remove one"));
        assert_eq!(
            &fingerprint(sql),
            hash,
            "migration {number} changed. Never edit a shipped migration: put it back and add a new one."
        );
    }
}

#[test]
fn every_migration_is_listed_in_order() {
    let listed = listed();
    let numbers: Vec<usize> = listed.iter().map(|(n, _)| *n).collect();
    let expected: Vec<usize> = (1..=numbers.len()).collect();
    assert_eq!(numbers, expected, "shipped-migrations.txt must list 1, 2, 3, ... in order");
    let missing: Vec<String> = MIGRATIONS
        .iter()
        .enumerate()
        .skip(listed.len())
        .map(|(i, sql)| format!("{} {}", i + 1, fingerprint(sql)))
        .collect();
    assert!(
        missing.is_empty(),
        "new migration: add these lines to crates/storage/shipped-migrations.txt\n{}",
        missing.join("\n")
    );
}

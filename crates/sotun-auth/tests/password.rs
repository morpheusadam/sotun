//! Password policy and hashing (pure, no database).
use sotun_auth::password::{self, MAX_LEN, MIN_LEN, WEAK_CODE};

fn weak(p: &str) -> bool {
    match password::validate(p) {
        Ok(()) => false,
        Err(e) => {
            assert_eq!(e.status, 422, "weak password is a 422");
            assert_eq!(e.code, WEAK_CODE);
            true
        }
    }
}

#[test]
fn length_bounds() {
    assert!(weak(&"a1".repeat(MIN_LEN / 2 - 1)));
    assert!(weak(""));
    assert!(!weak("correct horse battery"));
    assert!(!weak(&format!("Ab1{}", "x".repeat(MAX_LEN - 3))));
    assert!(weak(&format!("Ab1{}", "x".repeat(MAX_LEN - 2))));
}

#[test]
fn counts_characters_not_bytes() {
    // 10 two-byte characters: long enough by characters.
    assert!(!weak("äöüßéèêëïî"));
    // 9 characters, 18 bytes: still too short.
    assert!(weak("äöüßéèêëï"));
}

#[test]
fn rejects_single_repeated_character_and_common_passwords() {
    assert!(weak("aaaaaaaaaaaa"));
    assert!(weak("AAAAAAAAAAAA"));
    assert!(weak("1234567890"));
    assert!(weak("QWERTYUIOP"), "common list is case-insensitive");
}

#[test]
fn hash_verify_roundtrip() {
    let h = password::hash("correct horse battery").unwrap();
    assert!(h.starts_with("$argon2id$"), "argon2id PHC string: {h}");
    assert!(password::verify("correct horse battery", &h));
    assert!(!password::verify("correct horse batterY", &h));
    assert!(!password::verify("", &h));
}

#[test]
fn hash_is_salted() {
    let a = password::hash("same password here").unwrap();
    let b = password::hash("same password here").unwrap();
    assert_ne!(a, b);
    assert!(password::verify("same password here", &a));
    assert!(password::verify("same password here", &b));
}

#[test]
fn verify_never_panics_on_garbage_hashes() {
    assert!(!password::verify("x", ""));
    assert!(!password::verify("x", "not a phc string"));
    assert!(!password::verify("x", "$argon2id$broken"));
}

#[test]
fn dummy_hash_is_stable_valid_and_matches_nothing_guessable() {
    let d = password::dummy_hash();
    assert!(d.starts_with("$argon2id$"));
    assert_eq!(d, password::dummy_hash(), "computed once per process");
    assert!(!password::verify("password", d));
    assert!(!password::verify("", d));
}

//! Std-only bench (criterion is not vendored offline). Run: `cargo bench -p sotun-authz`.
//! Compares the old Vec-allocating matcher with the allocation-free `pattern_match` and
//! asserts they agree on a grid of inputs.
use sotun_authz::pattern_match;
use std::hint::black_box;
use std::time::Instant;

fn old_match(pattern: &str, id: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let pat: Vec<&str> = pattern.split('.').collect();
    let seg: Vec<&str> = id.split('.').collect();
    for (i, p) in pat.iter().enumerate() {
        if *p == "*" && i == pat.len() - 1 {
            return seg.len() >= pat.len();
        }
        match seg.get(i) {
            Some(s) if *p == "*" || p == s => {}
            _ => return false,
        }
    }
    pat.len() == seg.len()
}

fn main() {
    let pats = [
        "*",
        "crm.*",
        "crm.lead.*",
        "crm.lead.read",
        "*.lead.read",
        "a.*.c",
        "crm",
    ];
    let ids = [
        "crm",
        "crm.lead",
        "crm.lead.read",
        "crm.lead.read.x",
        "a.b.c",
        "x.lead.read",
        "a.b",
    ];
    for p in pats {
        for i in ids {
            assert_eq!(old_match(p, i), pattern_match(p, i), "{p} vs {i}");
        }
    }
    let n = 2_000_000u32;
    let t = Instant::now();
    let mut c = 0u32;
    for _ in 0..n {
        for p in pats {
            c += old_match(black_box(p), black_box("crm.lead.read")) as u32;
        }
    }
    let old = t.elapsed();
    let t = Instant::now();
    let mut d = 0u32;
    for _ in 0..n {
        for p in pats {
            d += pattern_match(black_box(p), black_box("crm.lead.read")) as u32;
        }
    }
    let new = t.elapsed();
    assert_eq!(c, d);
    println!(
        "pattern_match old {old:?} new {new:?} speedup {:.2}x",
        old.as_secs_f64() / new.as_secs_f64()
    );
}

//! Embed `migrations/*.sql` at compile time (D-PERF-3).
//!
//! Replaces `sqlx::migrate!`, whose proc-macro made every build compile the sqlx Postgres and
//! SQLite drivers a second time for the host. The generated table is read by
//! [`crate::migrator`], which builds the same `Migration`s the macro did (same version,
//! description and SHA-384 checksum), so databases migrated before keep validating.

use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = manifest.join("../../migrations");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "sql"))
        .collect();
    files.sort();
    let mut out = String::from("pub(crate) const MIGRATIONS: &[(i64, &str, &str)] = &[\n");
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // Same parsing as sqlx: `<VERSION>_<DESCRIPTION>.sql`, `_` in the description becomes a space.
        let (version, rest) = name
            .split_once('_')
            .unwrap_or_else(|| panic!("migration {name}: expected <VERSION>_<DESCRIPTION>.sql"));
        assert!(
            !rest.ends_with(".up.sql") && !rest.ends_with(".down.sql"),
            "migration {name}: reversible migrations are not supported"
        );
        let version: i64 = version
            .parse()
            .unwrap_or_else(|_| panic!("migration {name}: version is not an integer"));
        let description = rest.trim_end_matches(".sql").replace('_', " ");
        let abs = path.canonicalize().unwrap();
        writeln!(
            out,
            "    ({version}, {description:?}, include_str!({:?})),",
            abs.to_string_lossy()
        )
        .unwrap();
    }
    out.push_str("];\n");
    let dest = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("migrations.rs");
    std::fs::write(dest, out).unwrap();
}

//! Environment-driven settings of the files battery (kept out of `sotun_core::Config` so the
//! core struct stays small; every key is documented in `.env.example` and `docs/files.md`).
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `SOTUN_FILES_BACKEND` | `local` | `local` (disk) or `s3` (S3-compatible, path-style) |
//! | `SOTUN_FILES_DIR` | `<SOTUN_DATA_DIR>/files` | folder of the local backend |
//! | `SOTUN_FILES_MAX_BYTES` | `10485760` (10 MiB) | largest accepted file |
//! | `SOTUN_FILES_ALLOWED_TYPES` | images, pdf, text, csv, json, zip, Office | comma list of media types; `image/*` and `*/*` work |
//! | `SOTUN_FILES_S3_ENDPOINT` | | e.g. `https://s3.eu-west-1.amazonaws.com` or a MinIO URL |
//! | `SOTUN_FILES_S3_BUCKET` | | bucket name |
//! | `SOTUN_FILES_S3_REGION` | `us-east-1` | signing region |
//! | `SOTUN_FILES_S3_ACCESS_KEY` / `SOTUN_FILES_S3_SECRET_KEY` | | credentials |
//! | `SOTUN_FILES_S3_PREFIX` | | optional key prefix inside the bucket |

use std::path::{Path, PathBuf};

use sotun_types::{Error, Result};

pub const DEFAULT_MAX_BYTES: usize = 10 * 1024 * 1024;
/// Limit for `audio/*` and `video/*`.
pub const DEFAULT_MAX_MEDIA_BYTES: usize = 200 * 1024 * 1024;

pub const DEFAULT_ALLOWED: &str = "image/png,image/jpeg,image/gif,image/webp,application/pdf,text/plain,text/csv,application/json,application/zip,application/vnd.openxmlformats-officedocument.wordprocessingml.document,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,application/vnd.openxmlformats-officedocument.presentationml.presentation,audio/mpeg,audio/wav,audio/ogg,audio/mp4,audio/webm,video/mp4,video/webm";

#[derive(Clone)]
pub struct S3Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub prefix: String,
}

// credentials must never reach a log line: a config is printed with `{:?}` in places
impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key", &"<redacted>")
            .field("secret_key", &"<redacted>")
            .field("prefix", &self.prefix)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub enum Backend {
    Local(PathBuf),
    S3(S3Config),
}

#[derive(Debug, Clone)]
pub struct FilesConfig {
    pub backend: Backend,
    pub max_bytes: usize,
    pub max_media_bytes: usize,
    pub allowed: Vec<String>,
}

impl FilesConfig {
    /// Read the process environment; `data_dir` is `SOTUN_DATA_DIR`.
    pub fn from_env(data_dir: &Path) -> Result<Self> {
        Self::from_lookup(data_dir, |k| std::env::var(k).ok())
    }

    pub fn from_lookup(data_dir: &Path, get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let size =
            |k: &str, default: usize| match get(k) {
                None => Ok(default),
                Some(v) => v.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    Error::internal().detail(format!("{k} must be a positive integer"))
                }),
            };
        let max_bytes = size("SOTUN_FILES_MAX_BYTES", DEFAULT_MAX_BYTES)?;
        let max_media_bytes = size("SOTUN_FILES_MAX_MEDIA_BYTES", DEFAULT_MAX_MEDIA_BYTES)?;
        let allowed = get("SOTUN_FILES_ALLOWED_TYPES")
            .unwrap_or_else(|| DEFAULT_ALLOWED.to_string())
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let backend = match get("SOTUN_FILES_BACKEND").as_deref().unwrap_or("local") {
            "local" => Backend::Local(
                get("SOTUN_FILES_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| data_dir.join("files")),
            ),
            "s3" => {
                let need = |k: &str| {
                    get(k).ok_or_else(|| {
                        Error::internal()
                            .detail(format!("{k} is required for the s3 files backend"))
                    })
                };
                Backend::S3(S3Config {
                    endpoint: need("SOTUN_FILES_S3_ENDPOINT")?
                        .trim_end_matches('/')
                        .to_string(),
                    bucket: need("SOTUN_FILES_S3_BUCKET")?,
                    region: get("SOTUN_FILES_S3_REGION").unwrap_or_else(|| "us-east-1".into()),
                    access_key: need("SOTUN_FILES_S3_ACCESS_KEY")?,
                    secret_key: need("SOTUN_FILES_S3_SECRET_KEY")?,
                    prefix: get("SOTUN_FILES_S3_PREFIX")
                        .map(|p| format!("{}/", p.trim_matches('/')))
                        .unwrap_or_default(),
                })
            }
            other => {
                return Err(Error::internal().detail(format!(
                    "SOTUN_FILES_BACKEND must be `local` or `s3`, got `{other}`"
                )));
            }
        };
        Ok(Self {
            backend,
            max_bytes,
            max_media_bytes,
            allowed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn defaults_are_local_and_bounded() {
        let c = FilesConfig::from_lookup(Path::new("/data"), lookup(&[])).unwrap();
        assert!(matches!(&c.backend, Backend::Local(p) if p == Path::new("/data/files")));
        assert_eq!(c.max_bytes, DEFAULT_MAX_BYTES);
        assert!(c.allowed.iter().any(|t| t == "application/pdf"));
        assert!(
            !c.allowed
                .iter()
                .any(|t| t.contains("html") || t.contains("svg"))
        );
    }

    #[test]
    fn s3_needs_its_keys() {
        let e = FilesConfig::from_lookup(Path::new("/d"), lookup(&[("SOTUN_FILES_BACKEND", "s3")]))
            .unwrap_err();
        assert!(format!("{e:?}").contains("SOTUN_FILES_S3_ENDPOINT"));
        let c = FilesConfig::from_lookup(
            Path::new("/d"),
            lookup(&[
                ("SOTUN_FILES_BACKEND", "s3"),
                ("SOTUN_FILES_S3_ENDPOINT", "http://minio:9000/"),
                ("SOTUN_FILES_S3_BUCKET", "b"),
                ("SOTUN_FILES_S3_ACCESS_KEY", "a"),
                ("SOTUN_FILES_S3_SECRET_KEY", "s"),
                ("SOTUN_FILES_S3_PREFIX", "/x/"),
            ]),
        )
        .unwrap();
        let Backend::S3(s) = c.backend else { panic!() };
        assert_eq!(s.endpoint, "http://minio:9000");
        assert_eq!(s.prefix, "x/");
        assert_eq!(s.region, "us-east-1");
    }

    #[test]
    fn debug_output_hides_credentials() {
        let c = FilesConfig::from_lookup(
            Path::new("/d"),
            lookup(&[
                ("SOTUN_FILES_BACKEND", "s3"),
                ("SOTUN_FILES_S3_ENDPOINT", "http://minio:9000"),
                ("SOTUN_FILES_S3_BUCKET", "b"),
                ("SOTUN_FILES_S3_ACCESS_KEY", "AKIAEXAMPLEKEY"),
                ("SOTUN_FILES_S3_SECRET_KEY", "topsecretvalue"),
            ]),
        )
        .unwrap();
        let shown = format!("{c:?}");
        assert!(!shown.contains("topsecretvalue"), "{shown}");
        assert!(!shown.contains("AKIAEXAMPLEKEY"), "{shown}");
        assert!(shown.contains("minio"));
    }

    #[test]
    fn bad_values_are_rejected() {
        assert!(
            FilesConfig::from_lookup(Path::new("/d"), lookup(&[("SOTUN_FILES_MAX_BYTES", "0")]))
                .is_err()
        );
        assert!(
            FilesConfig::from_lookup(Path::new("/d"), lookup(&[("SOTUN_FILES_BACKEND", "ftp")]))
                .is_err()
        );
    }
}

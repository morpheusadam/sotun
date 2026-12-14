//! Sign-up policy (D-SIGNUP-POLICY, DP App G10): restrict `POST /api/v1/auth/signup` per
//! deployment without a reverse proxy.
//! - `SOTUN_SIGNUP=open` (default) | `closed` (every sign-up refused, 403 `signup.closed`).
//! - `SOTUN_SIGNUP_DOMAINS=a.com,b.org` (optional): only these e-mail domains may sign up
//!   (403 `signup.domain_not_allowed`). Ignored when sign-up is closed anyway.
//!
//! Read once per process. Existing users can always log in.

use sotun_types::Error;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignupPolicy {
    pub open: bool,
    pub domains: Vec<String>,
}

impl SignupPolicy {
    pub fn parse(mode: Option<&str>, domains: Option<&str>) -> Self {
        let open = !matches!(
            mode.map(|m| m.trim().to_ascii_lowercase()).as_deref(),
            Some("closed" | "off" | "false" | "0")
        );
        let domains = domains
            .unwrap_or("")
            .split(',')
            .map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        Self { open, domains }
    }

    pub fn from_env() -> &'static Self {
        static P: OnceLock<SignupPolicy> = OnceLock::new();
        P.get_or_init(|| {
            Self::parse(
                std::env::var("SOTUN_SIGNUP").ok().as_deref(),
                std::env::var("SOTUN_SIGNUP_DOMAINS").ok().as_deref(),
            )
        })
    }

    pub fn check(&self, email: &str) -> Result<(), Error> {
        if !self.open {
            return Err(Error::forbidden("signup.closed"));
        }
        if self.domains.is_empty() {
            return Ok(());
        }
        let domain = email
            .rsplit_once('@')
            .map(|(_, d)| d.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if self.domains.contains(&domain) {
            Ok(())
        } else {
            Err(Error::forbidden("signup.domain_not_allowed"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_open_for_everyone() {
        let p = SignupPolicy::parse(None, None);
        assert!(p.check("a@x.com").is_ok());
    }

    #[test]
    fn closed_refuses_everyone() {
        let p = SignupPolicy::parse(Some("Closed"), Some("x.com"));
        assert_eq!(p.check("a@x.com").unwrap_err().code, "signup.closed");
    }

    #[test]
    fn domain_allowlist_is_case_insensitive_and_exact() {
        let p = SignupPolicy::parse(Some("open"), Some(" @Corp.com , b.org"));
        assert!(p.check("Ann@CORP.com").is_ok());
        assert!(p.check("x@b.org").is_ok());
        assert_eq!(
            p.check("x@evilcorp.com").unwrap_err().code,
            "signup.domain_not_allowed"
        );
        assert!(p.check("nodomain").is_err());
    }
}

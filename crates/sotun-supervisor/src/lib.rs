//! # sotun-supervisor
//!
//! Runtime modules of the kernel: manifest validation ([`manifest`]) and the loader ([`Loader`]),
//! the `insmod`/`rmmod`/reload of Sotun. Start order, health and restarts arrive in K3.

mod loader;
pub mod manifest;

pub use loader::{Loader, ModuleInfo};

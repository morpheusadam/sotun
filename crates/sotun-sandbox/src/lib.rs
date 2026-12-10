//! # sotun-sandbox
//!
//! The isolation tiers behind [`sotun_kernel::traits::Sandbox`]. The process tier is NOT confined
//! yet (own process, cleared environment): bubblewrap and cgroups arrive in K4/K5.

mod process;
#[cfg(feature = "wasm")]
mod wasm;

pub use process::ProcessSandbox;
#[cfg(feature = "wasm")]
pub use wasm::WasmSandbox;

use sotun_kernel::Error;
use sotun_kernel::module::Signal;

fn down(detail: impl Into<String>) -> Error {
    let mut e = Error::new(503, "kernel.module_down").detail(detail);
    e.retry_after_secs = Some(1);
    e
}

fn spawn_failed(detail: impl Into<String>) -> Error {
    Error::new(500, "kernel.spawn_failed").detail(detail)
}

fn unsupported(signal: Signal) -> Error {
    Error::new(400, "kernel.signal_unsupported")
        .detail(format!("{signal:?} is not supported by this tier"))
}

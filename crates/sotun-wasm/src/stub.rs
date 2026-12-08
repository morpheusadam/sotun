//! Stand-in when the crate is built without the `runtime` feature: same API, no wasmtime.

use crate::{Backend, Error, Failure, HookInput, HookOutput, Limits};

const UNAVAILABLE: &str = "sotun-wasm was built without the `runtime` feature";

/// Never constructed: [`Runtime::new`] always fails without the `runtime` feature.
#[derive(Clone)]
pub struct Runtime {
    backend: Backend,
    _never: std::convert::Infallible,
}

impl Runtime {
    pub fn new(_backend: Backend) -> Result<Self, Error> {
        Err(Error::Setup(UNAVAILABLE.to_string()))
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub fn compile(&self, _bytes: &[u8], _entries: &[&str]) -> Result<Plugin, Error> {
        Err(Error::Setup(UNAVAILABLE.to_string()))
    }
}

/// Never constructed without the `runtime` feature.
pub struct Plugin {
    _never: std::convert::Infallible,
}

impl Plugin {
    pub async fn call(
        &self,
        _entry: &str,
        _limits: &Limits,
        _input: HookInput,
    ) -> Result<HookOutput, Failure> {
        Err(Failure::Trap(UNAVAILABLE.to_string()))
    }
}

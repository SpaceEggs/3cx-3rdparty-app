#![forbid(unsafe_code)]
//! One owner per process and per data directory. Only the seven UI methods
//! in the shell blueprint cross the NSH boundary.
pub mod module;
mod vault;
pub use module::{LiveTransportConfig, ModuleError, NativeServices, SoftphoneDesktopRuntime};
pub use net_runtime::parse_server_pin;
pub use vault::MemorySystemVault;
#[cfg(debug_assertions)]
pub use vault::TestFileVault;

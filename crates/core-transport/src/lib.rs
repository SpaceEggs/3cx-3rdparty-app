#![forbid(unsafe_code)]
//! Socket-independent tunnel protocol and per-account connection scheduling.
pub mod adapter;
pub mod framing;
mod md5;
pub use md5::hex as md5_hex;
pub mod reconnect;
pub mod sbc;
mod tables;

#[cfg(test)]
mod tests;

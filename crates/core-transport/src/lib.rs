#![forbid(unsafe_code)]
//! Socket-independent tunnel protocol and per-account connection scheduling.
pub mod adapter;
pub mod framing;
mod md5;
pub mod reconnect;
pub mod sbc;
mod tables;

#[cfg(test)]
mod tests;

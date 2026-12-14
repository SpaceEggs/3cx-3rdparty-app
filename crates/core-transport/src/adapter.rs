use crate::{
    framing::Frame,
    sbc::{Error, SbcConfig, Session},
};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Research,
    Release,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    SbcReference,
    Unverified,
}
#[derive(Debug, PartialEq, Eq)]
pub struct UnverifiedPath;

#[derive(Debug)]
pub struct AppTunnelAdapter;
impl AppTunnelAdapter {
    pub const EVIDENCE: Evidence = Evidence::Unverified;
    /// Research may inspect the path. There is deliberately no SBC fallback.
    pub fn check(policy: Policy) -> Result<Evidence, UnverifiedPath> {
        match policy {
            Policy::Release => Err(UnverifiedPath),
            Policy::Research => Ok(Self::EVIDENCE),
        }
    }
}

/// Requires independent SBC provisioning. No extension identity is accepted.
#[derive(Debug)]
pub struct SbcReferenceAdapter(SbcConfig);
impl SbcReferenceAdapter {
    pub const EVIDENCE: Evidence = Evidence::SbcReference;
    pub fn new(config: SbcConfig) -> Self {
        Self(config)
    }
    pub fn endpoint(&self) -> (&str, u16) {
        (&self.0.tunnel_addr, self.0.tunnel_port)
    }
    pub fn start(
        &mut self,
        ip: Ipv4Addr,
        build: [u8; 8],
    ) -> Result<(Session<'_>, [Frame; 2]), Error> {
        Session::start(&self.0, ip, build)
    }
}

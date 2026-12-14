use crate::{
    framing::Frame,
    sbc::{AppTunnelConfig, Error, SbcConfig, Session},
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
    AppTunnelVerified,
}
#[derive(Debug, PartialEq, Eq)]
pub struct UnverifiedPath;

#[derive(Debug)]
pub struct AppTunnelAdapter(AppTunnelConfig);
impl AppTunnelAdapter {
    pub const EVIDENCE: Evidence = Evidence::AppTunnelVerified;
    pub fn check(_: Policy) -> Result<Evidence, UnverifiedPath> {
        Ok(Self::EVIDENCE)
    }
    pub fn new(config: AppTunnelConfig) -> Self {
        Self(config)
    }
    pub fn endpoint(&self) -> (&str, u16) {
        (&self.0.tunnel_addr, self.0.tunnel_port)
    }
    pub fn start(&mut self, ip: Ipv4Addr) -> Result<(Session<'_>, [Frame; 2]), Error> {
        Session::start_app(&self.0, ip)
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

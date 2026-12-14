//! Nonblocking connected media sockets. The caller schedules one send and one
//! playout per 20 ms, draining received packets before playout. A shared
//! tunnel host can instead dispatch RTP0 via AudioEngine::on_rx_datagram.
use crate::{AudioEngine, AudioIo, Error, Result};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
};

pub trait ConnectedDatagram {
    fn send(&self, data: &[u8]) -> io::Result<usize>;
    fn recv(&self, data: &mut [u8]) -> io::Result<usize>;
    fn set_nonblocking(&self) -> io::Result<()>;
}
impl ConnectedDatagram for UdpSocket {
    fn send(&self, data: &[u8]) -> io::Result<usize> {
        UdpSocket::send(self, data)
    }
    fn recv(&self, data: &mut [u8]) -> io::Result<usize> {
        UdpSocket::recv(self, data)
    }
    fn set_nonblocking(&self) -> io::Result<()> {
        self.peer_addr()?;
        UdpSocket::set_nonblocking(self, true)
    }
}

pub struct UdpMediaPump<S = UdpSocket> {
    socket: S,
    buf: Box<[u8]>,
}
impl UdpMediaPump {
    pub fn bind(local: SocketAddr, peer: SocketAddr) -> Result<Self> {
        let socket = UdpSocket::bind(local)?;
        socket.connect(peer)?;
        Self::from_connected(socket)
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }
}
impl<S: ConnectedDatagram> UdpMediaPump<S> {
    pub fn from_connected(socket: S) -> Result<Self> {
        socket.set_nonblocking()?;
        Ok(Self {
            socket,
            buf: vec![0; 65536].into_boxed_slice(),
        })
    }
    pub fn tick_tx(&self, engine: &mut AudioEngine<impl AudioIo>, now_ms: u64) -> Result<()> {
        let data = engine.tick_tx(now_ms)?;
        if self.socket.send(&data)? != data.len() {
            return Err(Error::Socket(io::ErrorKind::WriteZero));
        }
        Ok(())
    }
    /// Bound work per tick. Malformed or foreign packets cannot stop playout.
    pub fn tick_rx(
        &mut self,
        engine: &mut AudioEngine<impl AudioIo>,
        now_ms: u64,
        mut digit: impl FnMut(char),
    ) -> Result<()> {
        for _ in 0..64 {
            let n = match self.socket.recv(&mut self.buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            };
            match engine.on_rx_datagram(&self.buf[..n], now_ms) {
                Ok(Some(d)) => digit(d),
                Err(Error::TunnelPing) if &self.buf[..n] == b"PING" => {
                    self.socket.send(b"PONG")?;
                }
                Err(Error::EncryptionRequired) => return Err(Error::EncryptionRequired),
                _ => {}
            }
        }
        engine.tick_rx(now_ms)
    }
}

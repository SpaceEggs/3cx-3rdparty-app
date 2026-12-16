//! Wake a socket owner after enqueueing a command. Bytes carry no user data.
//! A full nonblocking pipe already guarantees a wake; the channel owns the commands.
use nix::poll::{poll, PollFd, PollFlags};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    time::Duration,
};

pub struct Wake(UnixStream);
pub struct Waiter(UnixStream);

pub fn pair() -> io::Result<(Wake, Waiter)> {
    let (writer, reader) = UnixStream::pair()?;
    writer.set_nonblocking(true)?;
    reader.set_nonblocking(true)?;
    Ok((Wake(writer), Waiter(reader)))
}

impl Wake {
    pub fn notify(&self) {
        while let Err(e) = (&self.0).write(&[1]) {
            if e.kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

impl Waiter {
    /// True if TLS may be read. Otherwise return to the command/timer loop.
    pub(crate) fn readable(
        &self,
        tcp: BorrowedFd<'_>,
        udp: Option<BorrowedFd<'_>>,
        timeout: Duration,
    ) -> io::Result<bool> {
        let read = PollFlags::POLLIN;
        let mut fds = [
            PollFd::new(tcp, read),
            PollFd::new(self.0.as_fd(), read),
            PollFd::new(udp.unwrap_or(tcp), read),
        ];
        let count = if udp.is_some() { 3 } else { 2 };
        let ms = timeout.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
        match poll(
            &mut fds[..count],
            nix::poll::PollTimeout::try_from(ms).unwrap(),
        ) {
            Err(nix::errno::Errno::EINTR) => return Ok(false),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        if fds[1].any().unwrap_or(true) {
            let _ = (&self.0).read(&mut [0; 256])?;
            return Ok(false);
        }
        Ok(fds[0].any().unwrap_or(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn wake_commands_udp_and_tls_without_periodic_reads() {
        let (wake, waiter) = pair().unwrap();
        let (mut peer, socket) = UnixStream::pair().unwrap();
        let (sender, udp) = UnixDatagram::pair().unwrap();
        let wait = || {
            waiter
                .readable(socket.as_fd(), Some(udp.as_fd()), Duration::from_secs(2))
                .unwrap()
        };
        let start = std::time::Instant::now();
        wake.notify();
        assert!(!wait());
        sender.send(&[1]).unwrap();
        assert!(!wait());
        udp.recv(&mut [0]).unwrap();
        peer.write_all(&[1]).unwrap();
        assert!(wait());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}

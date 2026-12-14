#![forbid(unsafe_code)]
use audio_engine::{
    dtmf::{DtmfSender, TelephoneEvent},
    resample::Format,
    rtp::{MediaTransportFraming, RtpPacket},
    udp::ConnectedDatagram,
    AudioEngine, AudioIo, Error, LoopbackAudioIo, UdpMediaPump,
};
use core_media::{
    AudioStatus::*,
    Encapsulation::{self, *},
    Negotiated, Negotiator, Protection, Route, SdesKey,
};
use core_model::Platform;
use std::net::UdpSocket;

fn negotiate(mode: Encapsulation, pt: Option<u8>) -> Negotiated {
    let negotiator =
        Negotiator::new(&[], Default::default(), pt, Protection::AllowPlainRtp, mode).unwrap();
    let codec = if mode == Direct { 8 } else { 0 };
    let mut offer = format!("m=audio 4000 RTP/AVP {codec}");
    if let Some(pt) = pt {
        offer.push_str(&format!(" {pt}\r\na=rtpmap:{pt} telephone-event/8000\r\n"));
    }
    negotiator
        .answer(&offer, "127.0.0.1:5000".parse().unwrap(), None)
        .unwrap()
        .0
}
type Engine = AudioEngine<LoopbackAudioIo>;
fn engine(mode: Encapsulation, format: Format) -> Engine {
    AudioEngine::new(
        Platform::MacOs,
        negotiate(mode, Some(117)),
        LoopbackAudioIo::new(format).unwrap(),
    )
    .unwrap()
}
fn tone(engine: &mut Engine) {
    let Format { channels, rate } = engine.io().format();
    let input = engine.io_mut().input_mut();
    for (i, samples) in input.chunks_exact_mut(channels).enumerate() {
        samples
            .fill((12000. * (std::f64::consts::TAU * 1000. * i as f64 / rate as f64).sin()) as i16);
    }
}

struct Endpoint<S> {
    pump: UdpMediaPump<S>,
    engine: Engine,
    digits: Vec<char>,
}
impl<S: ConnectedDatagram> Endpoint<S> {
    fn receive(&mut self, ms: u64) {
        self.pump
            .tick_rx(&mut self.engine, ms, |digit| self.digits.push(digit))
            .unwrap();
    }
    fn send(&mut self, ms: u64) {
        self.pump.tick_tx(&mut self.engine, ms).unwrap();
    }
}
fn exercise<S: ConnectedDatagram>(
    mode: Encapsulation,
    left: UdpMediaPump<S>,
    right: UdpMediaPump<S>,
) {
    let mut a = Endpoint {
        pump: left,
        engine: engine(
            mode,
            Format {
                rate: 48000,
                channels: 2,
            },
        ),
        digits: vec![],
    };
    let mut b = Endpoint {
        pump: right,
        engine: engine(
            mode,
            Format {
                rate: 44100,
                channels: 2,
            },
        ),
        digits: vec![],
    };
    assert_eq!(a.engine.snapshot(0).rx.status, NoPackets);
    for tick in 0..36 {
        let ms = tick * 20;
        match tick {
            3 => {
                tone(&mut a.engine);
                tone(&mut b.engine);
            }
            6 => a.engine.set_local_mute(true),
            9 => a.engine.set_local_mute(false),
            16 => {
                a.engine.queue_dtmf('#').unwrap();
                b.engine.queue_dtmf('D').unwrap();
            }
            26 => a.engine.set_remote_hold(true),
            30 => a.engine.set_remote_hold(false),
            _ => {}
        }
        if tick == 12 {
            // Advance the sender clock, but lose one complete datagram on the path.
            let _lost = a.engine.tick_tx(ms).unwrap();
        } else {
            a.send(ms);
        }
        b.send(ms);
        a.receive(ms);
        b.receive(ms);
        let x = a.engine.snapshot(ms);
        let y = b.engine.snapshot(ms);
        match tick {
            2 => {
                assert_eq!(x.tx.status, Silence);
                assert_eq!(y.rx.status, Silence);
            }
            5 | 11 | 35 => {
                for direction in [x.tx, x.rx, y.tx, y.rx] {
                    assert_eq!(direction.status, Audible);
                    assert!(direction.levels.rms > 7000.);
                }
                for endpoint in [&a, &b] {
                    let out = endpoint.engine.io().output();
                    assert!(out.iter().any(|v| v.unsigned_abs() > 8000));
                    assert!(out.chunks_exact(2).all(|c| c[0] == c[1]));
                }
            }
            8 => {
                assert_eq!(x.tx.status, LocalMuted);
                assert_eq!(x.rx.status, Audible);
                assert_eq!(y.rx.status, Silence);
                assert!(b.engine.io().output().iter().all(|v| v.unsigned_abs() <= 8));
            }
            13 => {
                assert_eq!(y.rx.packets, 12);
                assert!(b
                    .engine
                    .io()
                    .output()
                    .iter()
                    .any(|v| v.unsigned_abs() > 500));
            }
            15 => {
                assert_eq!(y.rx.lost, 1);
                assert_eq!(y.rx.status, Audible);
            }
            25 => {
                assert_eq!(a.digits, ['D']);
                assert_eq!(b.digits, ['#']);
                assert_eq!((x.rx.lost, y.rx.lost), (0, 1));
            }
            28 => {
                assert_eq!(x.rx.status, RemoteHeld);
                assert_eq!(x.tx.status, RemoteHeld);
                assert_eq!(y.rx.status, Silence);
                assert!(a.engine.io().output().iter().all(|&x| x == 0));
                assert_eq!(a.engine.queue_dtmf('A'), Err(Error::DtmfDisabled));
            }
            _ => {}
        }
    }
    let count = b.engine.snapshot(700).rx.packets;
    for tick in 36..=90 {
        b.receive(tick * 20);
    }
    let idle = b.engine.snapshot(1800);
    assert_eq!(idle.rx.status, NoPackets);
    assert_eq!(idle.rx.packets, count + 1);
    assert_eq!(idle.rx.lost, 1);
    assert!(b.engine.io().output().iter().all(|&x| x == 0));
}

#[cfg(unix)]
struct Local(std::os::unix::net::UnixDatagram);
#[cfg(unix)]
impl ConnectedDatagram for Local {
    fn send(&self, d: &[u8]) -> std::io::Result<usize> {
        self.0.send(d)
    }
    fn recv(&self, d: &mut [u8]) -> std::io::Result<usize> {
        self.0.recv(d)
    }
    fn set_nonblocking(&self) -> std::io::Result<()> {
        self.0.set_nonblocking(true)
    }
}
fn duplex(mode: Encapsulation) {
    let local = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
    match UdpSocket::bind(local) {
        Ok(right) => {
            let left = UdpMediaPump::bind(local, right.local_addr().unwrap()).unwrap();
            right.connect(left.local_addr().unwrap()).unwrap();
            exercise(mode, left, UdpMediaPump::from_connected(right).unwrap());
        }
        // Keep the entire duplex test running on restricted build hosts.
        #[cfg(unix)]
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let (a, b) = std::os::unix::net::UnixDatagram::pair().unwrap();
            exercise(
                mode,
                UdpMediaPump::from_connected(Local(a)).unwrap(),
                UdpMediaPump::from_connected(Local(b)).unwrap(),
            );
        }
        Err(e) => panic!("localhost UDP bind failed: {e}"),
    }
}
#[test]
fn localhost_pcma() {
    duplex(Direct)
}
#[test]
fn localhost_tunnel_pcmu() {
    duplex(Tunnel)
}

#[test]
fn event_wire_clock_and_redundant_end() {
    for pt in [101, 117] {
        let mut a = AudioEngine::new(
            Platform::Ios,
            negotiate(Direct, Some(pt)),
            LoopbackAudioIo::new(Format::MONO_8K).unwrap(),
        )
        .unwrap();
        assert_eq!(a.queue_dtmf('d'), Err(Error::InvalidDigit));
        for digit in "0123456789*#ABCD".chars() {
            a.queue_dtmf(digit).unwrap();
        }
        let mut clock = None;
        let mut seq = None;
        for i in 0..112u32 {
            let d = a.tick_tx(u64::from(i) * 20).unwrap();
            let r = RtpPacket::parse(&d).unwrap();
            let start = *clock.get_or_insert(r.timestamp);
            let first = *seq.get_or_insert(r.seq);
            assert_eq!(r.seq, first.wrapping_add(i as u16));
            assert_eq!(r.payload_type, pt);
            assert_eq!(r.timestamp, start.wrapping_add(i / 7 * 7 * 160));
            assert_eq!(r.marker, i % 7 == 0);
            let event = TelephoneEvent::parse(r.payload).unwrap();
            assert_eq!(event.code, (i / 7) as u8);
            assert_eq!(event.duration, ((i % 7 + 1).min(5) * 160) as u16);
            assert_eq!(event.volume, 10);
            assert_eq!(event.end, i % 7 >= 4);
        }
        let d = a.tick_tx(2240).unwrap();
        let r = RtpPacket::parse(&d).unwrap();
        assert_eq!(r.timestamp, clock.unwrap().wrapping_add(112 * 160));
        assert_eq!(r.payload_type, 8);
    }
}
#[test]
fn disabled_events_and_secure_sessions_fail_closed() {
    let mut sender = DtmfSender::new(&negotiate(Direct, None));
    assert_eq!(sender.queue('1'), Err(Error::DtmfDisabled));
    assert!(sender.tick(0).is_none());
    let io = || LoopbackAudioIo::new(Format::MONO_8K).unwrap();
    let mut n = negotiate(Tunnel, None);
    n.receive_key = Some(SdesKey::from_base64(&"A".repeat(40)).unwrap());
    assert!(matches!(
        AudioEngine::new(Platform::MacOs, n, io()),
        Err(Error::EncryptionRequired)
    ));
    assert!(matches!(
        AudioEngine::with_framing(
            Platform::MacOs,
            negotiate(Tunnel, None),
            io(),
            MediaTransportFraming::TunnelSrtp
        ),
        Err(Error::EncryptionRequired)
    ));
}
#[test]
fn route_fallback_unavailable_and_redaction() {
    for (platform, fallback) in [
        (Platform::Android, Route::Earpiece),
        (Platform::Windows, Route::Default),
    ] {
        let mut a = AudioEngine::new(
            platform,
            negotiate(Direct, None),
            LoopbackAudioIo::new(Format::MONO_8K).unwrap(),
        )
        .unwrap();
        a.select_route(Route::DesktopDevice("private-device".into()))
            .unwrap();
        assert!(!format!("{:?}", a.snapshot(0)).contains("private-device"));
        assert_eq!(a.devices().input(), a.devices().output());
        assert_eq!(
            a.headset_unplugged().unwrap().is_some(),
            fallback == Route::Default
        );
        assert_eq!(a.devices().output(), &fallback);
        a.io_mut().set_available(false);
        a.tick_tx(20).unwrap();
        a.tick_rx(20).unwrap();
        let s = a.snapshot(20);
        assert_eq!(
            (s.tx.status, s.rx.status),
            (DeviceUnavailable, DeviceUnavailable)
        );
    }
}

#[test]
fn rejects_foreign_and_malformed_media_without_advancing_playout() {
    let mut a = engine(Tunnel, Format::MONO_8K);
    let mut b = engine(Tunnel, Format::MONO_8K);
    let first = a.tick_tx(0).unwrap();
    assert_eq!(
        b.on_rx_datagram(&first[..first.len() - 1], 0),
        Err(Error::InvalidPayload)
    );
    assert_eq!(b.on_rx_datagram(&first[4..], 0), Err(Error::WrongFraming));
    assert_eq!(b.on_rx_datagram(b"SRTP", 0), Err(Error::EncryptionRequired));
    assert_eq!(b.on_rx_datagram(&first, 0), Ok(None));
    let mut other = first.to_vec();
    other[12] ^= 1;
    assert_eq!(b.on_rx_datagram(&other, 0), Err(Error::WrongSource));
    let mut wrong_pt = first.to_vec();
    wrong_pt[5] = 12;
    assert_eq!(b.on_rx_datagram(&wrong_pt, 0), Err(Error::InvalidPayload));
    b.on_rx_datagram(&first, 1).unwrap();
    b.tick_rx(0).unwrap();
    b.tick_rx(20).unwrap();
    let snapshot = b.snapshot(20);
    assert_eq!(snapshot.rx.packets, 1);
    assert_eq!(snapshot.buffer.duplicates, 1);
    assert_eq!(snapshot.rx.status, Silence);
}
#[test]
fn reacquires_after_idle_without_phantom_loss() {
    let mut a = engine(Direct, Format::MONO_8K);
    let mut b = engine(Direct, Format::MONO_8K);
    tone(&mut a);
    for tick in 0..65 {
        let t = tick * 20;
        if !(2..62).contains(&tick) {
            b.on_rx_datagram(&a.tick_tx(t).unwrap(), t).unwrap();
        }
        b.tick_rx(t).unwrap();
        if tick == 61 {
            let s = b.snapshot(t);
            assert_eq!(s.rx.status, NoPackets);
            assert_eq!(s.rx.packets, 2);
            assert!(b.io().output().iter().all(|&x| x == 0));
        }
    }
    let s = b.snapshot(1280);
    assert_eq!(s.rx.status, Audible);
    assert_eq!(s.rx.lost, 0);
    assert_eq!(s.rx.packets, 4);
}

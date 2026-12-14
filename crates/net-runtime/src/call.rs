use crate::{
    call_control::{sdp_with_direction, Dialog, IncomingAction, IncomingPlan, SdpDirection},
    Control, Datagram, Error, Event, Result, Tunnel, LIMIT,
};
use audio_engine::{resample::Format, AudioEngine, AudioIo, LoopbackAudioIo};
use core_account::StagedImport;
use core_media::{
    AudioStatus, Codec, Encapsulation, LocalMediaCapabilities, Negotiator, Protection, Route,
};
use core_model::Platform;
use core_sip::{Credentials, Message};
use core_transport::{
    framing::Tag,
    sbc::{unwrap_tunnel_rtp0, wrap_tunnel_rtp0, Phase},
};
use std::{
    collections::VecDeque,
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use zeroize::Zeroizing;

#[derive(Debug, Clone)]
pub struct CallPlan {
    pub target: String,
    pub duration: Duration,
    pub dtmf: Option<String>,
    pub live_audio: bool,
    pub hold_after: Option<Duration>,
    pub hold_duration: Duration,
}

pub(super) enum CallIo {
    Loopback(LoopbackAudioIo),
    #[cfg(feature = "device-audio")]
    Hardware(audio_engine::CpalAudioIo),
}
impl AudioIo for CallIo {
    fn format(&self) -> Format {
        match self {
            Self::Loopback(io) => io.format(),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.format(),
        }
    }
    fn available(&self) -> bool {
        match self {
            Self::Loopback(io) => io.available(),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.available(),
        }
    }
    fn discard_capture(&mut self) {
        match self {
            Self::Loopback(io) => io.discard_capture(),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.discard_capture(),
        }
    }
    fn capture(&mut self, block: &mut [i16]) -> audio_engine::Result<()> {
        match self {
            Self::Loopback(io) => io.capture(block),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.capture(block),
        }
    }
    fn playout(&mut self, block: &[i16]) -> audio_engine::Result<()> {
        match self {
            Self::Loopback(io) => io.playout(block),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.playout(block),
        }
    }
    fn select_route(&mut self, route: &Route) -> audio_engine::Result<()> {
        match self {
            Self::Loopback(io) => io.select_route(route),
            #[cfg(feature = "device-audio")]
            Self::Hardware(io) => io.select_route(route),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CallSummary {
    pub codec: Codec,
    pub tx_packets: u64,
    pub rx_packets: u64,
    pub rx_lost: u64,
    pub rx_jitter_ms: u32,
    pub rx_audible_frames: u64,
    pub rx_status: AudioStatus,
    pub dtmf_sent: usize,
    pub hold_cycles: u32,
}

pub(super) fn rand_hex() -> Result<String> {
    getrandom::u64()
        .map(|n| format!("{n:016x}"))
        .map_err(|_| Error::Control)
}

pub(super) fn parse_sdp_media_endpoint(sdp: &str) -> Option<SocketAddrV4> {
    let mut ip: Option<Ipv4Addr> = None;
    let mut port: Option<u16> = None;
    for line in sdp.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("c=IN IP4 ") {
            let addr = rest.split('/').next()?;
            ip = addr.parse().ok();
        } else if let Some(rest) = line.strip_prefix("m=audio ") {
            port = rest.split_whitespace().next()?.parse().ok();
        }
    }
    Some(SocketAddrV4::new(ip?, port?))
}

pub(super) fn parse_contact_uri(msg: &Message) -> Option<String> {
    let contact = msg.get("Contact")?;
    if let Some((_, rest)) = contact.split_once('<') {
        let (uri, _) = rest.split_once('>')?;
        Some(uri.trim().to_owned())
    } else {
        Some(contact.split(';').next()?.trim().to_owned())
    }
}

fn build_tone_block() -> Vec<i16> {
    // Low-level 400 Hz test tone (160 samples @ 8 kHz = 20 ms) for live uplink verification.
    (0..audio_engine::SAMPLES)
        .map(|i| {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 400.0 / 8000.0;
            (phase.sin() * 2400.0) as i16
        })
        .collect()
}

pub(super) fn valid_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 64
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"*#+.-_".contains(&b))
}

impl<F: FnMut(Event), C: Control, U: Datagram> Tunnel<'_, F, C, U> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_call(
        &mut self,
        account: &StagedImport,
        domain: &str,
        sip_port: u16,
        local_ip: Ipv4Addr,
        creds: &Credentials,
        plan: &CallPlan,
        stop: &AtomicBool,
        buf: &mut Zeroizing<Vec<u8>>,
        queue: &mut VecDeque<core_transport::framing::Frame>,
    ) -> Result<CallSummary> {
        if !valid_target(&plan.target) {
            return Err(Error::Sip);
        }
        let media_port: u16 = 40002;
        let negotiator = Negotiator::from_settings(
            account.settings(),
            false,
            LocalMediaCapabilities::default(),
            Protection::AllowPlainRtp,
        )
        .map_err(|_| Error::Sip)?;
        let offer_sdp = negotiator
            .offer(SocketAddr::new(local_ip.into(), media_port), None)
            .map_err(|_| Error::Sip)?;

        let ext = &account.preview().extension;
        let target_uri = format!("sip:{}@{domain}:{sip_port}", plan.target);
        let from_aor = format!("<sip:{ext}@{domain}:{sip_port}>");
        let to_aor = format!("<{target_uri}>");
        let contact = format!("<sip:{ext}@{local_ip}:{sip_port}>");
        let call_id = format!("call-{}@localhost", rand_hex()?);
        let from_tag = rand_hex()?;

        let mut cseq: u32 = 1;
        let mut branch = format!("z9hG4bK-{}", rand_hex()?);
        let build_invite =
            |seq: u32, br: &str, auth: Option<(&'static str, String)>| -> Result<Message> {
                let mut m = Message::request("INVITE", &target_uri)?
                    .header(
                        "Via",
                        format!("SIP/2.0/UDP {local_ip}:{sip_port};branch={br};rport"),
                    )?
                    .header("Max-Forwards", "70")?
                    .header("From", format!("{from_aor};tag={from_tag}"))?
                    .header("To", &to_aor)?
                    .header("Call-ID", &call_id)?
                    .header("CSeq", format!("{seq} INVITE"))?
                    .header("Contact", &contact)?
                    .header(
                        "Allow",
                        "INVITE, ACK, CANCEL, OPTIONS, BYE, REFER, NOTIFY, INFO, UPDATE",
                    )?
                    .header("User-Agent", "CoreSIP/1")?
                    .with_body("application/sdp", offer_sdp.as_bytes())?;
                if let Some((name, val)) = auth {
                    m = m.header(name, val)?;
                }
                Ok(m)
            };

        let build_ack = |seq: u32, br: &str, uri: &str, to_hdr: &str| -> Result<Message> {
            Message::request("ACK", uri)?
                .header(
                    "Via",
                    format!("SIP/2.0/UDP {local_ip}:{sip_port};branch={br};rport"),
                )?
                .header("Max-Forwards", "70")?
                .header("From", format!("{from_aor};tag={from_tag}"))?
                .header("To", to_hdr)?
                .header("Call-ID", &call_id)?
                .header("CSeq", format!("{seq} ACK"))
                .map_err(Into::into)
        };

        (self.report)(Event::Calling);
        self.write(build_invite(cseq, &branch, None)?.frame()?)?;

        let mut challenged = false;
        let mut answered: Option<(String, String, String)> = None; // (to_hdr, remote_uri, sdp)
        let invite_deadline = self.start.elapsed() + LIMIT;

        while answered.is_none() {
            let now = self.start.elapsed();
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if now >= invite_deadline {
                return Err(Error::Timeout);
            }
            self.poll_udp(buf);
            if let Some(frame) = self.session.keepalive(now) {
                self.write(frame)?;
            }
            let Some(frame) = self.next_frame(buf, queue)? else {
                continue;
            };
            if frame.tag() == Tag::Rtp0 {
                self.session.note_activity(now);
                continue;
            }
            if frame.tag() != Tag::Sip0 || self.session.phase() != Phase::Ready {
                let challenge = frame.tag() == Tag::Apdu;
                if let Some(reply) = self
                    .session
                    .control(frame, now)
                    .map_err(|_| Error::Control)?
                {
                    self.write(reply)?;
                }
                if challenge {
                    self.send_pending();
                }
                continue;
            }
            self.session.note_activity(now);
            let msg = Message::from_frame(&frame)?;
            if let Some(reply) = msg.keepalive_reply()? {
                self.write(reply.frame()?)?;
            }
            let Some(code) = msg.status() else { continue };
            if msg.get("Call-ID") != Some(&call_id)
                || msg.cseq()? != (cseq, "INVITE")
                || !msg.matches_via_branch(&branch)
            {
                continue;
            }
            match code {
                100 => {}
                180 | 183 => (self.report)(Event::Ringing),
                401 | 407 if !challenged => {
                    challenged = true;
                    let to_hdr = msg.get("To").unwrap_or(&to_aor).to_owned();
                    self.write(build_ack(cseq, &branch, &target_uri, &to_hdr)?.frame()?)?;
                    let (name, val) =
                        creds.authorization(&msg, "INVITE", &target_uri, &rand_hex()?, 1)?;
                    cseq += 1;
                    branch = format!("z9hG4bK-{}", rand_hex()?);
                    self.write(build_invite(cseq, &branch, Some((name, val)))?.frame()?)?;
                }
                200 => {
                    let to_hdr = msg.get("To").ok_or(Error::Sip)?.to_owned();
                    let remote_uri = parse_contact_uri(&msg).unwrap_or_else(|| target_uri.clone());
                    let sdp = std::str::from_utf8(msg.body())
                        .map_err(|_| Error::Sip)?
                        .to_owned();
                    let ack_branch = format!("z9hG4bK-{}", rand_hex()?);
                    self.write(build_ack(cseq, &ack_branch, &remote_uri, &to_hdr)?.frame()?)?;
                    answered = Some((to_hdr, remote_uri, sdp));
                }
                _ => return Err(Error::Rejected(code)),
            }
        }

        let (to_hdr, remote_uri, remote_sdp) = answered.unwrap();
        let remote_media = parse_sdp_media_endpoint(&remote_sdp).ok_or(Error::Sip)?;
        let negotiated = negotiator
            .accept_answer(&remote_sdp, None)
            .map_err(|_| Error::Sip)?;
        let codec = negotiated.codec;
        let tunnel_encap = negotiated.encapsulation == Encapsulation::Tunnel;

        let call_io = if plan.live_audio {
            #[cfg(feature = "device-audio")]
            {
                CallIo::Hardware(
                    audio_engine::CpalAudioIo::open_default().map_err(|_| Error::Control)?,
                )
            }
            #[cfg(not(feature = "device-audio"))]
            {
                return Err(Error::Control);
            }
        } else {
            let mut io = LoopbackAudioIo::new(Format::MONO_8K).map_err(|_| Error::Control)?;
            io.input_mut().copy_from_slice(&build_tone_block());
            CallIo::Loopback(io)
        };
        let mut engine =
            AudioEngine::new(Platform::MacOs, negotiated, call_io).map_err(|_| Error::Control)?;

        let mut dtmf_sent = 0usize;
        let mut pending_dtmf = plan.dtmf.clone();
        let dtmf_at = self.start.elapsed()
            + Duration::from_millis((plan.duration.as_millis() as u64 / 2).min(1000));

        let mut dialog = Dialog {
            call_id: call_id.clone(),
            local_aor_with_tag: format!("{from_aor};tag={from_tag}"),
            remote_aor_with_tag: to_hdr.clone(),
            remote_target: remote_uri.clone(),
            local_contact: contact.clone(),
            local_ip,
            sip_port,
            cseq,
        };
        let mut local_sdp = offer_sdp.to_owned();
        let mut hold_at = plan.hold_after.map(|d| self.start.elapsed() + d);
        let mut resume_at: Option<Duration> = None;
        let mut hold_cycles: u32 = 0;

        (self.report)(Event::Answered);
        let call_end = self.start.elapsed() + plan.duration;
        let mut next_tick = self.start.elapsed();
        let mut rx_audible_frames: u64 = 0;
        let mut reported_audible = false;
        let mut remote_hung_up = false;

        // Tighten read timeout during active 20 ms media pacing.
        self.stream.sock.timeout(Duration::from_millis(10))?;

        while self.start.elapsed() < call_end && !stop.load(Ordering::Relaxed) && !remote_hung_up {
            let now = self.start.elapsed();
            let now_ms = now.as_millis() as u64;
            self.poll_udp(buf);
            if let Some(frame) = self.session.keepalive(now) {
                self.write(frame)?;
            }

            if hold_at.is_some_and(|t| now >= t) {
                hold_at = None;
                local_sdp = sdp_with_direction(&local_sdp, SdpDirection::SendOnly, 1);
                if self
                    .send_reinvite_and_ack(&mut dialog, &local_sdp, creds, buf, queue)
                    .is_ok()
                {
                    engine.set_remote_hold(true);
                    (self.report)(Event::Held);
                    resume_at = Some(self.start.elapsed() + plan.hold_duration);
                }
            } else if resume_at.is_some_and(|t| now >= t) {
                resume_at = None;
                local_sdp = sdp_with_direction(&local_sdp, SdpDirection::SendRecv, 1);
                if self
                    .send_reinvite_and_ack(&mut dialog, &local_sdp, creds, buf, queue)
                    .is_ok()
                {
                    engine.set_remote_hold(false);
                    hold_cycles += 1;
                    (self.report)(Event::Resumed);
                }
            }

            if now >= dtmf_at {
                if let Some(digits) = pending_dtmf.take() {
                    for ch in digits.chars() {
                        if engine.queue_dtmf(ch).is_ok() {
                            dtmf_sent += 1;
                        }
                    }
                }
            }

            // Drain incoming TCP frames first so 100 ms server bursts land in JitterBuffer before tick_rx.
            for _ in 0..16 {
                let Some(frame) = self.next_frame(buf, queue)? else {
                    break;
                };
                match frame.tag() {
                    Tag::Rtp0 => {
                        self.session.note_activity(now);
                        if let Ok((_dest, rtp)) = unwrap_tunnel_rtp0(frame.payload()) {
                            if tunnel_encap {
                                let mut prefixed = Vec::with_capacity(4 + rtp.len());
                                prefixed.extend_from_slice(b"RTP0");
                                prefixed.extend_from_slice(rtp);
                                let _ = engine.on_rx_datagram(&prefixed, now_ms);
                            } else {
                                let _ = engine.on_rx_datagram(rtp, now_ms);
                            }
                        }
                    }
                    Tag::Sip0 => {
                        self.session.note_activity(now);
                        let msg = Message::from_frame(&frame)?;
                        if let Some(reply) = msg.keepalive_reply()? {
                            self.write(reply.frame()?)?;
                        } else if msg.method() == Some("BYE")
                            && msg.get("Call-ID") == Some(&call_id)
                        {
                            self.write(msg.reply(200, "OK")?.frame()?)?;
                            remote_hung_up = true;
                            break;
                        }
                    }
                    Tag::Apdu => {
                        if let Some(reply) = self
                            .session
                            .control(frame, now)
                            .map_err(|_| Error::Control)?
                        {
                            self.write(reply)?;
                        }
                        self.send_pending();
                    }
                    _ => {
                        if let Some(reply) = self
                            .session
                            .control(frame, now)
                            .map_err(|_| Error::Control)?
                        {
                            self.write(reply)?;
                        }
                    }
                }
            }

            // Pace TX and RX ticks at 20 ms intervals.
            let now = self.start.elapsed();
            let now_ms = now.as_millis() as u64;
            if now >= next_tick && !remote_hung_up {
                if let Ok(rtp) = engine.tick_tx(now_ms) {
                    let raw_rtp = if tunnel_encap {
                        rtp.strip_prefix(b"RTP0").unwrap_or(&rtp)
                    } else {
                        &rtp
                    };
                    if let Ok(frame) = wrap_tunnel_rtp0(remote_media, raw_rtp) {
                        self.write(frame)?;
                    }
                }
                let _ = engine.tick_rx(now_ms);
                let snap = engine.snapshot(now_ms);
                if snap.rx.status == AudioStatus::Audible {
                    rx_audible_frames = rx_audible_frames.saturating_add(1);
                    if !reported_audible {
                        reported_audible = true;
                        (self.report)(Event::MediaAudible);
                    }
                }
                next_tick += Duration::from_millis(20);
                if next_tick + Duration::from_millis(100) < now {
                    next_tick = now + Duration::from_millis(20);
                }
            }
        }

        // Restore control-loop read timeout.
        self.stream.sock.timeout(Duration::from_millis(50))?;

        if !remote_hung_up {
            (self.report)(Event::HangingUp);
            let bye_branch = format!("z9hG4bK-{}", rand_hex()?);
            let bye = dialog.build_bye(&bye_branch)?;
            let bye_cseq = dialog.cseq;
            self.write(bye.frame()?)?;

            let bye_deadline = self.start.elapsed() + Duration::from_secs(5);
            while self.start.elapsed() < bye_deadline {
                let now = self.start.elapsed();
                let Some(frame) = self.next_frame(buf, queue)? else {
                    continue;
                };
                match frame.tag() {
                    Tag::Rtp0 => self.session.note_activity(now),
                    Tag::Sip0 => {
                        self.session.note_activity(now);
                        let msg = Message::from_frame(&frame)?;
                        if let Some(reply) = msg.keepalive_reply()? {
                            self.write(reply.frame()?)?;
                        }
                        if msg.status().is_some_and(|c| c >= 200)
                            && msg.get("Call-ID") == Some(&dialog.call_id)
                            && msg.cseq()? == (bye_cseq, "BYE")
                            && msg.matches_via_branch(&bye_branch)
                        {
                            break;
                        }
                    }
                    _ => {
                        if let Some(reply) = self
                            .session
                            .control(frame, now)
                            .map_err(|_| Error::Control)?
                        {
                            self.write(reply)?;
                        }
                    }
                }
            }
        }

        (self.report)(Event::CallEnded);
        let final_snap = engine.snapshot(self.start.elapsed().as_millis() as u64);
        Ok(CallSummary {
            codec,
            tx_packets: final_snap.tx.packets,
            rx_packets: final_snap.rx.packets,
            rx_lost: final_snap.rx.lost,
            rx_jitter_ms: final_snap.rx.jitter_ms,
            rx_audible_frames,
            rx_status: final_snap.rx.status,
            dtmf_sent,
            hold_cycles,
        })
    }

    fn send_reinvite_and_ack(
        &mut self,
        dialog: &mut Dialog,
        sdp: &str,
        creds: &Credentials,
        buf: &mut Zeroizing<Vec<u8>>,
        queue: &mut VecDeque<core_transport::framing::Frame>,
    ) -> Result<()> {
        let mut branch = format!("z9hG4bK-{}", rand_hex()?);
        let req = dialog.build_reinvite(&branch, sdp)?;
        self.write(req.frame()?)?;
        let mut challenged = false;
        let deadline = self.start.elapsed() + Duration::from_secs(5);
        while self.start.elapsed() < deadline {
            let now = self.start.elapsed();
            let Some(frame) = self.next_frame(buf, queue)? else {
                continue;
            };
            match frame.tag() {
                Tag::Rtp0 => self.session.note_activity(now),
                Tag::Sip0 => {
                    self.session.note_activity(now);
                    let msg = Message::from_frame(&frame)?;
                    if let Some(reply) = msg.keepalive_reply()? {
                        self.write(reply.frame()?)?;
                    }
                    let Some(code) = msg.status() else { continue };
                    if msg.get("Call-ID") != Some(&dialog.call_id)
                        || msg.cseq()? != (dialog.cseq, "INVITE")
                        || !msg.matches_via_branch(&branch)
                    {
                        continue;
                    }
                    match code {
                        100..=199 => {}
                        401 | 407 if !challenged => {
                            challenged = true;
                            self.write(dialog.build_ack(dialog.cseq, &branch)?.frame()?)?;
                            let (name, val) = creds.authorization(
                                &msg,
                                "INVITE",
                                &dialog.remote_target,
                                &rand_hex()?,
                                1,
                            )?;
                            branch = format!("z9hG4bK-{}", rand_hex()?);
                            let retry = dialog.build_reinvite(&branch, sdp)?.header(name, val)?;
                            self.write(retry.frame()?)?;
                        }
                        200 => {
                            let ack_branch = format!("z9hG4bK-{}", rand_hex()?);
                            self.write(dialog.build_ack(dialog.cseq, &ack_branch)?.frame()?)?;
                            return Ok(());
                        }
                        _ => return Err(Error::Rejected(code)),
                    }
                }
                _ => {
                    if let Some(reply) = self
                        .session
                        .control(frame, now)
                        .map_err(|_| Error::Control)?
                    {
                        self.write(reply)?;
                    }
                }
            }
        }
        Err(Error::Timeout)
    }

    /// Wait for one incoming SIP INVITE, reply 100/180 with a stable To-tag, and
    /// either reject or answer + run bidirectional RTP0 media until BYE.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_incoming(
        &mut self,
        account: &StagedImport,
        sip_port: u16,
        local_ip: Ipv4Addr,
        plan: &IncomingPlan,
        stop: &AtomicBool,
        buf: &mut Zeroizing<Vec<u8>>,
        queue: &mut VecDeque<core_transport::framing::Frame>,
    ) -> Result<Option<CallSummary>> {
        (self.report)(Event::WaitingIncoming);
        let wait_until = self.start.elapsed() + plan.wait;
        let mut invite: Option<Message> = None;

        while self.start.elapsed() < wait_until && !stop.load(Ordering::Relaxed) {
            let now = self.start.elapsed();
            self.poll_udp(buf);
            if let Some(frame) = self.session.keepalive(now) {
                self.write(frame)?;
            }
            let Some(frame) = self.next_frame(buf, queue)? else {
                continue;
            };
            match frame.tag() {
                Tag::Rtp0 => self.session.note_activity(now),
                Tag::Sip0 => {
                    self.session.note_activity(now);
                    let msg = Message::from_frame(&frame)?;
                    if let Some(reply) = msg.keepalive_reply()? {
                        self.write(reply.frame()?)?;
                    } else if msg.method() == Some("INVITE") {
                        invite = Some(msg);
                        break;
                    }
                }
                Tag::Apdu => {
                    if let Some(reply) = self
                        .session
                        .control(frame, now)
                        .map_err(|_| Error::Control)?
                    {
                        self.write(reply)?;
                    }
                    self.send_pending();
                }
                _ => {
                    if let Some(reply) = self
                        .session
                        .control(frame, now)
                        .map_err(|_| Error::Control)?
                    {
                        self.write(reply)?;
                    }
                }
            }
        }

        let Some(inv) = invite else {
            return Err(Error::Timeout);
        };
        let local_tag = rand_hex()?;
        let ext = &account.preview().extension;
        let contact = format!("<sip:{ext}@{local_ip}:{sip_port}>");
        self.write(inv.reply_with_tag(100, "Trying", &local_tag)?.frame()?)?;
        self.write(
            inv.reply_with_tag(180, "Ringing", &local_tag)?
                .header("Contact", &contact)?
                .frame()?,
        )?;
        (self.report)(Event::IncomingRinging);

        match &plan.action {
            IncomingAction::Reject(code) => {
                let reason = match *code {
                    486 => "Busy Here",
                    603 => "Decline",
                    _ => "Rejected",
                };
                self.write(inv.reply_with_tag(*code, reason, &local_tag)?.frame()?)?;
                (self.report)(Event::CallEnded);
                Ok(None)
            }
            IncomingAction::Answer {
                duration,
                dtmf,
                live_audio,
            } => {
                let media_port: u16 = 40004;
                let offer_sdp = std::str::from_utf8(inv.body()).map_err(|_| Error::Sip)?;
                let remote_media = parse_sdp_media_endpoint(offer_sdp).ok_or(Error::Sip)?;
                let negotiator = Negotiator::from_settings(
                    account.settings(),
                    false,
                    LocalMediaCapabilities::default(),
                    Protection::AllowPlainRtp,
                )
                .map_err(|_| Error::Sip)?;
                let (negotiated, answer_sdp) = negotiator
                    .answer(
                        offer_sdp,
                        SocketAddr::new(local_ip.into(), media_port),
                        None,
                    )
                    .map_err(|_| Error::Sip)?;
                let codec = negotiated.codec;
                let tunnel_encap = negotiated.encapsulation == Encapsulation::Tunnel;
                let ok = inv
                    .reply_with_tag(200, "OK", &local_tag)?
                    .header("Contact", &contact)?
                    .with_body("application/sdp", answer_sdp.as_bytes())?;
                self.write(ok.frame()?)?;

                let call_id = inv.get("Call-ID").ok_or(Error::Sip)?.to_owned();
                let mut dialog = Dialog {
                    call_id: call_id.clone(),
                    local_aor_with_tag: ok.get("To").ok_or(Error::Sip)?.to_owned(),
                    remote_aor_with_tag: inv.get("From").ok_or(Error::Sip)?.to_owned(),
                    remote_target: parse_contact_uri(&inv).ok_or(Error::Sip)?,
                    local_contact: contact,
                    local_ip,
                    sip_port,
                    cseq: 1,
                };

                let call_io = if *live_audio {
                    #[cfg(feature = "device-audio")]
                    {
                        CallIo::Hardware(
                            audio_engine::CpalAudioIo::open_default()
                                .map_err(|_| Error::Control)?,
                        )
                    }
                    #[cfg(not(feature = "device-audio"))]
                    {
                        return Err(Error::Control);
                    }
                } else {
                    let mut io =
                        LoopbackAudioIo::new(Format::MONO_8K).map_err(|_| Error::Control)?;
                    io.input_mut().copy_from_slice(&build_tone_block());
                    CallIo::Loopback(io)
                };
                let mut engine = AudioEngine::new(Platform::MacOs, negotiated, call_io)
                    .map_err(|_| Error::Control)?;

                let mut dtmf_sent = 0usize;
                let mut pending_dtmf = dtmf.clone();
                let dtmf_at = self.start.elapsed()
                    + Duration::from_millis((duration.as_millis() as u64 / 2).min(1000));

                (self.report)(Event::Answered);
                let call_end = self.start.elapsed() + *duration;
                let mut next_tick = self.start.elapsed();
                let mut rx_audible_frames: u64 = 0;
                let mut reported_audible = false;
                let mut remote_hung_up = false;

                self.stream.sock.timeout(Duration::from_millis(10))?;
                while self.start.elapsed() < call_end
                    && !stop.load(Ordering::Relaxed)
                    && !remote_hung_up
                {
                    let now = self.start.elapsed();
                    let now_ms = now.as_millis() as u64;
                    self.poll_udp(buf);
                    if let Some(frame) = self.session.keepalive(now) {
                        self.write(frame)?;
                    }
                    if now >= dtmf_at {
                        if let Some(digits) = pending_dtmf.take() {
                            for ch in digits.chars() {
                                if engine.queue_dtmf(ch).is_ok() {
                                    dtmf_sent += 1;
                                }
                            }
                        }
                    }
                    for _ in 0..16 {
                        let Some(frame) = self.next_frame(buf, queue)? else {
                            break;
                        };
                        match frame.tag() {
                            Tag::Rtp0 => {
                                self.session.note_activity(now);
                                if let Ok((_dest, rtp)) = unwrap_tunnel_rtp0(frame.payload()) {
                                    if tunnel_encap {
                                        let mut prefixed = Vec::with_capacity(4 + rtp.len());
                                        prefixed.extend_from_slice(b"RTP0");
                                        prefixed.extend_from_slice(rtp);
                                        let _ = engine.on_rx_datagram(&prefixed, now_ms);
                                    } else {
                                        let _ = engine.on_rx_datagram(rtp, now_ms);
                                    }
                                }
                            }
                            Tag::Sip0 => {
                                self.session.note_activity(now);
                                let msg = Message::from_frame(&frame)?;
                                if let Some(reply) = msg.keepalive_reply()? {
                                    self.write(reply.frame()?)?;
                                } else if msg.method() == Some("BYE")
                                    && msg.get("Call-ID") == Some(&call_id)
                                {
                                    self.write(msg.reply(200, "OK")?.frame()?)?;
                                    remote_hung_up = true;
                                    break;
                                }
                            }
                            _ => {
                                if let Some(reply) = self
                                    .session
                                    .control(frame, now)
                                    .map_err(|_| Error::Control)?
                                {
                                    self.write(reply)?;
                                }
                            }
                        }
                    }
                    let now = self.start.elapsed();
                    let now_ms = now.as_millis() as u64;
                    if now >= next_tick && !remote_hung_up {
                        if let Ok(rtp) = engine.tick_tx(now_ms) {
                            let raw_rtp = if tunnel_encap {
                                rtp.strip_prefix(b"RTP0").unwrap_or(&rtp)
                            } else {
                                &rtp
                            };
                            if let Ok(frame) = wrap_tunnel_rtp0(remote_media, raw_rtp) {
                                self.write(frame)?;
                            }
                        }
                        let _ = engine.tick_rx(now_ms);
                        let snap = engine.snapshot(now_ms);
                        if snap.rx.status == AudioStatus::Audible {
                            rx_audible_frames = rx_audible_frames.saturating_add(1);
                            if !reported_audible {
                                reported_audible = true;
                                (self.report)(Event::MediaAudible);
                            }
                        }
                        next_tick += Duration::from_millis(20);
                        if next_tick + Duration::from_millis(100) < now {
                            next_tick = now + Duration::from_millis(20);
                        }
                    }
                }
                self.stream.sock.timeout(Duration::from_millis(50))?;
                if !remote_hung_up {
                    (self.report)(Event::HangingUp);
                    let bye_branch = format!("z9hG4bK-{}", rand_hex()?);
                    self.write(dialog.build_bye(&bye_branch)?.frame()?)?;
                }
                (self.report)(Event::CallEnded);
                let final_snap = engine.snapshot(self.start.elapsed().as_millis() as u64);
                Ok(Some(CallSummary {
                    codec,
                    tx_packets: final_snap.tx.packets,
                    rx_packets: final_snap.rx.packets,
                    rx_lost: final_snap.rx.lost,
                    rx_jitter_ms: final_snap.rx.jitter_ms,
                    rx_audible_frames,
                    rx_status: final_snap.rx.status,
                    dtmf_sent,
                    hold_cycles: 0,
                }))
            }
        }
    }

    pub(super) fn next_frame(
        &mut self,
        buf: &mut Zeroizing<Vec<u8>>,
        queue: &mut VecDeque<core_transport::framing::Frame>,
    ) -> Result<Option<core_transport::framing::Frame>> {
        if let Some(frame) = queue.pop_front() {
            return Ok(Some(frame));
        }
        match self.stream.read(buf) {
            Ok(0) => Err(Error::Control),
            Ok(n) => {
                queue.extend(self.decoder.feed(&buf[..n]).map_err(|_| Error::Control)?);
                Ok(queue.pop_front())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(_) => Err(Error::Control),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_3cx_sdp_media_endpoint_and_validates_targets() {
        let sdp = "v=0\r\no=3cxPS 1 2 IN IP4 127.1.2.3\r\ns=call\r\nc=IN IP4 127.1.2.3\r\nt=0 0\r\nm=audio 454 RTP/AVP 8 0 101\r\n";
        assert_eq!(
            parse_sdp_media_endpoint(sdp),
            Some(SocketAddrV4::new(Ipv4Addr::new(127, 1, 2, 3), 454))
        );
        assert_eq!(parse_sdp_media_endpoint("v=0\r\n"), None);
        assert!(valid_target("999"));
        assert!(valid_target("+8613800138000"));
        assert!(valid_target("*62"));
        assert!(!valid_target(""));
        assert!(!valid_target("100\r\nTo: evil"));
        assert!(!valid_target("100 200"));
    }
}

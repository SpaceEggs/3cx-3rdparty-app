//! One worker owns the TLS stream, SIP transactions and 20 ms media clock.
//! Commands and updates carry private identifiers and deliberately omit Debug.
use super::{
    call::{parse_contact_uri, parse_sdp_media_endpoint, rand_hex, valid_target, CallIo},
    call_control::{
        parse_refer_notify, sdp_with_direction, Dialog, SdpDirection, TransferProgress,
    },
    Action, Control, Datagram, Error, Event, Identity, Result, SessionAction, Tunnel, LIMIT,
};
use audio_engine::{resample::Format, AudioEngine, LoopbackAudioIo};
use core_account::StagedImport;
use core_media::{AudioStatus, Codec, Negotiated, Negotiator, Protection, Route};
use core_model::Platform;
use core_sip::{Credentials, Message, RegistrationMachine};
use core_transport::{
    framing::{Frame, Tag},
    sbc::{unwrap_tunnel_rtp0, wrap_tunnel_rtp0},
};
use std::{
    collections::VecDeque,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, SystemTime},
};
use zeroize::Zeroizing;

pub enum SessionCommand {
    Dial {
        call_id: String,
        target: String,
    },
    Answer {
        call_id: String,
    },
    Reject {
        call_id: String,
        code: u16,
    },
    Hangup {
        call_id: String,
    },
    SetHold {
        call_id: String,
        held: bool,
    },
    SetMute {
        call_id: String,
        muted: bool,
    },
    SendDtmf {
        call_id: String,
        digit: char,
    },
    BlindTransfer {
        call_id: String,
        target: String,
    },
    AttendedTransfer {
        call_id: String,
        consult_call_id: String,
    },
    SelectRoute(Route),
    Shutdown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Local,
    Remote,
    AnsweredElsewhere,
    Rejected(u16),
    Timeout,
    Network,
}

fn is_answered_elsewhere(msg: &Message) -> bool {
    msg.values("Reason").any(|value| {
        let lower = value.to_ascii_lowercase();
        lower.contains("completed elsewhere")
            || (lower.contains("sip") && lower.contains("cause=200"))
    })
}

fn extract_tag(aor: &str) -> Option<&str> {
    aor.split(';').skip(1).find_map(|param| {
        let (k, v) = param.trim().split_once('=')?;
        if k.eq_ignore_ascii_case("tag") {
            let tag = v.trim().trim_matches('"').trim_end_matches('>');
            (!tag.is_empty()).then_some(tag)
        } else {
            None
        }
    })
}

fn clean_sip_uri(uri: &str) -> &str {
    let trimmed = uri.trim().trim_start_matches('<').trim_end_matches('>');
    trimmed.split(['?', ';']).next().unwrap_or(trimmed)
}
pub enum SessionUpdate {
    Connecting,
    Registered,
    IncomingCall {
        call_id: String,
        remote_uri: String,
        display: Option<String>,
    },
    CallRinging {
        call_id: String,
    },
    CallConnected {
        call_id: String,
        codec: Codec,
    },
    CallHeld {
        call_id: String,
        held: bool,
    },
    CallMedia {
        call_id: String,
        status: AudioStatus,
    },
    CallEnded {
        call_id: String,
        reason: EndReason,
    },
    TransferProgress {
        call_id: String,
        code: u16,
    },
    Offline {
        reason: Option<Error>,
    },
}

pub struct LiveSession {
    tx: mpsc::SyncSender<SessionCommand>,
    #[cfg(unix)]
    wake: crate::wake::Wake,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl LiveSession {
    pub fn start(
        account: StagedImport,
        identity: Identity,
        live_audio: bool,
        update: impl FnMut(SessionUpdate) + Send + 'static,
    ) -> Result<Self> {
        Self::spawn(account, identity, live_audio, update, super::connect)
    }
    pub(super) fn spawn<C: Control, U: Datagram>(
        account: StagedImport,
        identity: Identity,
        live_audio: bool,
        mut update: impl FnMut(SessionUpdate) + Send + 'static,
        open: impl FnOnce((&str, u16)) -> Result<(Ipv4Addr, C, Option<U>)> + Send + 'static,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(128);
        #[cfg(unix)]
        let (wake, waiter) = crate::wake::pair()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let worker = thread::Builder::new()
            .name("softphone-session".into())
            .spawn(move || {
                update(SessionUpdate::Connecting);
                let mut driver = Driver {
                    rx,
                    #[cfg(unix)]
                    waiter,
                    update: Box::new(update),
                    live_audio,
                    calls: Vec::new(),
                    route: Route::Default,
                    stop: flag.clone(),
                };
                let result = super::run_with_action(
                    &account,
                    None,
                    identity,
                    0,
                    SessionAction::Live(&mut driver),
                    &flag,
                    |_| {},
                    open,
                );
                driver.end_all(EndReason::Network);
                (driver.update)(SessionUpdate::Offline {
                    reason: result.err(),
                });
            })
            .map_err(|_| Error::Control)?;
        Ok(Self {
            tx,
            #[cfg(unix)]
            wake,
            stop,
            worker: Some(worker),
        })
    }
    pub fn send(&self, command: SessionCommand) -> Result<()> {
        if matches!(command, SessionCommand::Shutdown) {
            self.stop.store(true, Ordering::Release);
            #[cfg(unix)]
            self.wake.notify();
            return Ok(());
        }
        if self.stop.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        self.tx.try_send(command).map_err(|_| Error::Control)?;
        #[cfg(unix)]
        self.wake.notify();
        Ok(())
    }
    pub fn shutdown(mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        self.wake.notify();
        self.worker
            .take()
            .ok_or(Error::Control)?
            .join()
            .map_err(|_| Error::Control)
    }
}
impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        self.wake.notify();
    }
}

type Context<'a> = (&'a StagedImport, &'a str, u16, Ipv4Addr, &'a Credentials);
fn branch() -> Result<String> {
    Ok(format!("z9hG4bK-{}", rand_hex()?))
}
fn negotiate(a: &StagedImport) -> Result<Negotiator> {
    Negotiator::from_settings(
        a.settings(),
        false,
        Default::default(),
        Protection::AllowPlainRtp,
    )
    .map_err(|_| Error::Sip)
}
fn local_media(ip: Ipv4Addr) -> SocketAddr {
    SocketAddr::new(ip.into(), 40002)
}
fn contact(ext: &str, ip: Ipv4Addr, port: u16) -> String {
    format!("<sip:{ext}@{ip}:{port}>")
}
fn endpoint(sdp: &str) -> Result<SocketAddrV4> {
    parse_sdp_media_endpoint(sdp)
        .filter(|a| a.port() != 0)
        .ok_or(Error::Sip)
}
fn audio(n: Negotiated, live: bool, route: &Route) -> Result<AudioEngine<CallIo>> {
    let io = if live {
        #[cfg(feature = "device-audio")]
        {
            CallIo::Hardware(audio_engine::CpalAudioIo::open_default().map_err(|_| Error::Control)?)
        }
        #[cfg(not(feature = "device-audio"))]
        {
            return Err(Error::Control);
        }
    } else {
        CallIo::Loopback(LoopbackAudioIo::new(Format::MONO_8K).map_err(|_| Error::Control)?)
    };
    let mut engine = AudioEngine::new(Platform::MacOs, n, io).map_err(|_| Error::Control)?;
    if route != &Route::Default {
        engine
            .select_route(route.clone())
            .map_err(|_| Error::Control)?;
    }
    Ok(engine)
}
enum Phase {
    Dialing,
    Incoming(Message, String),
    AwaitAck(u32),
    Talking,
    Cancelling,
}
enum TickOut {
    Sip(Message),
    Media(Frame),
}
struct Media {
    engine: AudioEngine<CallIo>,
    peer: SocketAddrV4,
    codec: Codec,
    next: Duration,
    last: Option<AudioStatus>,
}
impl Media {
    fn new(
        n: Negotiated,
        sdp: &str,
        live_audio: bool,
        route: &Route,
        now: Duration,
    ) -> Result<Self> {
        Ok(Self {
            peer: endpoint(sdp)?,
            codec: n.codec,
            engine: audio(n, live_audio, route)?,
            next: now,
            last: None,
        })
    }
}
struct Transaction {
    branch: String,
    challenge: bool,
    deadline: Duration,
    hold: Option<bool>,
}
struct Call {
    id: String,
    dialog: Dialog,
    phase: Phase,
    sdp: String,
    media: Option<Media>,
    held: bool,
    muted: bool,
    invite: Option<Transaction>,
    refer: Option<(String, Duration, Option<String>)>,
    deadline: Option<Duration>,
}
impl Call {
    fn invite(
        &mut self,
        auth: Option<(&'static str, String)>,
        hold: Option<bool>,
        now: Duration,
    ) -> Result<Message> {
        let branch = branch()?;
        let mut req = self
            .dialog
            .build_reinvite(&branch, &self.sdp)?
            .header(
                "Allow",
                "INVITE, ACK, CANCEL, OPTIONS, BYE, REFER, NOTIFY, INFO, UPDATE",
            )?
            .header("User-Agent", core_sip::USER_AGENT)?;
        self.invite = Some(Transaction {
            branch,
            challenge: auth.is_some(),
            deadline: now + Duration::from_secs(32),
            hold,
        });
        if let Some((name, value)) = auth {
            req = req.header(name, value)?;
        }
        Ok(req)
    }
    fn cancel(&self) -> Result<Message> {
        let d = &self.dialog;
        let branch = &self.invite.as_ref().ok_or(Error::Sip)?.branch;
        Ok(Message::request("CANCEL", &d.remote_target)?
            .header(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{};branch={branch};rport",
                    d.local_ip, d.sip_port
                ),
            )?
            .header("Max-Forwards", "70")?
            .header("From", &d.local_aor_with_tag)?
            .header("To", &d.remote_aor_with_tag)?
            .header("Call-ID", &d.call_id)?
            .header("CSeq", format!("{} CANCEL", d.cseq))?)
    }
}
const MAX_CALLS: usize = 2;

pub(super) struct Driver {
    rx: mpsc::Receiver<SessionCommand>,
    #[cfg(unix)]
    waiter: crate::wake::Waiter,
    update: Box<dyn FnMut(SessionUpdate) + Send>,
    live_audio: bool,
    calls: Vec<Call>,
    route: Route,
    stop: Arc<AtomicBool>,
}
impl Driver {
    fn find_id(&self, id: &str) -> Option<usize> {
        self.calls.iter().position(|c| c.id == id)
    }
    fn find_wire(&self, wire_id: &str) -> Option<usize> {
        self.calls.iter().position(|c| c.dialog.call_id == wire_id)
    }
    fn end_at(&mut self, idx: usize, reason: EndReason) {
        if idx < self.calls.len() {
            let c = self.calls.remove(idx);
            (self.update)(SessionUpdate::CallEnded {
                call_id: c.id,
                reason,
            });
        }
    }
    fn end_all(&mut self, reason: EndReason) {
        let calls = std::mem::take(&mut self.calls);
        for c in calls {
            (self.update)(SessionUpdate::CallEnded {
                call_id: c.id,
                reason,
            });
        }
    }
    fn hangup_at(&mut self, idx: usize, now: Duration) -> Result<Option<Message>> {
        let Some(c) = self.calls.get_mut(idx) else {
            return Ok(None);
        };
        let msg = match &c.phase {
            Phase::Dialing => {
                let cancel = c.cancel()?;
                c.phase = Phase::Cancelling;
                c.deadline = Some(now + LIMIT);
                return Ok(Some(cancel));
            }
            Phase::Cancelling => return Ok(None),
            Phase::Incoming(inv, tag) => inv.reply_with_tag(603, "Decline", tag)?,
            _ => c.dialog.build_bye(&branch()?)?,
        };
        self.end_at(idx, EndReason::Local);
        Ok(Some(msg))
    }
    fn hangup_all(&mut self, now: Duration) -> Result<Vec<Message>> {
        let mut msgs = Vec::new();
        while !self.calls.is_empty() {
            let idx = self.calls.len() - 1;
            let is_cancelling = matches!(self.calls[idx].phase, Phase::Cancelling);
            if is_cancelling {
                self.end_at(idx, EndReason::Local);
                continue;
            }
            let was_dialing = matches!(self.calls[idx].phase, Phase::Dialing);
            if let Some(m) = self.hangup_at(idx, now)? {
                msgs.push(m);
            }
            if was_dialing && idx < self.calls.len() {
                self.end_at(idx, EndReason::Local);
            }
        }
        Ok(msgs)
    }

    fn command(
        &mut self,
        cmd: SessionCommand,
        ctx: Context<'_>,
        now: Duration,
    ) -> Result<Option<Message>> {
        use SessionCommand::*;
        let (a, domain, port, ip, _) = ctx;
        if let Dial { call_id, target } = cmd {
            if self.calls.len() >= MAX_CALLS
                || self.find_id(&call_id).is_some()
                || !valid_target(&target)
            {
                (self.update)(SessionUpdate::CallEnded {
                    call_id,
                    reason: EndReason::Rejected(486),
                });
                return Ok(None);
            }
            let ext = &a.preview().extension;
            let uri = format!("sip:{target}@{domain}:{port}");
            let dialog = Dialog {
                call_id: format!("call-{}@localhost", rand_hex()?),
                local_aor_with_tag: format!("<sip:{ext}@{domain}:{port}>;tag={}", rand_hex()?),
                remote_aor_with_tag: format!("<{uri}>"),
                remote_target: uri,
                local_contact: contact(ext, ip, port),
                local_ip: ip,
                sip_port: port,
                cseq: 0,
            };
            let sdp = negotiate(a)?
                .offer(local_media(ip), None)
                .map_err(|_| Error::Sip)?
                .to_string();
            let mut c = Call {
                id: call_id,
                dialog,
                phase: Phase::Dialing,
                sdp,
                held: false,
                muted: false,
                media: None,
                invite: None,
                refer: None,
                deadline: None,
            };
            let req = c.invite(None, None, now)?;
            self.calls.push(c);
            return Ok(Some(req));
        }
        if let SelectRoute(route) = cmd {
            if self.route == route {
                return Ok(None);
            }
            for c in &mut self.calls {
                if let Some(m) = c.media.as_mut() {
                    if m.engine.select_route(route.clone()).is_err() {
                        return Ok(None);
                    }
                }
            }
            self.route = route;
            return Ok(None);
        }
        if let AttendedTransfer {
            call_id,
            consult_call_id,
        } = cmd
        {
            let (Some(orig_idx), Some(consult_idx)) =
                (self.find_id(&call_id), self.find_id(&consult_call_id))
            else {
                (self.update)(SessionUpdate::TransferProgress { call_id, code: 481 });
                return Ok(None);
            };
            if orig_idx == consult_idx {
                (self.update)(SessionUpdate::TransferProgress { call_id, code: 481 });
                return Ok(None);
            }
            let orig_ready = matches!(self.calls[orig_idx].phase, Phase::Talking)
                && self.calls[orig_idx].invite.is_none()
                && self.calls[orig_idx].refer.is_none();
            let consult_ready = matches!(self.calls[consult_idx].phase, Phase::Talking);
            if !orig_ready || !consult_ready {
                (self.update)(SessionUpdate::TransferProgress { call_id, code: 488 });
                return Ok(None);
            }
            let consult = &self.calls[consult_idx].dialog;
            let (Some(remote_tag), Some(local_tag)) = (
                extract_tag(&consult.remote_aor_with_tag).map(str::to_owned),
                extract_tag(&consult.local_aor_with_tag).map(str::to_owned),
            ) else {
                (self.update)(SessionUpdate::TransferProgress { call_id, code: 481 });
                return Ok(None);
            };
            let consult_target = clean_sip_uri(&consult.remote_target).to_owned();
            let consult_wire_id = consult.call_id.clone();
            let orig = &mut self.calls[orig_idx];
            let b = branch()?;
            let referred_by = orig.dialog.local_contact.clone();
            let req = orig.dialog.build_refer_attended(
                &b,
                &consult_target,
                &consult_wire_id,
                &remote_tag,
                &local_tag,
                &referred_by,
            )?;
            orig.refer = Some((b, now + Duration::from_secs(30), Some(consult_call_id)));
            return Ok(Some(req));
        }
        match cmd {
            Hangup { call_id } => {
                if let Some(idx) = self.find_id(&call_id) {
                    return self.hangup_at(idx, now);
                }
            }
            Reject { call_id, code } if (400..=699).contains(&code) => {
                if let Some(idx) = self.find_id(&call_id) {
                    if let Phase::Incoming(inv, tag) = &self.calls[idx].phase {
                        let reply = inv.reply_with_tag(code, "Rejected", tag)?;
                        self.end_at(idx, EndReason::Rejected(code));
                        return Ok(Some(reply));
                    }
                }
            }
            Answer { call_id } => {
                if let Some(idx) = self.find_id(&call_id) {
                    if let Phase::Incoming(inv, tag) = &self.calls[idx].phase {
                        let muted = self.calls[idx].muted;
                        let prepare = || {
                            let offer = std::str::from_utf8(inv.body()).map_err(|_| Error::Sip)?;
                            let (n, sdp) = negotiate(a)?
                                .answer(offer, local_media(ip), None)
                                .map_err(|_| Error::Sip)?;
                            let mut media =
                                Media::new(n, offer, self.live_audio, &self.route, now)?;
                            media.engine.set_local_mute(muted);
                            Ok::<_, Error>((media, sdp))
                        };
                        let (media, sdp) = match prepare() {
                            Ok(v) => v,
                            Err(err) => {
                                let code = if err == Error::Control { 480 } else { 488 };
                                let response =
                                    inv.reply_with_tag(code, "Media Unavailable", tag)?;
                                self.end_at(idx, EndReason::Rejected(code));
                                return Ok(Some(response));
                            }
                        };
                        let c = &mut self.calls[idx];
                        let Phase::Incoming(inv, tag) = &c.phase else {
                            return Ok(None);
                        };
                        let reply = inv
                            .reply_with_tag(200, "OK", tag)?
                            .header("Contact", &c.dialog.local_contact)?
                            .with_body("application/sdp", sdp.as_bytes())?;
                        c.sdp = sdp.to_string();
                        c.phase = Phase::AwaitAck(inv.cseq()?.0);
                        c.deadline = Some(now + LIMIT);
                        c.media = Some(media);
                        return Ok(Some(reply));
                    }
                }
            }
            SetMute { call_id, muted } => {
                if let Some(idx) = self.find_id(&call_id) {
                    let c = &mut self.calls[idx];
                    c.muted = muted;
                    if let Some(m) = &mut c.media {
                        m.engine.set_local_mute(muted)
                    }
                }
            }
            SendDtmf { call_id, digit } => {
                if let Some(idx) = self.find_id(&call_id) {
                    let c = &mut self.calls[idx];
                    if !c.held {
                        if let Some(m) = &mut c.media {
                            let _ = m.engine.queue_dtmf(digit);
                        }
                    }
                }
            }
            SetHold { call_id, held } => {
                if let Some(idx) = self.find_id(&call_id) {
                    let c = &mut self.calls[idx];
                    if matches!(c.phase, Phase::Talking) && c.invite.is_none() && c.refer.is_none()
                    {
                        let dir = if held {
                            SdpDirection::SendOnly
                        } else {
                            SdpDirection::SendRecv
                        };
                        c.sdp = sdp_with_direction(&c.sdp, dir, 1);
                        if held {
                            if let Some(m) = &mut c.media {
                                m.engine.set_remote_hold(true);
                            }
                        }
                        return c.invite(None, Some(held), now).map(Some);
                    }
                }
            }
            BlindTransfer { call_id, target } if valid_target(&target) => {
                if let Some(idx) = self.find_id(&call_id) {
                    let c = &mut self.calls[idx];
                    if matches!(c.phase, Phase::Talking) && c.invite.is_none() && c.refer.is_none()
                    {
                        let b = branch()?;
                        let req = c.dialog.build_refer_blind(
                            &b,
                            &format!("sip:{target}@{domain}:{port}"),
                            &c.dialog.local_contact.clone(),
                        )?;
                        c.refer = Some((b, now + Duration::from_secs(30), None));
                        return Ok(Some(req));
                    }
                }
            }
            _ => {}
        }
        Ok(None)
    }
    fn sip(
        &mut self,
        msg: Message,
        ctx: Context<'_>,
        now: Duration,
        out: &mut Vec<Message>,
    ) -> Result<()> {
        let (account, _, port, ip, creds) = ctx;
        let wire_id = msg.get("Call-ID").ok_or(Error::Sip)?;
        let idx = self.find_wire(wire_id);
        if let Some(reply) = msg.keepalive_reply()? {
            out.push(reply);
            if let Some(idx) = idx.filter(|&i| self.calls[i].refer.is_some()) {
                if let Ok(Some(progress)) = parse_refer_notify(&msg) {
                    let code = match progress {
                        TransferProgress::Trying(n)
                        | TransferProgress::Succeeded(n)
                        | TransferProgress::Failed(n) => n,
                    };
                    let orig_id = self.calls[idx].id.clone();
                    (self.update)(SessionUpdate::TransferProgress {
                        call_id: orig_id,
                        code,
                    });
                    let consult_id = if code >= 200 {
                        self.calls[idx].refer.take().and_then(|(_, _, c)| c)
                    } else {
                        None
                    };
                    if (200..300).contains(&code) {
                        out.push(self.calls[idx].dialog.build_bye(&branch()?)?);
                        self.end_at(idx, EndReason::Local);
                        if let Some(cid) = consult_id {
                            if let Some(cidx) = self.find_id(&cid) {
                                out.push(self.calls[cidx].dialog.build_bye(&branch()?)?);
                                self.end_at(cidx, EndReason::Local);
                            }
                        }
                    }
                }
            }
            return Ok(());
        }
        if msg.method() == Some("INVITE") && idx.is_none() {
            if self.calls.len() >= MAX_CALLS {
                out.push(msg.reply(486, "Busy Here")?);
                return Ok(());
            }
            let tag = rand_hex()?;
            let local_contact = contact(&account.preview().extension, ip, port);
            let ringing = msg
                .reply_with_tag(180, "Ringing", &tag)?
                .header("Contact", &local_contact)?;
            let from = msg.get("From").ok_or(Error::Sip)?;
            let remote_uri = from
                .split_once('<')
                .map_or(from, |(_, v)| v)
                .split(['>', ';'])
                .next()
                .unwrap_or("")
                .to_owned();
            let display = from
                .split_once('<')
                .map(|(name, _)| name.trim().trim_matches('"').to_owned())
                .filter(|s| !s.is_empty());
            let dialog = Dialog {
                call_id: wire_id.into(),
                local_aor_with_tag: ringing.get("To").ok_or(Error::Sip)?.into(),
                remote_aor_with_tag: from.into(),
                remote_target: parse_contact_uri(&msg).unwrap_or_else(|| remote_uri.clone()),
                local_contact,
                local_ip: ip,
                sip_port: port,
                cseq: 0,
            };
            out.push(msg.reply_with_tag(100, "Trying", &tag)?);
            out.push(ringing);
            let id = rand_hex()?;
            (self.update)(SessionUpdate::IncomingCall {
                call_id: id.clone(),
                remote_uri,
                display,
            });
            self.calls.push(Call {
                id,
                dialog,
                phase: Phase::Incoming(msg, tag),
                sdp: String::new(),
                held: false,
                muted: false,
                media: None,
                invite: None,
                refer: None,
                deadline: Some(now + Duration::from_secs(60)),
            });
            return Ok(());
        }
        let Some(idx) = idx else {
            if matches!(msg.method(), Some("BYE" | "CANCEL")) {
                out.push(msg.reply(481, "No Dialog")?)
            }
            return Ok(());
        };
        let id = self.calls[idx].id.clone();
        let (seq, method) = msg.cseq()?;
        match msg.method() {
            Some("CANCEL") => {
                if let Phase::Incoming(inv, tag) = &self.calls[idx].phase {
                    out.push(msg.reply(200, "OK")?);
                    out.push(inv.reply_with_tag(487, "Request Terminated", tag)?);
                    let reason = if is_answered_elsewhere(&msg) {
                        EndReason::AnsweredElsewhere
                    } else {
                        EndReason::Remote
                    };
                    self.end_at(idx, reason);
                } else {
                    out.push(msg.reply(481, "No Transaction")?)
                }
            }
            Some("BYE") => {
                out.push(msg.reply(200, "OK")?);
                self.end_at(idx, EndReason::Remote);
            }
            Some("ACK") if matches!(self.calls[idx].phase, Phase::AwaitAck(n) if n == seq) => {
                let c = &mut self.calls[idx];
                c.phase = Phase::Talking;
                c.deadline = None;
                let codec = c.media.as_ref().ok_or(Error::Control)?.codec;
                (self.update)(SessionUpdate::CallConnected { call_id: id, codec });
            }
            Some("INVITE") => {
                let c = &mut self.calls[idx];
                if let Phase::Incoming(_, tag) = &c.phase {
                    out.push(
                        msg.reply_with_tag(180, "Ringing", tag)?
                            .header("Contact", &c.dialog.local_contact)?,
                    );
                } else if matches!(c.phase, Phase::Talking | Phase::AwaitAck(_)) {
                    let answer = std::str::from_utf8(msg.body()).ok().and_then(|offer| {
                        let (_, sdp) = negotiate(account)
                            .ok()?
                            .answer(offer, local_media(ip), None)
                            .ok()?;
                        Some((offer, sdp))
                    });
                    if let Some((offer, sdp)) = answer {
                        if let Some(m) = &mut c.media {
                            if let Ok(peer) = endpoint(offer) {
                                m.peer = peer;
                            }
                            let remote_held = offer
                                .lines()
                                .any(|l| matches!(l.trim(), "a=sendonly" | "a=inactive"));
                            m.engine.set_remote_hold(remote_held || c.held);
                        }
                        c.sdp = sdp.to_string();
                        out.push(
                            msg.reply(200, "OK")?
                                .header("Contact", &c.dialog.local_contact)?
                                .with_body("application/sdp", sdp.as_bytes())?,
                        );
                    } else {
                        out.push(msg.reply(488, "Not Acceptable Here")?);
                    }
                } else {
                    out.push(msg.reply(488, "Not Acceptable Here")?)
                }
            }
            None if method == "REFER"
                && seq == self.calls[idx].dialog.cseq
                && self.calls[idx]
                    .refer
                    .as_ref()
                    .is_some_and(|(b, _, _)| msg.matches_via_branch(b)) =>
            {
                let code = msg.status().ok_or(Error::Sip)?;
                if code >= 300 {
                    self.calls[idx].refer = None;
                }
                // A 2xx accepts the subscription. Only the NOTIFY sipfrag is final.
                (self.update)(SessionUpdate::TransferProgress {
                    call_id: id,
                    code: if (200..300).contains(&code) {
                        202
                    } else {
                        code
                    },
                });
            }
            None if method == "INVITE" && seq == self.calls[idx].dialog.cseq => {
                let code = msg.status().ok_or(Error::Sip)?;
                let Some(tx) = self.calls[idx].invite.as_ref() else {
                    if (200..300).contains(&code) {
                        out.push(self.calls[idx].dialog.build_ack(seq, &branch()?)?)
                    }
                    return Ok(());
                };
                if !msg.matches_via_branch(&tx.branch) {
                    return Ok(());
                }
                if code < 200 {
                    if matches!(code, 180 | 183) && tx.hold.is_none() {
                        (self.update)(SessionUpdate::CallRinging { call_id: id });
                    }
                    return Ok(());
                }
                let tx = self.calls[idx].invite.take().ok_or(Error::Sip)?;
                let mut ack = self.calls[idx].dialog.clone();
                ack.remote_aor_with_tag = msg.get("To").ok_or(Error::Sip)?.to_owned();
                if code >= 300 {
                    out.push(ack.build_ack(seq, &tx.branch)?);
                    if matches!(code, 401 | 407)
                        && !tx.challenge
                        && !matches!(self.calls[idx].phase, Phase::Cancelling)
                    {
                        let auth = creds.authorization(
                            &msg,
                            "INVITE",
                            &self.calls[idx].dialog.remote_target,
                            &rand_hex()?,
                            1,
                        )?;
                        out.push(self.calls[idx].invite(Some(auth), tx.hold, now)?);
                    } else if tx.hold.is_some() {
                        let c = &mut self.calls[idx];
                        if let Some(m) = &mut c.media {
                            m.engine.set_remote_hold(c.held);
                        }
                        (self.update)(SessionUpdate::CallHeld {
                            call_id: id,
                            held: c.held,
                        });
                    } else {
                        self.end_at(idx, EndReason::Rejected(code));
                    }
                    return Ok(());
                }
                if let Some(uri) = parse_contact_uri(&msg) {
                    ack.remote_target = uri;
                }
                self.calls[idx].dialog = ack;
                out.push(self.calls[idx].dialog.build_ack(seq, &branch()?)?);
                if matches!(self.calls[idx].phase, Phase::Cancelling) {
                    out.push(self.calls[idx].dialog.build_bye(&branch()?)?);
                    self.end_at(idx, EndReason::Local);
                    return Ok(());
                }
                let answer = std::str::from_utf8(msg.body()).map_err(|_| Error::Sip)?;
                if let Some(held) = tx.hold {
                    let c = &mut self.calls[idx];
                    c.held = held;
                    if let Some(m) = &mut c.media {
                        m.engine.set_remote_hold(held);
                        if !held {
                            if let Ok(peer) = endpoint(answer) {
                                m.peer = peer;
                            }
                        }
                    }
                    (self.update)(SessionUpdate::CallHeld { call_id: id, held });
                } else {
                    let prepared = negotiate(account)?
                        .accept_answer(answer, None)
                        .map_err(|_| Error::Sip)
                        .and_then(|n| Media::new(n, answer, self.live_audio, &self.route, now));
                    let Ok(mut media) = prepared else {
                        out.push(self.calls[idx].dialog.build_bye(&branch()?)?);
                        self.end_at(idx, EndReason::Rejected(488));
                        return Ok(());
                    };
                    let codec = media.codec;
                    let c = &mut self.calls[idx];
                    media.engine.set_local_mute(c.muted);
                    c.media = Some(media);
                    c.phase = Phase::Talking;
                    (self.update)(SessionUpdate::CallConnected { call_id: id, codec });
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn tick(&mut self, now: Duration) -> Result<Vec<TickOut>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.calls.len() {
            let expired = self.calls[i].deadline.is_some_and(|t| t <= now)
                || self.calls[i]
                    .invite
                    .as_ref()
                    .is_some_and(|t| t.deadline <= now);
            if expired {
                let response = match &self.calls[i].phase {
                    Phase::Incoming(inv, tag) => Some(inv.reply_with_tag(480, "No Answer", tag)?),
                    Phase::Dialing => Some(self.calls[i].cancel()?),
                    Phase::Talking | Phase::AwaitAck(_) => {
                        Some(self.calls[i].dialog.build_bye(&branch()?)?)
                    }
                    _ => None,
                };
                self.end_at(i, EndReason::Timeout);
                if let Some(msg) = response {
                    out.push(TickOut::Sip(msg));
                }
                continue;
            }
            if self.calls[i]
                .refer
                .as_ref()
                .is_some_and(|(_, until, _)| *until <= now)
            {
                self.calls[i].refer = None;
                (self.update)(SessionUpdate::TransferProgress {
                    call_id: self.calls[i].id.clone(),
                    code: 408,
                });
            }
            let c = &mut self.calls[i];
            if let Some(m) = c
                .media
                .as_mut()
                .filter(|m| now >= m.next && matches!(c.phase, Phase::Talking))
            {
                m.next = m.next.saturating_add(Duration::from_millis(20));
                if m.next <= now {
                    m.next = now + Duration::from_millis(20);
                }
                let ms = now.as_millis() as u64;
                let rtp = m.engine.tick_tx(ms).map_err(|_| Error::Control)?;
                m.engine.tick_rx(ms).map_err(|_| Error::Control)?;
                let status = m.engine.snapshot(ms).rx.status;
                if m.last.as_ref() != Some(&status) {
                    m.last = Some(m.engine.snapshot(ms).rx.status);
                    (self.update)(SessionUpdate::CallMedia {
                        call_id: c.id.clone(),
                        status,
                    });
                }
                if !c.held {
                    out.push(TickOut::Media(
                        wrap_tunnel_rtp0(m.peer, rtp.strip_prefix(b"RTP0").ok_or(Error::Control)?)
                            .map_err(|_| Error::Control)?,
                    ));
                }
            }
            i += 1;
        }
        Ok(out)
    }

    pub(super) fn online<F: FnMut(Event), C: Control, U: Datagram>(
        &mut self,
        t: &mut Tunnel<'_, F, C, U>,
        sip: &mut RegistrationMachine,
        ctx: Context<'_>,
        buf: &mut Zeroizing<Vec<u8>>,
        queue: &mut VecDeque<Frame>,
    ) -> Result<()> {
        t.stream.sock.timeout(Duration::from_millis(5))?;
        (self.update)(SessionUpdate::Registered);
        let mut out = Vec::new();
        let mut renewal = None;
        let mut last_wall = SystemTime::now();
        let mut last_wall_check = t.start.elapsed();
        loop {
            let now = t.start.elapsed();
            if now.saturating_sub(last_wall_check) >= Duration::from_secs(1) {
                let wall_now = SystemTime::now();
                let mono_delta = now.saturating_sub(last_wall_check);
                if let Ok(wall_delta) = wall_now.duration_since(last_wall) {
                    if wall_delta > mono_delta + Duration::from_secs(15) {
                        return Err(Error::Timeout);
                    }
                }
                last_wall = wall_now;
                last_wall_check = now;
            }
            let ms = now.as_millis() as u64;
            t.poll_udp(buf);
            if let Some(f) = t.session.keepalive(now) {
                t.write(f)?
            }
            if self.stop.load(Ordering::Acquire) {
                for m in self.hangup_all(now)? {
                    t.write_sip(m)?
                }
                self.end_all(EndReason::Local);
                return Ok(());
            }
            let mut processed = 0;
            for _ in 0..16 {
                let Ok(cmd) = self.rx.try_recv() else { break };
                processed += 1;
                if let Some(msg) = self.command(cmd, ctx, now)? {
                    t.write_sip(msg)?
                }
            }
            for item in self.tick(now)? {
                match item {
                    TickOut::Sip(m) => t.write_sip(m)?,
                    TickOut::Media(frame) => t.write(frame)?,
                }
            }
            if renewal.is_some_and(|deadline| now >= deadline) {
                return Err(Error::Timeout);
            }
            let mut action = sip.tick(ms)?;
            if action == Action::Ignored {
                // Never wait on the socket while decoded frames or TLS plaintext remain.
                #[cfg(unix)]
                if queue.is_empty() && t.stream.conn.wants_read() {
                    let mut due = t.session.keepalive_deadline();
                    for d in [
                        renewal,
                        t.challenge_until,
                        sip.next_deadline_ms().map(Duration::from_millis),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        due = due.min(d);
                    }
                    for c in &self.calls {
                        for d in [
                            c.deadline,
                            c.invite.as_ref().map(|v| v.deadline),
                            c.refer.as_ref().map(|v| v.1),
                            c.media
                                .as_ref()
                                .filter(|_| matches!(c.phase, Phase::Talking))
                                .map(|m| m.next),
                        ]
                        .into_iter()
                        .flatten()
                        {
                            due = due.min(d);
                        }
                    }
                    let udp = t
                        .udp
                        .as_ref()
                        .filter(|_| t.challenge_until.is_some() || t.session.udp_active())
                        .map(|s| s.as_fd());
                    let timeout = if processed == 16 {
                        Duration::ZERO
                    } else {
                        due.saturating_sub(t.start.elapsed())
                    };
                    if !self.waiter.readable(t.stream.sock.as_fd(), udp, timeout)? {
                        continue;
                    }
                }
                let Some(frame) = t.next_frame(buf, queue)? else {
                    continue;
                };
                // Waiting can span a keepalive interval. Timestamp the received frame, not the wait.
                let now = t.start.elapsed();
                let ms = now.as_millis() as u64;
                t.session.note_activity(now);
                match frame.tag() {
                    Tag::Rtp0 => {
                        if let Ok((src_addr, rtp)) = unwrap_tunnel_rtp0(frame.payload()) {
                            let target_idx = self
                                .calls
                                .iter()
                                .position(|c| c.media.as_ref().is_some_and(|m| m.peer == src_addr))
                                .or_else(|| {
                                    self.calls.iter().position(|c| {
                                        matches!(c.phase, Phase::Talking)
                                            && !c.held
                                            && c.media.is_some()
                                    })
                                })
                                .or_else(|| self.calls.iter().position(|c| c.media.is_some()));
                            if let Some(m) = target_idx.and_then(|i| self.calls[i].media.as_mut()) {
                                if rtp.len() <= buf.len() - 4 {
                                    buf[..4].copy_from_slice(b"RTP0");
                                    buf[4..4 + rtp.len()].copy_from_slice(rtp);
                                    let _ = m.engine.on_rx_datagram(&buf[..4 + rtp.len()], ms);
                                }
                            }
                        }
                    }
                    Tag::Sip0 => {
                        let msg = Message::from_frame(&frame)?;
                        action = sip.receive(&msg, ms)?;
                        if msg.cseq()?.1 != "REGISTER" {
                            let result = self.sip(msg, ctx, now, &mut out);
                            for msg in out.drain(..) {
                                t.write_sip(msg)?
                            }
                            result?;
                        }
                    }
                    _ => action = t.dispatch(frame, sip)?,
                }
            }
            match action {
                Action::Send(m) => {
                    renewal = Some(now + LIMIT);
                    t.write_sip(m)?
                }
                Action::Online { .. } => {
                    renewal = None;
                    (t.report)(Event::Renewed);
                }
                Action::Failed(code) => return Err(Error::Rejected(code)),
                Action::Reconfigure => return Err(Error::Reconfigure),
                Action::Expired | Action::Offline => return Err(Error::Expired),
                Action::Ignored => {}
            }
        }
    }
}

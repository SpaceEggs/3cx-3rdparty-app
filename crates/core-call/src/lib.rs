#![forbid(unsafe_code)]
//! Single-owner reducer. Hosts feed monotonic milliseconds and execute returned
//! effects in order, outside the reducer. SIP callbacks must identify their transaction.
mod transfer;
pub use core_model::{
    AccountId, CallDirection, CallId, CallPhase, CallSummary, HoldState, TransferMode,
    TransferState,
};
use core_model::{EngineError, EventEnvelope};
use std::collections::{HashMap, HashSet};
pub use transfer::transfer_notify;
use CallPhase::*;
use HoldState::*;

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidTarget;

/// Bare whitespace between two complete-looking numbers is ambiguous.
/// Accept common grouped national and international formats.
pub fn sanitize_target(raw: &str) -> Result<String, InvalidTarget> {
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(InvalidTarget);
    }
    let mut out = String::new();
    let mut paren = None;
    for c in raw.chars() {
        match c {
            '0'..='9' | '*' | '#' => out.push(c),
            '+' if out.is_empty() => out.push(c),
            '(' if paren.is_none() => paren = Some(out.len()),
            ')' if paren.take().is_some_and(|start| start < out.len()) => (),
            '-' => (),
            c if c.is_whitespace() => (),
            _ => return Err(InvalidTarget),
        }
    }
    if paren.is_some() || out.is_empty() || out == "+" {
        return Err(InvalidTarget);
    }
    // Hyphens alone are formatting. At a whitespace boundary, count
    // individual groups so e.g. (212) 555-0199 remains one target.
    if raw.split_whitespace().count() > 1 {
        let groups: Vec<_> = raw
            .split(|c: char| c.is_whitespace() || c == '-')
            .filter(|g| !g.is_empty())
            .map(|g| g.chars().filter(char::is_ascii_digit).count())
            .collect();
        let grouped = matches!(
            groups.as_slice(),
            [3, 4] | [1..=4, 3..=4, 4] | [1..=3, 1..=4, 3..=4, 4]
        );
        if !grouped && groups.windows(2).any(|p| p[0] >= 3 && p[1] >= 3) {
            return Err(InvalidTarget);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Busy,
    Declined,
    NoAnswer,
    NetworkFailed,
    Cancelled,
    AnsweredElsewhere,
    Hangup,
    Transferred,
    TransferFailed,
    InviteTimeout,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Changed(CallSummary),
    Failed(EngineError),
    Ring(CallId),
    StopRing(CallId),
    Ringback(CallId, bool),
    Invite(CallId, String),
    Answer(CallId),
    Reject(CallId, u16),
    Busy(String, u16),
    Ack(CallId),
    /// Cancel the pending INVITE. The transaction layer queues CANCEL until
    /// the first provisional response if none has arrived.
    Cancel(CallId),
    Bye(CallId),
    /// Atomically gate capture for this dialog. The host must apply before signaling.
    Microphone(CallId, bool),
    Renegotiate(CallId, bool, u64),
    Dtmf(CallId, char),
    Route(CallId, String),
    Refer(CallId, String, u64),
    Replace(CallId, CallId, u64),
    VerifyBridge(CallId, CallId, u64),
    QueryTransfer(CallId, u64),
    VerifyDialogMedia(CallId, u64),
    /// Stop all audio, timers, notifications, and system UI exactly once.
    Release(CallId, EndReason, u64),
}
pub type Event = EventEnvelope<Effect>;
pub enum Command {
    Dial(AccountId, String),
    Answer(CallId),
    Decline(CallId),
    End(CallId),
    Mute(CallId, bool),
    Hold(CallId, bool),
    Dtmf(CallId, char),
    Route(CallId, String),
    Blind(CallId, String),
    Consult(CallId, AccountId, String),
    Complete(CallId, CallId),
    CancelConsult(CallId, CallId),
}
/// The verified correlation key is account-scoped and must never be a caller number.
pub struct Incoming {
    pub account: AccountId,
    pub key: String,
    pub dialog_id: Option<String>,
    pub system_call_id: Option<String>,
    pub push_call_id: Option<String>,
}
pub enum ExternalId {
    Dialog(String),
    System(String),
    Push(String),
}
impl ExternalId {
    fn slot<'a>(&self, c: &'a mut Call) -> &'a mut Option<String> {
        match self {
            Self::Dialog(_) => &mut c.dialog_id,
            Self::System(_) => &mut c.system_call_id,
            Self::Push(_) => &mut c.push_call_id,
        }
    }
    fn value(&self) -> &str {
        match self {
            Self::Dialog(v) | Self::System(v) | Self::Push(v) => v,
        }
    }
}
pub enum Input {
    Command(String, Command),
    Incoming(Incoming),
    Bind(CallId, ExternalId),
    AnsweredElsewhere(AccountId, String),
    CallerCancel(AccountId, String),
    /// Initial INVITE status and whether early media is usable.
    InviteResponse(CallId, u16, bool),
    Confirmed(CallId),
    RemoteEnd(CallId),
    NetworkFailure(CallId),
    /// Expiration reported by the host or ringing transaction timer.
    Expired(AccountId, String),
    RemoteHold(CallId, bool),
    HoldResponse(CallId, u64, u16),
    Interrupted,
    InterruptionEnded,
    ReferResponse(CallId, u64, u16),
    TransferResult(CallId, u64, bool),
    /// Result of checking bidirectional B-C media for the transfer generation.
    BridgeVerified(CallId, CallId, u64, bool),
    Handoff,
    Registered(AccountId),
    /// Recovery generation, original dialog verified, media verified.
    Verified(CallId, u64, bool, bool),
    /// Advance deadlines even when the network is silent.
    Tick,
}
#[derive(Clone)]
enum AfterHold {
    None,
    Answer(CallId),
    Consult(String),
}
struct Negotiation {
    seq: u64,
    hold: bool,
    after: AfterHold,
}
pub struct Call {
    pub summary: CallSummary,
    pub dialog_id: Option<String>,
    pub system_call_id: Option<String>,
    pub push_call_id: Option<String>,
    pub result: Option<EndReason>,
    pub ringback: bool,
    key: Option<String>,
    connected: Option<u64>,
    ended: Option<u64>,
    answer_by: Option<u64>,
    cancelled: bool,
    local_hold: bool,
    remote_hold: bool,
    negotiation: Option<Negotiation>,
    recovery: Option<(u64, u64)>,
    transfer: Option<u64>,
    query_at: Option<u64>,
    verifying: bool,
    interrupted: bool,
}
impl Call {
    pub fn duration_ms(&self, now: u64) -> u64 {
        self.connected
            .map_or(0, |t| self.ended.unwrap_or(now).saturating_sub(t))
    }
    pub fn mic_enabled(&self) -> bool {
        self.summary.phase == Connected
            && !self.summary.muted
            && self.summary.hold == Active
            && !self.interrupted
    }
    fn update_hold(&mut self) {
        self.summary.hold = match (&self.negotiation, self.local_hold, self.remote_hold) {
            (Some(n), _, _) => {
                if n.hold {
                    Holding
                } else {
                    Resuming
                }
            }
            (_, true, true) => BothHeld,
            (_, true, false) => Held,
            (_, false, true) => RemoteHeld,
            _ => Active,
        }
    }
    fn live(&self) -> bool {
        self.summary.phase != Ended
    }
    fn owns_audio(&self) -> bool {
        self.live() && !self.local_hold && self.summary.phase != Ringing
            || self.summary.hold == Resuming
    }
}
#[derive(Default)]
pub struct CallManager {
    calls: HashMap<CallId, Call>,
    requests: HashSet<String>,
    ready: HashSet<AccountId>,
    tombstones: HashMap<(AccountId, String), u64>,
    now: u64,
    seq: u64,
    revision: u64,
    request: Option<String>,
    events: Vec<Event>,
    interrupted: bool,
}
impl CallManager {
    pub fn set_preflight(&mut self, account: AccountId, registered: bool, audio: bool) {
        if registered && audio {
            self.ready.insert(account);
        } else {
            self.ready.remove(&account);
        }
    }
    pub fn call(&self, id: &CallId) -> Option<&Call> {
        self.calls.get(id)
    }
    pub fn snapshot(&self) -> (u64, Vec<CallSummary>) {
        (
            self.revision,
            self.calls
                .values()
                .filter(|c| c.live())
                .map(|c| c.summary.clone())
                .collect(),
        )
    }
    fn next_id(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
    fn emit(&mut self, payload: Effect) {
        self.revision += 1;
        self.events.push(Event {
            revision: self.revision,
            request_id: self.request.clone(),
            payload,
        });
    }
    fn changed(&mut self, id: &CallId) {
        self.emit(Effect::Changed(self.calls[id].summary.clone()))
    }
    fn gate(&mut self, id: &CallId) {
        self.emit(Effect::Microphone(id.clone(), self.calls[id].mic_enabled()))
    }
    fn fail(&mut self, code: &str) {
        self.emit(Effect::Failed(EngineError {
            code: code.into(),
            retryable: code != "invalid_target",
            user_action: match code {
                "preflight" => "Check registration and audio access",
                "invalid_target" => "Enter a single number",
                _ => "Check call state",
            }
            .into(),
            diag_id: getrandom::u64()
                .map(|n| format!("{n:016x}"))
                .unwrap_or_default(),
        }))
    }
    fn allocate(
        &mut self,
        account_id: AccountId,
        direction: CallDirection,
        phase: CallPhase,
    ) -> CallId {
        let serial = self.next_id();
        let call_id = CallId(format!(
            "call-{:016x}-{serial}",
            getrandom::u64().unwrap_or_default()
        ));
        let summary = CallSummary {
            account_id,
            call_id: call_id.clone(),
            direction,
            phase,
            hold: Active,
            muted: false,
            transfer_mode: None,
            transfer_state: TransferState::Idle,
            consult_call_id: None,
        };
        self.calls.insert(
            call_id.clone(),
            Call {
                summary,
                dialog_id: None,
                system_call_id: None,
                push_call_id: None,
                key: None,
                connected: None,
                ended: None,
                result: None,
                ringback: false,
                answer_by: None,
                cancelled: false,
                local_hold: false,
                remote_hold: false,
                negotiation: None,
                recovery: None,
                transfer: None,
                query_at: None,
                verifying: false,
                interrupted: false,
            },
        );
        call_id
    }
    fn count(&self) -> usize {
        self.calls.values().filter(|c| c.live()).count()
    }
    fn owner(&self, except: &CallId) -> Option<CallId> {
        self.calls
            .iter()
            .find(|(i, c)| *i != except && c.owns_audio())
            .map(|(i, _)| i.clone())
    }
    fn dial(&mut self, a: AccountId, target: String) -> Option<CallId> {
        if !self.ready.contains(&a)
            || self.interrupted
            || self.count() >= 2
            || self.calls.values().any(Call::owns_audio)
        {
            self.fail("preflight");
            return None;
        }
        let id = self.allocate(a, CallDirection::Outgoing, Dialing);
        self.changed(&id);
        self.emit(Effect::Invite(id.clone(), target));
        Some(id)
    }
    fn find(&self, a: &AccountId, key: &str) -> Option<CallId> {
        self.calls
            .iter()
            .find(|(_, c)| &c.summary.account_id == a && c.key.as_deref() == Some(key))
            .map(|(i, _)| i.clone())
    }
    pub fn lookup(&self, a: &AccountId, external: &ExternalId) -> Option<CallId> {
        self.calls
            .iter()
            .find(|(_, c)| {
                let value = match external {
                    ExternalId::Dialog(_) => &c.dialog_id,
                    ExternalId::System(_) => &c.system_call_id,
                    ExternalId::Push(_) => &c.push_call_id,
                };
                &c.summary.account_id == a && value.as_deref() == Some(external.value())
            })
            .map(|(i, _)| i.clone())
    }
    fn bind(&mut self, id: &CallId, external: ExternalId) {
        let Some(c) = self.calls.get(id).filter(|c| c.live()) else {
            return;
        };
        if external.value().is_empty()
            || self
                .lookup(&c.summary.account_id, &external)
                .is_some_and(|i| i != *id)
        {
            return self.fail("identity");
        }
        let slot = external.slot(self.calls.get_mut(id).unwrap());
        if slot.as_deref().is_some_and(|s| s != external.value()) {
            return self.fail("identity");
        }
        *slot = Some(external.value().into());
        if matches!(external, ExternalId::Dialog(_)) && self.calls[id].answer_by.is_some() {
            self.answer(id);
        }
    }
    fn incoming(&mut self, msg: Incoming) {
        let Incoming {
            account,
            key,
            dialog_id,
            system_call_id,
            push_call_id,
        } = msg;
        if key.is_empty()
            || dialog_id.is_none() && push_call_id.is_none()
            || [&dialog_id, &system_call_id, &push_call_id]
                .iter()
                .any(|v| v.as_ref().is_some_and(String::is_empty))
        {
            return self.fail("identity");
        }
        if self
            .tombstones
            .contains_key(&(account.clone(), key.clone()))
        {
            return;
        }
        let existing = self.find(&account, &key);
        let bindings = [
            dialog_id.clone().map(ExternalId::Dialog),
            system_call_id.clone().map(ExternalId::System),
            push_call_id.clone().map(ExternalId::Push),
        ];
        for external in bindings.iter().flatten() {
            if let Some(bound) = self.lookup(&account, external) {
                if Some(bound) != existing {
                    return self.fail("identity");
                }
            }
        }
        let fresh = existing.is_none();
        if fresh && self.count() >= 2 {
            if let Some(dialog) = dialog_id {
                self.tombstones
                    .insert((account, key), self.now.saturating_add(60000));
                self.emit(Effect::Busy(dialog, 486))
            }
            return;
        }
        let id =
            existing.unwrap_or_else(|| self.allocate(account, CallDirection::Incoming, Ringing));
        let c = self.calls.get_mut(&id).unwrap();
        if !c.live() {
            return;
        }
        if c.dialog_id.is_some() && dialog_id.is_some() && c.dialog_id != dialog_id {
            return self.fail("identity");
        }
        c.key = Some(key);
        if c.dialog_id.is_none() {
            c.dialog_id = dialog_id
        }
        if c.system_call_id.is_none() {
            c.system_call_id = system_call_id
        }
        if c.push_call_id.is_none() {
            c.push_call_id = push_call_id
        }
        let answer = c.answer_by.is_some() && c.dialog_id.is_some();
        if fresh {
            self.changed(&id);
            self.emit(Effect::Ring(id.clone()))
        }
        if answer {
            self.answer(&id)
        }
    }
    fn answer(&mut self, id: &CallId) {
        let Some(c) = self
            .calls
            .get_mut(id)
            .filter(|c| c.summary.phase == Ringing)
        else {
            return;
        };
        if self.interrupted {
            return self.fail("interrupted");
        }
        if c.dialog_id.is_none() {
            if c.answer_by.is_none() {
                c.answer_by = Some(self.now.saturating_add(10000));
                self.emit(Effect::StopRing(id.clone()))
            }
            return;
        }
        c.answer_by = None;
        if let Some(first) = self.owner(id) {
            if matches!(&self.calls[&first].negotiation, Some(Negotiation { after: AfterHold::Answer(i), .. }) if i == id)
            {
                return;
            }
            self.hold(&first, true, AfterHold::Answer(id.clone()));
            return;
        }
        self.calls.get_mut(id).unwrap().summary.phase = Answering;
        self.emit(Effect::StopRing(id.clone()));
        self.changed(id);
        self.emit(Effect::Answer(id.clone()))
    }
    fn connect(&mut self, id: &CallId) {
        self.ringback(id, false);
        let c = self.calls.get_mut(id).unwrap();
        c.summary.phase = Connected;
        c.connected = Some(self.now);
        c.interrupted = self.interrupted;
        self.changed(id);
        self.gate(id);
        if self.interrupted {
            self.hold(id, true, AfterHold::None)
        }
    }
    fn ringback(&mut self, id: &CallId, on: bool) {
        let c = self.calls.get_mut(id).unwrap();
        if c.ringback != on {
            c.ringback = on;
            self.emit(Effect::Ringback(id.clone(), on))
        }
    }
    fn response(&mut self, id: &CallId, code: u16, usable: bool) {
        let Some(c) = self
            .calls
            .get(id)
            .filter(|c| c.summary.direction == CallDirection::Outgoing)
        else {
            return;
        };
        if (200..300).contains(&code) {
            let cancelled = c.cancelled;
            let phase = c.summary.phase;
            self.emit(Effect::Ack(id.clone()));
            if cancelled {
                self.calls.get_mut(id).unwrap().cancelled = false;
                self.emit(Effect::Bye(id.clone()))
            } else if matches!(phase, Dialing | EarlyMedia) {
                self.connect(id)
            }
            return;
        }
        // The INVITE transaction still needs an ACK after local teardown.
        if c.cancelled && (300..=699).contains(&code) {
            self.emit(Effect::Ack(id.clone()));
            return;
        }
        if !matches!(c.summary.phase, Dialing | EarlyMedia) {
            return;
        }
        match code {
            180 if c.summary.phase != EarlyMedia => self.ringback(id, true),
            183 if usable => {
                self.ringback(id, false);
                self.calls.get_mut(id).unwrap().summary.phase = EarlyMedia;
                self.changed(id)
            }
            300..=699 => {
                self.emit(Effect::Ack(id.clone()));
                self.finish(
                    id,
                    match code {
                        486 | 600 => EndReason::Busy,
                        403 | 603 => EndReason::Declined,
                        408 | 480 => EndReason::NoAnswer,
                        487 => EndReason::Cancelled,
                        _ => EndReason::NetworkFailed,
                    },
                )
            }
            _ => (),
        }
    }

    fn terminate(&mut self, id: &CallId, reason: EndReason) {
        let Some(c) = self.calls.get_mut(id).filter(|c| c.live()) else {
            return;
        };
        match c.summary.phase {
            Dialing | EarlyMedia => {
                c.cancelled = true;
                self.emit(Effect::Cancel(id.clone()))
            }
            Ringing => {
                if c.dialog_id.is_some() {
                    self.emit(Effect::Reject(id.clone(), 603))
                }
            }
            _ => self.emit(Effect::Bye(id.clone())),
        }
        self.finish(id, reason)
    }
    fn finish(&mut self, id: &CallId, mut reason: EndReason) {
        let Some(c) = self.calls.get_mut(id).filter(|c| c.live()) else {
            return;
        };
        if c.transfer.is_some() {
            c.summary.transfer_state = TransferState::Failed;
            c.summary.consult_call_id = None;
            if c.summary.transfer_mode == Some(TransferMode::Blind) && reason == EndReason::Hangup {
                reason = EndReason::TransferFailed
            }
        }
        c.summary.phase = Ended;
        c.ended = Some(self.now);
        c.result = Some(reason);
        c.answer_by = None;
        c.negotiation = None;
        c.update_hold();
        c.recovery = None;
        c.transfer = None;
        c.query_at = None;
        c.verifying = false;
        let duration = c.duration_ms(self.now);
        if let Some(key) = &c.key {
            self.tombstones.insert(
                (c.summary.account_id.clone(), key.clone()),
                self.now.saturating_add(60000),
            );
        }
        self.ringback(id, false);
        self.gate(id);
        self.changed(id);
        self.emit(Effect::Release(id.clone(), reason, duration));
        self.consult_ended(id);
    }
    fn hold(&mut self, id: &CallId, hold: bool, after: AfterHold) {
        let Some(c) = self.calls.get(id) else {
            return self.fail("unknown_call");
        };
        if c.summary.phase != Connected
            || c.negotiation.is_some()
            || (c.local_hold == hold && (hold || !c.interrupted))
            || !hold && (self.interrupted || self.owner(id).is_some())
        {
            return self.fail("hold_unavailable");
        }
        let seq = self.next_id();
        let c = self.calls.get_mut(id).unwrap();
        c.negotiation = Some(Negotiation { seq, hold, after });
        c.update_hold();
        self.gate(id);
        self.changed(id);
        self.emit(Effect::Renegotiate(id.clone(), hold, seq))
    }
    fn hold_result(&mut self, id: &CallId, seq: u64, code: u16) {
        let Some(c) = self.calls.get_mut(id).filter(|c| {
            c.summary.phase == Connected && c.negotiation.as_ref().is_some_and(|n| n.seq == seq)
        }) else {
            return;
        };
        if code < 200 {
            return;
        }
        let op = c.negotiation.take().unwrap();
        if code == 200 {
            c.local_hold = op.hold;
            if !op.hold && !self.interrupted {
                c.interrupted = false
            }
        }
        c.update_hold();
        self.changed(id);
        self.gate(id);
        if code != 200 {
            if matches!(op.after, AfterHold::Consult(_)) {
                self.transfer_state(id, TransferState::Failed)
            }
            return self.fail("hold_failed");
        }
        if self.interrupted && !op.hold {
            return self.hold(id, true, AfterHold::None);
        }
        match op.after {
            AfterHold::Answer(second) => {
                if self
                    .calls
                    .get(&second)
                    .is_some_and(|c| c.summary.phase == Ringing)
                {
                    self.answer(&second)
                } else if !self.interrupted {
                    self.hold(id, false, AfterHold::None)
                }
            }
            AfterHold::Consult(target) => self.dial_consult(id, target),
            AfterHold::None => (),
        }
    }
    fn command(&mut self, cmd: Command) {
        use Command::*;
        match cmd {
            Dial(a, t) => match sanitize_target(&t) {
                Ok(t) => {
                    self.dial(a, t);
                }
                Err(_) => self.fail("invalid_target"),
            },
            Answer(i) => self.answer(&i),
            Decline(i)
                if self
                    .calls
                    .get(&i)
                    .is_some_and(|c| c.summary.phase == Ringing) =>
            {
                self.terminate(&i, EndReason::Declined)
            }
            End(i) => {
                let reason = if self.calls.get(&i).is_some_and(|c| c.connected.is_some()) {
                    EndReason::Hangup
                } else {
                    EndReason::Cancelled
                };
                self.terminate(&i, reason)
            }
            Mute(i, on) if self.calls.get(&i).is_some_and(|c| c.live()) => {
                self.calls.get_mut(&i).unwrap().summary.muted = on;
                self.gate(&i);
                self.changed(&i)
            }
            Hold(i, on) if self.calls.get(&i).is_some_and(|c| c.transfer.is_none()) => {
                self.hold(&i, on, AfterHold::None)
            }
            Dtmf(i, d) if "0123456789*#ABCD".contains(d) && self.active(&i) => {
                self.emit(Effect::Dtmf(i, d))
            }
            Route(i, r) if self.active(&i) && !r.is_empty() => self.emit(Effect::Route(i, r)),
            Blind(i, t) => self.transfer(&i, None, t),
            Consult(i, a, t) => self.transfer(&i, Some(a), t),
            Complete(b, c) => self.complete(&b, &c),
            CancelConsult(b, c) => self.cancel_consult(&b, &c),
            _ => self.fail("invalid_state"),
        }
    }
    fn active(&self, i: &CallId) -> bool {
        self.calls.get(i).is_some_and(|c| {
            c.summary.phase == Connected && c.summary.hold == Active && !c.interrupted
        })
    }
    fn live_ids(&self) -> Vec<CallId> {
        self.calls
            .iter()
            .filter(|(_, c)| c.live())
            .map(|(i, _)| i.clone())
            .collect()
    }
    fn timers(&mut self) {
        self.tombstones.retain(|_, t| *t > self.now);
        self.calls
            .retain(|_, c| c.ended.is_none_or(|t| self.now - t < 60000));
        for id in self.live_ids() {
            let c = &self.calls[&id];
            if c.answer_by.is_some_and(|t| self.now >= t) {
                self.finish(&id, EndReason::InviteTimeout)
            } else if c.recovery.is_some_and(|(_, t)| self.now >= t) {
                self.finish(&id, EndReason::NetworkFailed)
            } else if c.query_at.is_some_and(|t| self.now >= t) {
                let c = self.calls.get_mut(&id).unwrap();
                c.query_at = None;
                if let Some(seq) = c.transfer {
                    self.emit(Effect::QueryTransfer(id, seq))
                }
            }
        }
    }
    fn handoff(&mut self) {
        self.ready.clear();
        for i in self.live_ids() {
            let c = &self.calls[&i];
            if c.summary.phase == Recovering {
                continue;
            }
            if c.summary.phase != Connected {
                self.finish(&i, EndReason::NetworkFailed);
                continue;
            }
            let seq = self.next_id();
            let c = self.calls.get_mut(&i).unwrap();
            c.summary.phase = Recovering;
            c.recovery = Some((seq, self.now.saturating_add(10000)));
            if let Some(op) = c.negotiation.take() {
                if matches!(op.after, AfterHold::Consult(_)) {
                    c.transfer = None;
                    c.summary.transfer_state = TransferState::Failed;
                }
                c.update_hold()
            }
            self.gate(&i);
            self.changed(&i);
            self.emit(Effect::VerifyDialogMedia(i, seq))
        }
    }
    /// Both the host and UI use this same command queue. Replayed writes emit no effects.
    pub fn handle(&mut self, now_ms: u64, input: Input) -> Vec<Event> {
        self.now = self.now.max(now_ms);
        self.timers();
        use Input::*;
        match input {
            Command(req, cmd) => {
                if req.is_empty() {
                    self.fail("request_id")
                } else if self.requests.insert(req.clone()) {
                    self.request = Some(req);
                    self.command(cmd);
                    self.request = None
                }
            }
            Incoming(msg) => self.incoming(msg),
            Bind(id, external) => self.bind(&id, external),
            AnsweredElsewhere(a, k) => self.cancel_incoming(a, k, EndReason::AnsweredElsewhere),
            CallerCancel(a, k) => self.cancel_incoming(a, k, EndReason::Cancelled),
            InviteResponse(i, status, early) => self.response(&i, status, early),
            Confirmed(i) => {
                if self
                    .calls
                    .get(&i)
                    .is_some_and(|c| c.summary.phase == Answering)
                {
                    self.connect(&i)
                }
            }
            RemoteEnd(i) => self.finish(&i, EndReason::Hangup),
            NetworkFailure(i) => self.finish(&i, EndReason::NetworkFailed),
            Expired(a, k) => self.cancel_incoming(a, k, EndReason::InviteTimeout),
            RemoteHold(i, on) => {
                if let Some(c) = self
                    .calls
                    .get_mut(&i)
                    .filter(|c| c.summary.phase == Connected)
                {
                    c.remote_hold = on;
                    c.update_hold();
                    self.gate(&i);
                    self.changed(&i)
                }
            }
            HoldResponse(i, seq, status) => self.hold_result(&i, seq, status),
            Interrupted => {
                self.interrupted = true;
                for i in self.live_ids() {
                    let c = self.calls.get_mut(&i).unwrap();
                    c.interrupted = true;
                    let hold =
                        c.summary.phase == Connected && !c.local_hold && c.negotiation.is_none();
                    self.gate(&i);
                    if hold {
                        self.hold(&i, true, AfterHold::None)
                    }
                }
            }
            InterruptionEnded => self.interrupted = false,
            ReferResponse(i, s, status) => {
                if status >= 300 {
                    self.transfer_result(&i, s, false)
                }
            }
            TransferResult(i, s, ok) => self.transfer_result(&i, s, ok),
            BridgeVerified(b, c, s, ok) => self.bridge(&b, &c, s, ok),
            Handoff => self.handoff(),
            Registered(a) => {
                for i in self.live_ids() {
                    let c = &self.calls[&i];
                    if c.summary.account_id == a {
                        if let Some((s, _)) = c.recovery {
                            self.emit(Effect::VerifyDialogMedia(i, s))
                        }
                    }
                }
            }
            Verified(i, s, true, true) => {
                if let Some(c) = self
                    .calls
                    .get_mut(&i)
                    .filter(|c| c.recovery.is_some_and(|(seq, _)| seq == s))
                {
                    c.recovery = None;
                    c.summary.phase = Connected;
                    self.changed(&i);
                    self.gate(&i)
                }
            }
            Verified(..) | Tick => (),
        }
        std::mem::take(&mut self.events)
    }
    fn cancel_incoming(&mut self, a: AccountId, k: String, reason: EndReason) {
        if let Some(i) = self.find(&a, &k) {
            if matches!(self.calls[&i].summary.phase, Ringing | Answering) {
                self.finish(&i, reason)
            }
        } else {
            self.tombstones
                .insert((a, k), self.now.saturating_add(60000));
        }
    }
}
#[cfg(test)]
mod tests;

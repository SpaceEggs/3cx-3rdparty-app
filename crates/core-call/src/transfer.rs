use super::*;
use core_sip::Message;
use TransferState::*;

/// Decode a REFER subscription on a dialog and transaction already matched by
/// the SIP adapter. Provisional sipfrags never establish transfer success.
pub fn transfer_notify(id: CallId, seq: u64, msg: &Message) -> Option<Input> {
    msg.validate().ok()?;
    if msg.method() != Some("NOTIFY")
        || msg.event() != Some("refer")
        || !msg
            .get("Content-Type")?
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("message/sipfrag")
    {
        return None;
    }
    let line = std::str::from_utf8(msg.body()).ok()?.lines().next()?;
    let status = line.strip_prefix("SIP/2.0 ")?.split_once(' ')?.0;
    if status.len() != 3 {
        return None;
    }
    match status.parse::<u16>().ok()? {
        200 => Some(Input::TransferResult(id, seq, true)),
        300..=699 => Some(Input::TransferResult(id, seq, false)),
        _ => None,
    }
}

impl CallManager {
    pub(super) fn transfer_state(&mut self, id: &CallId, state: TransferState) {
        let c = self.calls.get_mut(id).unwrap();
        c.summary.transfer_state = state;
        if matches!(state, Completed | Cancelled | Failed) {
            c.transfer = None;
            c.verifying = false;
            c.query_at = None;
            c.summary.consult_call_id = None;
        }
        self.changed(id)
    }
    pub(super) fn transfer(&mut self, id: &CallId, account: Option<AccountId>, raw: String) {
        let Ok(target) = sanitize_target(&raw) else {
            return self.fail("invalid_target");
        };
        if !self.active(id)
            || self.count() != 1
            || self.calls[id].transfer.is_some()
            || account
                .as_ref()
                .is_some_and(|a| *a != self.calls[id].summary.account_id || !self.ready.contains(a))
        {
            return self.fail("transfer_unavailable");
        }
        let seq = self.next_id();
        let c = self.calls.get_mut(id).unwrap();
        c.transfer = Some(seq);
        if account.is_some() {
            c.summary.transfer_mode = Some(TransferMode::Consultative);
            self.transfer_state(id, Pending);
            self.hold(id, true, AfterHold::Consult(target))
        } else {
            c.summary.transfer_mode = Some(TransferMode::Blind);
            c.query_at = Some(self.now.saturating_add(30000));
            self.transfer_state(id, Pending);
            self.emit(Effect::Refer(id.clone(), target, seq))
        }
    }
    pub(super) fn dial_consult(&mut self, id: &CallId, target: String) {
        let a = self.calls[id].summary.account_id.clone();
        if let Some(other) = self.dial(a, target) {
            self.calls.get_mut(id).unwrap().summary.consult_call_id = Some(other);
            self.transfer_state(id, Consulting)
        } else {
            self.restore(id, Failed)
        }
    }
    fn restore(&mut self, id: &CallId, state: TransferState) {
        self.transfer_state(id, state);
        if self.calls[id].summary.phase == Connected
            && self.calls[id].local_hold
            && !self.interrupted
            && self.owner(id).is_none()
        {
            self.hold(id, false, AfterHold::None)
        }
    }
    pub(super) fn consult_ended(&mut self, id: &CallId) {
        let parent = self
            .calls
            .iter()
            .find(|(_, c)| c.live() && c.summary.consult_call_id.as_ref() == Some(id))
            .map(|(i, _)| i.clone());
        if let Some(b) = parent {
            self.restore(&b, Failed)
        }
    }
    fn paired(&self, b: &CallId, c: &CallId) -> bool {
        let (Some(original), Some(consult)) = (self.calls.get(b), self.calls.get(c)) else {
            return false;
        };
        original.live()
            && consult.live()
            && original.summary.account_id == consult.summary.account_id
            && original.summary.consult_call_id.as_ref() == Some(c)
            && original.transfer.is_some()
    }
    pub fn can_complete(&self, b: &CallId, c: &CallId) -> bool {
        self.paired(b, c)
            && self.calls[b].summary.transfer_state == Consulting
            && self.calls[b].summary.phase == Connected
            && self.calls[b].local_hold
            && self.active(c)
    }
    pub(super) fn complete(&mut self, b: &CallId, c: &CallId) {
        if !self.can_complete(b, c) {
            return self.fail("invalid_pair");
        }
        let original = self.calls.get_mut(b).unwrap();
        original.query_at = Some(self.now.saturating_add(30000));
        let seq = original.transfer.unwrap();
        self.transfer_state(b, Completing);
        self.emit(Effect::Replace(b.clone(), c.clone(), seq))
    }
    pub(super) fn cancel_consult(&mut self, b: &CallId, c: &CallId) {
        if !self.paired(b, c) || self.calls[b].summary.transfer_state != Consulting {
            return self.fail("invalid_pair");
        }
        self.transfer_state(b, Cancelled);
        self.terminate(c, EndReason::Cancelled);
        if !self.interrupted {
            self.hold(b, false, AfterHold::None)
        }
    }
    pub(super) fn transfer_result(&mut self, b: &CallId, seq: u64, ok: bool) {
        let Some(call) = self
            .calls
            .get(b)
            .filter(|x| x.transfer == Some(seq) && !x.verifying)
        else {
            return;
        };
        if call.summary.transfer_mode == Some(TransferMode::Blind) {
            if ok {
                self.transfer_state(b, Completed);
                self.terminate(b, EndReason::Transferred)
            } else {
                self.transfer_state(b, Failed)
            }
        } else if call.summary.transfer_state == Completing {
            let other = call.summary.consult_call_id.clone().unwrap();
            if ok {
                self.calls.get_mut(b).unwrap().verifying = true;
                self.emit(Effect::VerifyBridge(b.clone(), other, seq))
            } else {
                self.terminate(&other, EndReason::TransferFailed)
            }
        }
    }
    pub(super) fn bridge(&mut self, b: &CallId, c: &CallId, seq: u64, ok: bool) {
        if !self.paired(b, c) || self.calls[b].transfer != Some(seq) || !self.calls[b].verifying {
            return;
        }
        if ok {
            self.transfer_state(b, Completed);
            self.terminate(c, EndReason::Transferred);
            self.terminate(b, EndReason::Transferred)
        } else {
            self.terminate(c, EndReason::TransferFailed)
        }
    }
}

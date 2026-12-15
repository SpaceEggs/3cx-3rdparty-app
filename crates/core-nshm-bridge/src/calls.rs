use super::*;
use core_call::EndReason;

impl SoftphoneEngine {
    pub(super) fn route(&self) -> AudioRoute {
        match self.audio.output() {
            Route::Default => AudioRoute::Default,
            Route::Speaker => AudioRoute::Speaker,
            Route::Earpiece => AudioRoute::Earpiece,
            Route::Bluetooth => AudioRoute::Bluetooth,
            Route::DesktopDevice(id) => AudioRoute::DesktopDevice(id.clone()),
        }
    }
    pub(super) fn call_command(&mut self, cmd: UiCommand) -> Outcome<()> {
        use UiCommand::*;
        let req = cmd.request_id().ok_or_else(invalid)?.to_owned();
        let account = self.active()?.clone();
        let command = match cmd {
            Dial {
                account_id, target, ..
            } => {
                self.check(&account_id)?;
                Command::Dial(account_id, target)
            }
            Answer { call_id, .. } => Command::Answer(call_id),
            Decline { call_id, .. } => Command::Decline(call_id),
            End { call_id, .. } => Command::End(call_id),
            Mute { call_id, muted, .. } => Command::Mute(call_id, muted),
            Hold { call_id, held, .. } => Command::Hold(call_id, held),
            SendDtmf { call_id, digit, .. } => Command::Dtmf(call_id, digit),
            SelectRoute { call_id, route, .. } => {
                if matches!(&route,AudioRoute::DesktopDevice(key) if !valid_id(key)) {
                    return Err(invalid());
                }
                Command::Route(
                    call_id,
                    serde_json::to_string(&route).map_err(|_| invalid())?,
                )
            }
            TransferBlind {
                call_id, target, ..
            } => Command::Blind(call_id, target),
            StartConsult {
                call_id, target, ..
            } => Command::Consult(call_id, account, target),
            CompleteTransfer {
                orig_call_id,
                consult_call_id,
                ..
            } => Command::Complete(orig_call_id, consult_call_id),
            CancelConsult {
                orig_call_id,
                consult_call_id,
                ..
            } => Command::CancelConsult(orig_call_id, consult_call_id),
            _ => return Err(invalid()),
        };
        self.reduce(Input::Command(req.clone(), command), Some(&req))
    }
    fn now_ms(&self) -> u64 {
        self.paused
            .unwrap_or_else(std::time::Instant::now)
            .duration_since(self.start)
            .as_millis() as u64
    }
    pub(super) fn live_call(&self, mut summary: CallSummary) -> LiveCall {
        // Ringback is a SIP transaction detail in core-call. Project it as
        // outgoing ringing without changing the state machine's ACK rules.
        if summary.phase == CallPhase::Dialing
            && self
                .calls
                .call(&summary.call_id)
                .is_some_and(|c| c.ringback)
        {
            summary.phase = CallPhase::Ringing;
        }
        let row = self.live.get(&summary.call_id);
        LiveCall {
            duration_ms: self
                .calls
                .call(&summary.call_id)
                .map_or(0, |c| c.duration_ms(self.now_ms())),
            peer_name: row.and_then(|r| r.peer_name.clone()).or_else(|| {
                row.filter(|r| !r.anonymous)
                    .and_then(|r| self.peer_names.get(&r.peer_number).cloned())
            }),
            peer_number: row.filter(|r| !r.anonymous).map(|r| r.peer_number.clone()),
            summary,
        }
    }
    fn changed(&mut self, summary: CallSummary, req: Option<&str>) {
        let id = summary.call_id.clone();
        let row = self
            .live
            .entry(id.clone())
            .or_insert_with(|| CallHistoryItem {
                account_id: summary.account_id.clone(),
                server_id: None,
                call_id: Some(id.clone()),
                direction: summary.direction,
                peer_name: None,
                peer_number: String::new(),
                anonymous: true,
                result: CallResult::Unknown,
                started_at_utc: utc(),
                answered_at_utc: None,
                ended_at_utc: None,
                duration_sec: 0,
                source: HistorySource::Local,
                sync_status: SyncStatus::Pending,
            });
        if summary.phase == CallPhase::Connected {
            row.answered_at_utc.get_or_insert_with(utc);
        }
        // The reducer clears the pair on terminal transitions. Preserve the
        // previous consult ID for the final event, then forget it on release.
        if summary.transfer_mode.is_some() {
            let state = summary.transfer_state;
            let pair = (state, summary.consult_call_id.clone());
            let previous = self.transfers.insert(id.clone(), pair.clone());
            if previous.as_ref() != Some(&pair) {
                let consult_call_id = if matches!(
                    state,
                    TransferState::Completed | TransferState::Cancelled | TransferState::Failed
                ) {
                    previous.and_then(|(_, consult)| consult)
                } else {
                    pair.1
                };
                self.emit(
                    req,
                    EngineEvent::TransferChanged {
                        orig_call_id: id.clone(),
                        consult_call_id,
                        state,
                    },
                );
            }
        }
        if summary.phase != CallPhase::Ended {
            self.emit(
                req,
                EngineEvent::CallChanged {
                    call: self.live_call(summary),
                },
            );
            self.emit(
                req,
                EngineEvent::MediaChanged {
                    call_id: Some(id),
                    route: self.route(),
                    fallback_notice: false,
                },
            );
        }
    }
    fn release(
        &mut self,
        id: &CallId,
        reason: EndReason,
        duration: u64,
        req: Option<&str>,
    ) -> Outcome<()> {
        use EndReason::*;
        self.transfers.remove(id);
        let mut row = self.live.remove(id).ok_or_else(invalid)?;
        row.ended_at_utc = Some(utc());
        row.duration_sec = duration / 1000;
        row.result = match reason {
            _ if row.answered_at_utc.is_some() || reason == AnsweredElsewhere => {
                CallResult::Answered
            }
            Busy => CallResult::Busy,
            Declined => CallResult::Declined,
            InviteTimeout if row.direction == CallDirection::Incoming => CallResult::Missed,
            NoAnswer | InviteTimeout => CallResult::NoAnswer,
            Cancelled => CallResult::Cancelled,
            NetworkFailed | TransferFailed => CallResult::Failed,
            _ => CallResult::Unknown,
        };
        self.history
            .append_local(&row.account_id.clone(), row)
            .map_err(|_| error("history_write", true, "Refresh call history"))?;
        self.emit(
            req,
            EngineEvent::CallEnded {
                call_id: id.clone(),
            },
        );
        self.emit(
            req,
            EngineEvent::HistoryChanged {
                missed_count: self.missed(),
            },
        );
        Ok(())
    }
    pub(super) fn reduce(&mut self, input: Input, req: Option<&str>) -> Outcome<()> {
        let mut failure = None;
        for event in self.calls.handle(self.now_ms(), input) {
            match event.payload {
                Effect::Changed(summary) => self.changed(summary, req),
                Effect::Failed(mut e) => {
                    if e.diag_id.is_empty() {
                        e.diag_id = unavailable().diag_id;
                    }
                    if req.is_none() {
                        self.emit(None, EngineEvent::ActionFailed { error: e.clone() });
                    }
                    failure = Some(e);
                }
                effect => {
                    match &effect {
                        Effect::Release(id, reason, duration) => {
                            if let Err(e) = self.release(id, *reason, *duration, req) {
                                failure = Some(e)
                            }
                        }
                        Effect::Ringback(id, true) => {
                            if let Some(c) = self.calls.call(id) {
                                self.emit(
                                    req,
                                    EngineEvent::CallChanged {
                                        call: self.live_call(c.summary.clone()),
                                    },
                                );
                            }
                        }
                        Effect::Invite(id, target) => {
                            if let Some(row) = self.live.get_mut(id) {
                                row.peer_number.clone_from(target);
                                row.anonymous = false;
                            }
                            if let Some(c) = self.calls.call(id) {
                                self.emit(
                                    req,
                                    EngineEvent::CallChanged {
                                        call: self.live_call(c.summary.clone()),
                                    },
                                );
                            }
                        }
                        Effect::Route(id, key) => {
                            let route: AudioRoute =
                                serde_json::from_str(key).map_err(|_| invalid())?;
                            self.audio.select_route(match &route {
                                AudioRoute::Earpiece => Route::Earpiece,
                                AudioRoute::Default => Route::Default,
                                AudioRoute::Bluetooth => Route::Bluetooth,
                                AudioRoute::Speaker => Route::Speaker,
                                AudioRoute::DesktopDevice(key) => Route::DesktopDevice(key.clone()),
                            });
                            self.emit(
                                req,
                                EngineEvent::MediaChanged {
                                    call_id: Some(id.clone()),
                                    route,
                                    fallback_notice: false,
                                },
                            );
                        }
                        Effect::Dtmf(id, _) => self.emit(
                            req,
                            EngineEvent::MediaChanged {
                                call_id: Some(id.clone()),
                                route: self.route(),
                                fallback_notice: false,
                            },
                        ),
                        _ => {}
                    }
                    self.effects.push(effect);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

use super::*;
use core_account::parse_3cxconfig;
use core_call::Incoming;
use std::time::Duration;

/// Trusted callbacks only. Deliberately neither serde nor Debug.
/// register_push reports an accepted binding, not merely token acquisition.
pub enum HostCommand {
    RegisterPush {
        account_id: AccountId,
        token: SecretString,
    },
    ReceiveIncomingPush(Incoming),
    InvalidateDevice(AccountId),
    VerifyPreviewResult {
        preview_id: PreviewId,
        verified_ok: bool,
    },
    ApplyConnectionHealth {
        account_id: AccountId,
        health: ConnectionHealth,
    },
    OnHeadsetUnplugged,
}
impl SoftphoneEngine {
    /// Discard volatile process state on final host teardown.
    pub fn reset(&mut self, platform: Platform) {
        *self = Self::new(platform);
    }
    // Only call deadlines pause. Import deadlines continue to use real time.
    pub fn pause_calls(&mut self) {
        self.paused.get_or_insert_with(Instant::now);
    }
    pub fn resume_calls(&mut self) {
        if let Some(at) = self.paused.take() {
            self.start += at.elapsed();
        }
    }
    pub fn stage_config(&mut self, xml: &[u8]) -> Outcome<String> {
        self.stage_import(parse_3cxconfig(xml).map_err(import_error)?)
    }
    pub fn stage_import(&mut self, import: StagedImport) -> Outcome<String> {
        let handle = opaque()?;
        self.source = Some(Source {
            handle: handle.clone(),
            expires: Instant::now() + Duration::from_secs(120),
            import,
        });
        Ok(handle)
    }
    pub fn for_verification(&mut self, id: &PreviewId) -> Outcome<&StagedImport> {
        self.accounts.for_verification(id).map_err(import_error)
    }
    pub fn dispatch_host(&mut self, cmd: HostCommand) -> Outcome<()> {
        match cmd {
            HostCommand::RegisterPush { account_id, token } => {
                self.register_push(&account_id, token)
            }
            HostCommand::ReceiveIncomingPush(msg) => self.receive_incoming_push(msg),
            HostCommand::InvalidateDevice(id) => self.invalidate_device(&id),
            HostCommand::VerifyPreviewResult {
                preview_id,
                verified_ok,
            } => self.verify_preview_result(&preview_id, verified_ok),
            HostCommand::ApplyConnectionHealth { account_id, health } => {
                self.apply_connection_health(&account_id, health)
            }
            HostCommand::OnHeadsetUnplugged => {
                self.on_headset_unplugged();
                Ok(())
            }
        }
    }
    pub fn verify_preview_result(&mut self, id: &PreviewId, verified_ok: bool) -> Outcome<()> {
        self.for_verification(id)?;
        let p = self
            .pending
            .as_mut()
            .filter(|p| &p.view.preview_id == id)
            .ok_or_else(invalid)?;
        p.verified = verified_ok;
        if !verified_ok {
            return Err(import_error(ImportError::VerificationFailed));
        }
        Ok(())
    }
    pub fn register_push(&mut self, id: &AccountId, token: SecretString) -> Outcome<()> {
        self.check(id)?;
        if token.expose_secret().trim().is_empty() {
            return Err(invalid());
        }
        self.token = Some(token);
        self.invalidated = false;
        self.health.push = PushReachability::Reachable;
        self.reachability(None);
        Ok(())
    }
    pub fn invalidate_device(&mut self, id: &AccountId) -> Outcome<()> {
        self.check(id)?;
        self.token = None;
        self.invalidated = true;
        self.health.push = PushReachability::ForegroundOnly;
        self.reachability(None);
        Ok(())
    }
    pub fn receive_incoming_push(&mut self, msg: Incoming) -> Outcome<()> {
        self.check(&msg.account)?;
        if self.invalidated {
            return Err(error(
                "device_invalidated",
                false,
                "Register this device again",
            ));
        }
        if msg.push_call_id.is_none() {
            return Err(invalid());
        }
        self.reduce(Input::Incoming(msg), None)
    }
    pub fn apply_connection_health(
        &mut self,
        id: &AccountId,
        health: ConnectionHealth,
    ) -> Outcome<()> {
        self.check(id)?;
        if health.generation < self.health.generation {
            return Err(error("stale_health", false, "Refresh connection state"));
        }
        if health.network == core_model::NetworkKind::Offline
            && health.tunnel != core_model::TunnelState::Connecting
        {
            self.profile_labels = core_model::ProfileLabels::default();
        }
        self.health = health;
        if self.invalidated {
            self.health.push = PushReachability::ForegroundOnly;
        }
        self.reachability(None);
        Ok(())
    }
    pub fn on_headset_unplugged(&mut self) {
        let fallback_notice = self.audio.headset_unplugged().is_some();
        self.emit(
            None,
            EngineEvent::MediaChanged {
                route: self.route(),
                call_id: None,
                fallback_notice,
            },
        )
    }
    /// Only feed callbacks for the current account. System buttons use dispatch
    /// with the same UiCommand and request ID as the UI.
    pub fn call_input(&mut self, id: &AccountId, input: Input) -> Outcome<()> {
        self.check(id)?;
        match &input {
            Input::Command(..) => return Err(invalid()),
            Input::Incoming(msg) => self.check(&msg.account)?,
            Input::Registered(a)
            | Input::AnsweredElsewhere(a, _)
            | Input::CallerCancel(a, _)
            | Input::Expired(a, _) => self.check(a)?,
            _ => {}
        }
        self.purge_expired();
        self.reduce(input, None)
    }
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }
    /// Display fields from the trusted caller-ID adapter, never signaling headers.
    pub fn caller_identity(
        &mut self,
        id: &CallId,
        name: Option<String>,
        number: Option<String>,
    ) -> Outcome<()> {
        let summary = self.calls.call(id).ok_or_else(invalid)?.summary.clone();
        let row = self.live.get_mut(id).ok_or_else(invalid)?;
        row.peer_number = number
            .map(|n| core_call::sanitize_target(&n).map_err(|_| invalid()))
            .transpose()?
            .unwrap_or_default();
        row.anonymous = row.peer_number.is_empty();
        row.peer_name = name;
        self.emit(
            None,
            EngineEvent::CallChanged {
                call: self.live_call(summary),
            },
        );
        Ok(())
    }
    pub fn sync_presence(
        &mut self,
        profile: core_model::PresenceProfile,
        labels: core_model::ProfileLabels,
    ) -> Outcome<()> {
        self.active()?;
        // The MyPhone socket can deliver a final update after the account disconnects.
        let labels = if self.health.tunnel == core_model::TunnelState::Disconnected {
            core_model::ProfileLabels::default()
        } else {
            labels
        };
        if self.profile != profile || self.profile_labels != labels {
            self.profile_labels = labels;
            self.profile = profile;
            self.reachability(None);
        }
        Ok(())
    }
    pub fn sync_avatars(
        &mut self,
        avatar: Option<String>,
        peer_avatars: std::collections::BTreeMap<String, String>,
        peer_names: std::collections::BTreeMap<String, String>,
    ) -> Outcome<()> {
        self.active()?;
        let (avatar, peer_avatars, peer_names) =
            if self.health.tunnel == core_model::TunnelState::Disconnected {
                (
                    None,
                    std::collections::BTreeMap::new(),
                    std::collections::BTreeMap::new(),
                )
            } else {
                (avatar, peer_avatars, peer_names)
            };
        if self.avatar != avatar
            || self.peer_avatars != peer_avatars
            || self.peer_names != peer_names
        {
            self.avatar = avatar.clone();
            self.peer_avatars = peer_avatars.clone();
            self.peer_names = peer_names.clone();
            self.emit(
                None,
                EngineEvent::AvatarsChanged {
                    avatar,
                    peer_avatars,
                    peer_names,
                },
            );
            if self.refresh_external_contacts() {
                self.emit(
                    None,
                    EngineEvent::ContactsChanged {
                        contacts: self.contact_list(),
                        groups: self.contact_groups.clone(),
                    },
                );
            }
        }
        Ok(())
    }
    pub fn action_failed(&mut self, code: &str, user_action: &str, retryable: bool) {
        self.emit(
            None,
            EngineEvent::ActionFailed {
                error: core_model::EngineError {
                    code: code.into(),
                    user_action: user_action.into(),
                    diag_id: "presence".into(),
                    retryable,
                },
            },
        );
    }
    /// Native-only. Never register the cache or its watermark with NSH.
    pub fn restore_desktop(
        &mut self,
        state: AccountState,
        guid: Option<String>,
        history: HistoryStore,
    ) -> Outcome<()> {
        let id = state.account_id.clone();
        self.restore_desktop_accounts(vec![(state, guid)], Some(id), history)
    }
    /// Native transport needs the extension GUID even for a switched-in account.
    pub fn active_ext_guid(&self) -> Option<String> {
        self.accounts.active_ext_guid()
    }
    pub fn restore_desktop_accounts(
        &mut self,
        accounts: Vec<(AccountState, Option<String>)>,
        active: Option<AccountId>,
        history: HistoryStore,
    ) -> Outcome<()> {
        if self.revision != 0 || self.source.is_some() {
            return Err(invalid());
        }
        self.accounts
            .restore_roster(accounts, active)
            .map_err(import_error)?;
        self.history = history;
        self.health = offline();
        Ok(())
    }
    /// Restore a switched-in account's encrypted history cache only when it is
    /// not already present in this process.
    pub fn restore_history_if_missing(
        &mut self,
        id: &AccountId,
        snapshot: core_history::AccountSnapshot,
    ) -> Outcome<bool> {
        if !self
            .accounts
            .list_accounts()
            .any(|account| &account.account_id == id)
        {
            return Err(import_error(ImportError::AccountNotFound));
        }
        if self.history.export_account(id).is_some() {
            return Ok(false);
        }
        self.history
            .import_account(id, snapshot)
            .map_err(|_| error("history_restore", true, "Refresh call history"))?;
        if self.active().ok() == Some(id) {
            if self.refresh_external_contacts() {
                self.emit(
                    None,
                    EngineEvent::ContactsChanged {
                        contacts: self.contact_list(),
                        groups: self.contact_groups.clone(),
                    },
                );
            }
            self.emit(
                None,
                EngineEvent::HistoryChanged {
                    missed_count: self.missed(),
                },
            );
        }
        Ok(true)
    }
    pub fn export_history(&self, id: &AccountId) -> Outcome<core_history::AccountSnapshot> {
        self.check(id)?;
        Ok(self
            .history
            .export_account(id)
            .unwrap_or_else(|| core_history::AccountSnapshot {
                schema_version: core_history::SCHEMA_VERSION,
                records: vec![],
                progress: Default::default(),
            }))
    }
    pub fn sync_history_snapshot(
        &mut self,
        id: &AccountId,
        mut rows: Vec<CallHistoryItem>,
    ) -> Outcome<bool> {
        self.check(id)?;
        let was_verified = self.history.progress(id).last_success_utc.is_some();
        let before = self.history.export_account(id).map(|s| s.records);
        let expected = self.history.progress(id).cursor;
        for row in &mut rows {
            if row.anonymous {
                row.peer_number.clear();
                row.peer_name = None;
            }
        }
        self.history
            .commit_page(
                id,
                expected.as_deref(),
                None,
                utc(),
                rows.into_iter().map(Ok),
            )
            .map_err(|_| error("history_sync", true, "Refresh call history"))?;
        let after = self.history.export_account(id).map(|s| s.records);
        let changed = !was_verified || before != after;
        if !was_verified {
            let account = self.account_view();
            self.emit(None, EngineEvent::AccountChanged { account });
        }
        if self.refresh_external_contacts() {
            self.emit(
                None,
                EngineEvent::ContactsChanged {
                    contacts: self.contact_list(),
                    groups: self.contact_groups.clone(),
                },
            );
        }
        if changed {
            self.emit(
                None,
                EngineEvent::HistoryChanged {
                    missed_count: self.missed(),
                },
            );
        }
        Ok(changed)
    }
    pub fn commit_history_page(
        &mut self,
        id: &AccountId,
        expected: Option<&str>,
        next: Option<String>,
        mut rows: Vec<CallHistoryItem>,
    ) -> Outcome<()> {
        self.check(id)?;
        let was_verified = self.history.progress(id).last_success_utc.is_some();
        for row in &mut rows {
            if row.anonymous {
                row.peer_number.clear();
                row.peer_name = None;
            }
        }
        self.history
            .commit_page(id, expected, next, utc(), rows.into_iter().map(Ok))
            .map_err(|_| error("history_sync", true, "Refresh call history"))?;
        if !was_verified {
            let account = self.account_view();
            self.emit(None, EngineEvent::AccountChanged { account });
        }
        if self.refresh_external_contacts() {
            self.emit(
                None,
                EngineEvent::ContactsChanged {
                    contacts: self.contact_list(),
                    groups: self.contact_groups.clone(),
                },
            );
        }
        self.emit(
            None,
            EngineEvent::HistoryChanged {
                missed_count: self.missed(),
            },
        );
        Ok(())
    }
}

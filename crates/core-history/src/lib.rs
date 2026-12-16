#![forbid(unsafe_code)]
//! In-memory account cache. Hosts that persist snapshots must encrypt them
//! with account-scoped OS-protected keys and atomically replace data + progress.
use core_model::{AccountId, CallHistoryItem, CallResult, HistorySource, SyncStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DEFAULT_PAGE_SIZE: usize = 50;
pub const RETENTION_SECONDS: i64 = 90 * 86400;

pub const SCHEMA_VERSION: u16 = 1;

/// Native persistence boundary. Never send these records or cursors to logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSnapshot {
    pub schema_version: u16,
    pub records: Vec<CallHistoryItem>,
    pub progress: SyncProgress,
}

impl std::fmt::Debug for AccountSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountSnapshot([REDACTED])")
    }
}
impl std::fmt::Debug for SyncProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncProgress([REDACTED])")
    }
}
impl AccountSnapshot {
    pub fn validate(&self, account: &AccountId) -> Result<(), HistoryError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(HistoryError::UnsupportedSchema);
        }
        let mut server_ids = HashSet::new();
        let mut local_ids = HashSet::new();
        for row in &self.records {
            validate(account, row)?;
            // Different server legs may share a call ID. Never silently merge
            // duplicate server IDs or duplicate local-only rows on restore.
            let unique = match (&row.server_id, &row.call_id) {
                (Some(id), _) => server_ids.insert(id),
                (None, Some(id)) => local_ids.insert(id),
                (None, None) => false,
            };
            if !unique {
                return Err(HistoryError::InvalidIdentity);
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncProgress {
    pub cursor: Option<String>,
    pub last_success_utc: Option<i64>,
    pub unavailable: bool,
}

#[derive(Default, Clone)]
struct Cache {
    records: BTreeMap<u64, CallHistoryItem>,
    next_ordinal: u64,
    progress: SyncProgress,
}
#[derive(Default)]
pub struct HistoryStore {
    accounts: HashMap<AccountId, Cache>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HistoryError {
    UnsupportedSchema,
    WrongAccount,
    InvalidIdentity,
    StaleCursor,
    PageFailed,
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Missed,
}

pub struct HistoryPage<'a> {
    pub items: Vec<&'a CallHistoryItem>,
    pub next: Option<PageCursor>,
}
/// Local browsing uses a separate keyset cursor from the PBX sync token.
pub struct PageCursor {
    account: AccountId,
    started: i64,
    ordinal: u64,
}

fn is_unanswered(row: &CallHistoryItem) -> bool {
    matches!(
        row.result,
        CallResult::Missed
            | CallResult::Declined
            | CallResult::Busy
            | CallResult::NoAnswer
            | CallResult::Cancelled
            | CallResult::Failed
    )
}

fn validate(account: &AccountId, row: &CallHistoryItem) -> Result<(), HistoryError> {
    if account != &row.account_id {
        return Err(HistoryError::WrongAccount);
    }
    if row
        .server_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty())
        || row
            .call_id
            .as_ref()
            .is_some_and(|id| id.0.trim().is_empty())
        || (row.server_id.is_none() && row.call_id.is_none())
    {
        return Err(HistoryError::InvalidIdentity);
    }
    Ok(())
}

impl Cache {
    fn upsert(&mut self, mut row: CallHistoryItem) {
        // Distinct server IDs can represent different legs of the same call.
        let by_server = row.server_id.as_ref().and_then(|id| {
            self.records
                .iter()
                .find_map(|(&k, old)| (old.server_id.as_ref() == Some(id)).then_some(k))
        });
        let by_call = row.call_id.as_ref().and_then(|id| {
            let mut candidates = self.records.iter().filter_map(|(&k, old)| {
                (old.call_id.as_ref() == Some(id)
                    && (old.server_id.is_none() || row.server_id.is_none()))
                .then_some(k)
            });
            let first = candidates.next()?;
            // A call shared by multiple server legs isn't a reliable association.
            candidates.next().is_none().then_some(first)
        });
        if let Some(i) = by_server.or(by_call) {
            let old = &self.records[&i];
            if row.source == HistorySource::Local && old.source == HistorySource::Server {
                return;
            }
            row.call_id = row.call_id.or_else(|| old.call_id.clone());
            row.server_id = row.server_id.or_else(|| old.server_id.clone());
            self.records.insert(i, row);
            // A later authoritative row can bridge an earlier server-only
            // record and a pending local call.
            if let (Some(a), Some(b)) = (by_server, by_call) {
                if a != b && self.records[&b].server_id.is_none() {
                    self.records.remove(&b);
                }
            }
        } else {
            self.records.insert(self.next_ordinal, row);
            self.next_ordinal += 1;
        }
    }
}

impl HistoryStore {
    pub fn export_account(&self, account: &AccountId) -> Option<AccountSnapshot> {
        let cache = self.accounts.get(account)?;
        Some(AccountSnapshot {
            schema_version: SCHEMA_VERSION,
            records: cache.records.values().cloned().collect(),
            progress: cache.progress.clone(),
        })
    }
    pub fn import_account(
        &mut self,
        account: &AccountId,
        snapshot: AccountSnapshot,
    ) -> Result<(), HistoryError> {
        snapshot.validate(account)?;
        let cache = Cache {
            next_ordinal: snapshot.records.len() as u64,
            records: (0u64..).zip(snapshot.records).collect(),
            progress: snapshot.progress,
        };
        self.accounts.insert(account.clone(), cache);
        Ok(())
    }

    pub fn append_local(
        &mut self,
        account: &AccountId,
        mut row: CallHistoryItem,
    ) -> Result<(), HistoryError> {
        validate(account, &row)?;
        row.source = HistorySource::Local;
        row.sync_status = SyncStatus::Pending;
        self.accounts
            .entry(account.clone())
            .or_default()
            .upsert(row);
        Ok(())
    }
    pub fn progress(&self, account: &AccountId) -> SyncProgress {
        self.accounts
            .get(account)
            .map(|c| c.progress.clone())
            .unwrap_or_default()
    }
    pub fn mark_unavailable(&mut self, account: &AccountId) {
        self.accounts
            .entry(account.clone())
            .or_default()
            .progress
            .unavailable = true;
    }
    /// The iterator may fail mid-page. Publish only after every item validates.
    pub fn commit_page(
        &mut self,
        account: &AccountId,
        expected: Option<&str>,
        next: Option<String>,
        now_utc: i64,
        rows: impl IntoIterator<Item = Result<CallHistoryItem, HistoryError>>,
    ) -> Result<(), HistoryError> {
        let mut staged = self.accounts.get(account).cloned().unwrap_or_default();
        if staged.progress.cursor.as_deref() != expected {
            return Err(HistoryError::StaleCursor);
        }
        for row in rows {
            let mut row = row?;
            validate(account, &row)?;
            row.source = HistorySource::Server;
            row.sync_status = SyncStatus::Synced;
            staged.upsert(row);
        }
        staged.progress = SyncProgress {
            cursor: next,
            last_success_utc: Some(now_utc),
            unavailable: false,
        };
        self.accounts.insert(account.clone(), staged);
        Ok(())
    }
    fn rows(&self, account: &AccountId) -> impl Iterator<Item = (u64, &CallHistoryItem)> {
        self.accounts
            .get(account)
            .into_iter()
            .flat_map(|c| c.records.iter().map(|(&id, row)| (id, row)))
    }
    pub fn missed_count(&self, account: &AccountId) -> usize {
        self.rows(account).filter(|(_, r)| is_unanswered(r)).count()
    }
    pub fn list<'a>(
        &'a self,
        account: &AccountId,
        filter: Filter,
        search: &str,
        after: Option<&PageCursor>,
        limit: Option<usize>,
    ) -> Result<HistoryPage<'a>, HistoryError> {
        if after.is_some_and(|c| &c.account != account) {
            return Err(HistoryError::WrongAccount);
        }
        let query = search.trim().to_lowercase();
        let limit = limit.unwrap_or(DEFAULT_PAGE_SIZE).max(1);
        let mut matches: Vec<_> = self
            .rows(account)
            .filter(|(i, row)| {
                after.is_none_or(|c| (row.started_at_utc, *i) < (c.started, c.ordinal))
                    && (filter == Filter::All || is_unanswered(row))
                    && (query.is_empty()
                        || row.peer_number.to_lowercase().contains(&query)
                        || row
                            .peer_name
                            .as_ref()
                            .is_some_and(|name| name.to_lowercase().contains(&query)))
            })
            .collect();
        matches.sort_unstable_by_key(|(i, r)| std::cmp::Reverse((r.started_at_utc, *i)));
        let next = (matches.len() > limit).then(|| {
            let (ordinal, row) = matches[limit - 1];
            PageCursor {
                account: account.clone(),
                started: row.started_at_utc,
                ordinal,
            }
        });
        Ok(HistoryPage {
            items: matches.into_iter().take(limit).map(|(_, r)| r).collect(),
            next,
        })
    }
    pub fn retain_recent(&mut self, account: &AccountId, now_utc: i64) {
        if let Some(cache) = self.accounts.get_mut(account) {
            cache
                .records
                .retain(|_, r| r.started_at_utc >= now_utc.saturating_sub(RETENTION_SECONDS))
        }
    }
    pub fn clear_local_cache(&mut self, account: &AccountId) {
        self.accounts.remove(account);
    }
}
#[cfg(test)]
mod tests;

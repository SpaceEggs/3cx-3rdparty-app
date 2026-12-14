use super::*;
use core_model::{CallDirection, CallId};
use CallResult::*;

fn account() -> AccountId {
    AccountId("mobile".into())
}
fn row(id: usize, result: CallResult) -> CallHistoryItem {
    CallHistoryItem {
        account_id: account(),
        server_id: Some(format!("server-{id}")),
        call_id: Some(CallId(format!("call-{id}"))),
        direction: CallDirection::Incoming,
        peer_name: Some("Sample Caller".into()),
        peer_number: "5550100".into(),
        anonymous: false,
        result,
        started_at_utc: 1700000000,
        answered_at_utc: (result == Answered).then_some(1700000005),
        ended_at_utc: Some(1700000020),
        duration_sec: if result == Answered { 15 } else { 0 },
        source: HistorySource::Server,
        sync_status: SyncStatus::Synced,
    }
}
fn sync(store: &mut HistoryStore, rows: Vec<CallHistoryItem>) {
    store
        .commit_page(&account(), None, None, 42, rows.into_iter().map(Ok))
        .unwrap();
}
fn all(store: &HistoryStore) -> Vec<&CallHistoryItem> {
    store
        .list(&account(), Filter::All, "", None, None)
        .unwrap()
        .items
}
#[test]
fn h01_mobile_backfills_offline_desktop_calls_and_replays_overlap() {
    let mut store = HistoryStore::default();
    let mut outgoing = row(2, Answered);
    outgoing.direction = CallDirection::Outgoing;
    let items = [row(1, Answered), outgoing, row(3, Missed)];
    for _ in 0..2 {
        store
            .commit_page(
                &account(),
                None,
                Some("more".into()),
                10,
                items[..2].iter().cloned().map(Ok),
            )
            .unwrap();
        store
            .commit_page(
                &account(),
                Some("more"),
                None,
                11,
                items[1..].iter().cloned().map(Ok),
            )
            .unwrap();
    }
    assert_eq!(all(&store), items.iter().rev().collect::<Vec<_>>());
    assert_eq!(store.missed_count(&account()), 1);
}
#[test]
fn h02_same_second_same_number_and_transfer_legs_are_independent() {
    let mut store = HistoryStore::default();
    let mut pending = row(0, Missed);
    pending.server_id = None;
    store.append_local(&account(), pending).unwrap();
    let mut leg = row(3, Answered);
    leg.call_id = row(2, Answered).call_id;
    let mut other = row(1, Answered);
    other.call_id = None;
    for _ in 0..2 {
        sync(
            &mut store,
            vec![other.clone(), row(2, Answered), leg.clone()],
        )
    }
    let records = all(&store);
    assert_eq!(records.len(), 4);
    assert_eq!(records[3].sync_status, SyncStatus::Pending);
    assert_eq!(records[0].duration_sec, 15);
}
#[test]
fn answered_elsewhere_corrects_missed_even_after_local_replay() {
    let mut store = HistoryStore::default();
    let mut local = row(1, Missed);
    local.server_id = None;
    store.append_local(&account(), local.clone()).unwrap();
    assert_eq!(store.missed_count(&account()), 1);
    assert_eq!(all(&store)[0].source, HistorySource::Local);
    sync(&mut store, vec![row(1, Answered)]);
    store.append_local(&account(), local).unwrap();
    assert_eq!(all(&store), vec![&row(1, Answered)]);
    assert_eq!(store.missed_count(&account()), 0);
}
#[test]
fn server_id_later_links_pending_call() {
    let mut store = HistoryStore::default();
    let mut local = row(1, Missed);
    local.server_id = None;
    store.append_local(&account(), local).unwrap();
    let mut remote = row(1, Answered);
    remote.call_id = None;
    sync(&mut store, vec![remote]);
    assert_eq!(all(&store).len(), 2);
    sync(&mut store, vec![row(1, Answered)]);
    assert_eq!(all(&store), vec![&row(1, Answered)]);
}
#[test]
fn interrupted_page_rolls_back_edits_and_cursor_then_resumes() {
    let mut store = HistoryStore::default();
    let a = account();
    store
        .commit_page(&a, None, Some("p2".into()), 11, [Ok(row(1, Missed))])
        .unwrap();
    assert_eq!(
        store.commit_page(
            &a,
            Some("p2"),
            None,
            12,
            [
                Ok(row(1, Answered)),
                Ok(row(2, Answered)),
                Err(HistoryError::PageFailed)
            ]
        ),
        Err(HistoryError::PageFailed)
    );
    store.mark_unavailable(&a);
    let p = store.progress(&a);
    assert!(p.unavailable);
    assert_eq!(p.cursor.as_deref(), Some("p2"));
    assert_eq!(p.last_success_utc, Some(11));
    assert_eq!(all(&store), vec![&row(1, Missed)]);
    assert_eq!(
        store.commit_page(&a, None, None, 13, []),
        Err(HistoryError::StaleCursor)
    );
    store
        .commit_page(&a, p.cursor.as_deref(), None, 14, [Ok(row(2, Answered))])
        .unwrap();
    assert_eq!(all(&store).len(), 2);
    assert!(!store.progress(&a).unavailable);
}
#[test]
fn isolation_applies_to_records_cursors_and_cache_clear() {
    let mut store = HistoryStore::default();
    let a = account();
    let b = AccountId("other".into());
    let mut other = row(1, Unknown);
    other.account_id = b.clone();
    store.append_local(&b, other.clone()).unwrap();
    assert_eq!(
        store.append_local(&a, other.clone()),
        Err(HistoryError::WrongAccount)
    );
    assert_eq!(
        store.commit_page(&a, None, None, 1, [Ok(row(1, Missed)), Ok(other)]),
        Err(HistoryError::WrongAccount)
    );
    assert!(all(&store).is_empty());
    sync(&mut store, vec![row(1, Missed), row(2, Answered)]);
    let cursor = store
        .list(&a, Filter::All, "", None, Some(1))
        .unwrap()
        .next
        .unwrap();
    assert!(matches!(
        store.list(&b, Filter::All, "", Some(&cursor), None),
        Err(HistoryError::WrongAccount)
    ));
    assert_eq!(store.missed_count(&b), 0);
    store.clear_local_cache(&a);
    assert!(all(&store).is_empty());
    assert_eq!(store.progress(&a).last_success_utc, None);
    assert_eq!(
        store
            .list(&b, Filter::All, "", None, None)
            .unwrap()
            .items
            .len(),
        1
    );
    sync(&mut store, vec![row(1, Missed)]);
    assert_eq!(store.missed_count(&a), 1);
}
#[test]
fn search_missed_unknown_and_retention_boundary() {
    let mut store = HistoryStore::default();
    let mut old = row(1, Unknown);
    old.started_at_utc -= 1;
    old.peer_name = Some("Ada".into());
    sync(&mut store, vec![old, row(2, Missed)]);
    let find = |f, q| {
        store
            .list(&account(), f, q, None, None)
            .unwrap()
            .items
            .len()
    };
    assert_eq!(find(Filter::All, "ADA"), 1);
    assert_eq!(find(Filter::Missed, "ada"), 0);
    assert_eq!(find(Filter::All, "501"), 2);
    assert_eq!(find(Filter::Missed, "501"), 1);
    store.retain_recent(&account(), 1700000000 + RETENTION_SECONDS);
    assert_eq!(all(&store), vec![&row(2, Missed)]);
}
#[test]
fn default_page_and_same_second_resume() {
    let mut store = HistoryStore::default();
    sync(&mut store, (0..51).map(|id| row(id, Answered)).collect());
    let page = store.list(&account(), Filter::All, "", None, None).unwrap();
    assert_eq!(page.items.len(), 50);
    let tail = store
        .list(&account(), Filter::All, "", page.next.as_ref(), None)
        .unwrap();
    assert_eq!(tail.items, vec![&row(0, Answered)]);
    assert!(tail.next.is_none());
}

#[test]
fn retention_does_not_shift_same_second_cursor() {
    let mut store = HistoryStore::default();
    let mut expired = row(0, Missed);
    expired.started_at_utc = 1;
    sync(
        &mut store,
        vec![expired, row(1, Answered), row(2, Answered)],
    );
    let cursor = store
        .list(&account(), Filter::All, "", None, Some(1))
        .unwrap()
        .next;
    store.retain_recent(&account(), 1700000000);
    let next = store
        .list(&account(), Filter::All, "", cursor.as_ref(), None)
        .unwrap();
    assert_eq!(next.items, vec![&row(1, Answered)]);
}

#[test]
fn snapshot_preserves_order_pending_rows_and_watermark() {
    let mut store = HistoryStore::default();
    let a = account();
    assert!(store.export_account(&a).is_none());
    store
        .commit_page(
            &a,
            None,
            Some("next".into()),
            55,
            [Ok(row(1, Answered)), Ok(row(2, Missed))],
        )
        .unwrap();
    store.append_local(&a, row(3, Missed)).unwrap();
    store.mark_unavailable(&a);
    let snapshot = store.export_account(&a).unwrap();
    let mut loaded = HistoryStore::default();
    loaded.import_account(&a, snapshot.clone()).unwrap();
    assert!(loaded.export_account(&a) == Some(snapshot));
    assert_eq!(all(&loaded), all(&store));
    loaded.append_local(&a, row(4, Missed)).unwrap();
    assert_eq!(all(&loaded).len(), 4);
}

#[test]
fn invalid_snapshot_cannot_partially_replace_records_or_progress() {
    let mut store = HistoryStore::default();
    sync(&mut store, vec![row(1, Answered)]);
    let before = store.export_account(&account()).unwrap();
    let mut bad = AccountSnapshot {
        schema_version: 1,
        records: vec![row(2, Missed), row(3, Missed)],
        progress: SyncProgress::default(),
    };
    bad.records[1].account_id = AccountId("other".into());
    assert_eq!(
        store.import_account(&account(), bad.clone()),
        Err(HistoryError::WrongAccount)
    );
    assert!(store.export_account(&account()).unwrap() == before);
    bad.records[1] = row(3, Missed);
    bad.records[1].server_id = None;
    bad.records[1].call_id = Some(CallId(" ".into()));
    assert_eq!(
        store.import_account(&account(), bad.clone()),
        Err(HistoryError::InvalidIdentity)
    );
    bad.records[1] = bad.records[0].clone();
    assert_eq!(
        store.import_account(&account(), bad.clone()),
        Err(HistoryError::InvalidIdentity)
    );
    bad.schema_version = 2;
    assert_eq!(
        store.import_account(&account(), bad),
        Err(HistoryError::UnsupportedSchema)
    );
    assert!(store.export_account(&account()).unwrap() == before);
}

#![forbid(unsafe_code)]
use core_account::PreviewId;
use core_history::HistoryStore;
use core_model::{
    AccountId, CallDirection, CallHistoryItem, CallId, CallResult, HistorySource, SyncStatus,
};
use host_desktop::{
    credman_windows, Backend, Credential, Desktop, DesktopHost, HostError, NativeAdapter,
    Permission, SecureCredentialStore,
};
use secure_store::{
    os_vault::CredManRunner, DesktopStorage, EncryptedHistoryStore, PersistentDesktop,
    SystemVaultKeyRing, WindowsCredManVault,
};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Mutex,
};
static SERIAL: Mutex<()> = Mutex::new(());
use zeroize::Zeroizing;

#[derive(Default)]
struct State {
    entries: HashMap<Vec<u16>, Zeroizing<Vec<u8>>>,
    fail_key_delete: bool,
}
#[derive(Default, Clone)]
struct Fake(Rc<RefCell<State>>);
impl Fake {
    fn has(&self, namespace: &str, id: &AccountId) -> bool {
        let name: Vec<_> = format!("3cx-softphone:softphone/{namespace}v1/{}\0", id.0)
            .encode_utf16()
            .collect();
        self.0.borrow().entries.contains_key(&name)
    }
}
impl CredManRunner for Fake {
    fn read(&self, target: &[u16], _: u32) -> host_desktop::Result<Option<Credential>> {
        Ok(self
            .0
            .borrow()
            .entries
            .get(target)
            .cloned()
            .map(Credential::from_bytes))
    }
    fn write(&mut self, target: &[u16], _: u32, _: u32, blob: &[u8]) -> host_desktop::Result<()> {
        self.0
            .borrow_mut()
            .entries
            .insert(target.to_owned(), Zeroizing::new(blob.to_vec()));
        Ok(())
    }
    fn delete(&mut self, target: &[u16], _: u32) -> host_desktop::Result<()> {
        let mut state = self.0.borrow_mut();
        if state.fail_key_delete && String::from_utf16_lossy(target).contains("history-key") {
            return Err(HostError::Storage);
        }
        state.entries.remove(target);
        Ok(())
    }
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Vault = WindowsCredManVault<Fake>;
type Host = DesktopHost<
    DesktopStorage<host_desktop::NativeVault<Vault>, SystemVaultKeyRing<Vault>>,
    NativeAdapter,
>;

fn rpc(host: &mut Host, cmd: Value) -> Value {
    let response = host.dispatch_ui_json(&cmd.to_string()).unwrap();
    assert!(!response.contains("fixture-password"));
    serde_json::from_str(&response).unwrap()
}

fn import(
    host: &mut Host,
    path: &Path,
    ext: u16,
    previous: Option<&AccountId>,
    tag: &str,
) -> Value {
    fs::write(path,format!("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>{ext}</Extension><EXTGUID>fixture-{ext}</EXTGUID><AuthID>fixture-id</AuthID><AuthPass>fixture-password</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>")).unwrap();
    let handle = host.import_file(path).unwrap();
    let preview = rpc(
        host,
        json!({"type":"previewImport","request_id":format!("preview-{tag}"),"source_handle":handle}),
    );
    let id: PreviewId = serde_json::from_value(preview["import"]["preview_id"].clone()).unwrap();
    host.verified(host.generation(), &id, true).unwrap();
    rpc(
        host,
        json!({"type":"commitImport","request_id":format!("commit-{tag}"),"preview_id":id,"options":{"replace":previous}}),
    )
}
fn save_page(host: &Host, id: &AccountId) {
    let mut store = HistoryStore::default();
    let item = CallHistoryItem {
        account_id: id.clone(),
        server_id: Some("fixture-server".into()),
        call_id: Some(CallId("fixture-call".into())),
        direction: CallDirection::Incoming,
        peer_name: Some("fixture-name".into()),
        peer_number: "000123".into(),
        anonymous: false,
        result: CallResult::Missed,
        started_at_utc: 10,
        answered_at_utc: None,
        ended_at_utc: Some(20),
        duration_sec: 0,
        source: HistorySource::Server,
        sync_status: SyncStatus::Synced,
    };
    store
        .commit_page(id, None, Some("fixture-watermark".into()), 33, [Ok(item)])
        .unwrap();
    host.vault().checkpoint(id, &store).unwrap();
}
fn verify_reload(host: &Host, id: &AccountId) {
    let mut loaded = HistoryStore::default();
    assert!(host.vault().restore(id, &mut loaded).unwrap());
    assert_eq!(loaded.missed_count(id), 1);
    let progress = loaded.progress(id);
    assert!(progress.cursor.as_deref() == Some("fixture-watermark"));
    assert_eq!(progress.last_success_utc, Some(33));
}

#[test]
fn desktop_import_refresh_failed_switch_successful_switch_and_removal() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let root =
        Temp(std::env::temp_dir().join(format!("vault-fixture-{:x}", getrandom::u64().unwrap())));
    let dir = root.0.join("history");
    let path = root.0.join("synthetic.3cxconfig");
    let fake = Fake::default();
    let vault = || WindowsCredManVault::new(fake.clone());
    let keys = SystemVaultKeyRing::new(vault(), Backend::CredentialManager);
    let storage = DesktopStorage::new(
        credman_windows(vault()),
        EncryptedHistoryStore::new(&dir, keys).unwrap(),
    );
    let mut host = DesktopHost::new(
        Desktop::Windows,
        storage,
        NativeAdapter::new(|| Permission::Undetermined, |_| {}),
    )
    .unwrap();
    let first = import(&mut host, &path, 101, None, "one");
    let a: AccountId = serde_json::from_value(first["account"]["account_id"].clone()).unwrap();
    save_page(&host, &a);
    let file = dir.join(format!("{}.h1.enc", a.0));
    let bytes = fs::read(&file).unwrap();
    assert!(!bytes.windows(7).any(|s| s == b"fixture"));
    assert!(fake.has("", &a) && fake.has("history-key/", &a));
    verify_reload(&host, &a);
    // Reopen with an empty in-process store and retrieve the original DEK.
    let reopened = EncryptedHistoryStore::new(
        &dir,
        SystemVaultKeyRing::new(vault(), Backend::CredentialManager),
    )
    .unwrap();
    let snapshot = reopened.load(&a).unwrap().unwrap();
    let diagnostic = format!(
        "{snapshot:?} {:?} {:?} {a:?}",
        snapshot.progress, snapshot.records
    );
    assert!(
        !diagnostic.contains("fixture")
            && !diagnostic.contains(&a.0)
            && !diagnostic.contains("000123")
    );
    assert!(snapshot.progress.cursor.as_deref() == Some("fixture-watermark"));
    assert_eq!(snapshot.records.len(), 1);
    drop(reopened);
    let refreshed = import(&mut host, &path, 101, None, "same");
    assert!(refreshed["account"]["account_id"] == a.0);
    verify_reload(&host, &a);
    fake.0.borrow_mut().fail_key_delete = true;
    let failed = import(&mut host, &path, 102, Some(&a), "failed");
    assert_eq!(failed["type"], "error");
    assert!(host.snapshot().account.unwrap().account_id == a);
    assert_eq!(fake.0.borrow().entries.len(), 2);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    verify_reload(&host, &a);
    fake.0.borrow_mut().fail_key_delete = false;
    let next = import(&mut host, &path, 102, Some(&a), "switch");
    let b: AccountId = serde_json::from_value(next["account"]["account_id"].clone()).unwrap();
    assert!(a != b);
    assert!(host.vault().load(&a).unwrap().is_none());
    assert!(!fake.has("history-key/", &a));
    assert!(fake.has("", &b));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    save_page(&host, &b);
    verify_reload(&host, &b);
    fake.0.borrow_mut().fail_key_delete = true;
    let failed = rpc(
        &mut host,
        json!({"type":"removeAccount","account_id":b,"request_id":"failed-remove"}),
    );
    assert_eq!(failed["type"], "error");
    assert!(host.snapshot().account.unwrap().account_id == b);
    verify_reload(&host, &b);
    fake.0.borrow_mut().fail_key_delete = false;
    assert_eq!(
        rpc(
            &mut host,
            json!({"type":"removeAccount","account_id":b,"request_id":"remove"})
        )["type"],
        "ok"
    );
    assert!(fake.0.borrow().entries.is_empty());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert!(path.exists());
}

type PersistentHost = DesktopHost<PersistentDesktop<WindowsCredManVault<Fake>>, NativeAdapter>;
fn rpc_persistent(host: &mut PersistentHost, cmd: Value) -> Value {
    let response = host.dispatch_ui_json(&cmd.to_string()).unwrap();
    assert!(!response.contains("fixture-password"));
    serde_json::from_str(&response).unwrap()
}
fn save_persistent_page(host: &PersistentHost, id: &AccountId) {
    let mut store = HistoryStore::default();
    let item = CallHistoryItem {
        account_id: id.clone(),
        server_id: Some("fixture-server".into()),
        call_id: Some(CallId("fixture-call".into())),
        direction: CallDirection::Incoming,
        peer_name: Some("fixture-name".into()),
        peer_number: "000123".into(),
        anonymous: false,
        result: CallResult::Missed,
        started_at_utc: 10,
        answered_at_utc: None,
        ended_at_utc: Some(20),
        duration_sec: 0,
        source: HistorySource::Server,
        sync_status: SyncStatus::Synced,
    };
    store
        .commit_page(id, None, Some("fixture-watermark".into()), 33, [Ok(item)])
        .unwrap();
    host.vault()
        .checkpoint(id, &store.export_account(id).unwrap())
        .unwrap();
}
#[test]
fn persistent_multi_account_roster_switch_restart_and_removal() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let root =
        Temp(std::env::temp_dir().join(format!("vault-multi-{:x}", getrandom::u64().unwrap())));
    let dir = root.0.join("data");
    let path = root.0.join("synthetic.3cxconfig");
    let fake = Fake::default();
    let vault = || WindowsCredManVault::new(fake.clone());
    let persistent = || {
        PersistentDesktop::new(&dir, &"a".repeat(64), vault(), Backend::CredentialManager).unwrap()
    };
    let open_host = || {
        DesktopHost::new(
            Desktop::Windows,
            persistent(),
            NativeAdapter::new(|| Permission::Undetermined, |_| {}),
        )
        .unwrap()
    };
    fn add_account(
        host: &mut DesktopHost<PersistentDesktop<WindowsCredManVault<Fake>>, NativeAdapter>,
        path: &Path,
        ext: u16,
        tag: &str,
    ) -> AccountId {
        fs::write(path, format!("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>{ext}</Extension><EXTGUID>fixture-{ext}</EXTGUID><AuthID>fixture-id</AuthID><AuthPass>fixture-password</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>")).unwrap();
        let handle = host.import_file(path).unwrap();
        let preview = rpc_persistent(
            host,
            json!({"type":"previewImport","request_id":format!("preview-{tag}"),"source_handle":handle}),
        );
        let id: PreviewId =
            serde_json::from_value(preview["import"]["preview_id"].clone()).unwrap();
        host.verified(host.generation(), &id, true).unwrap();
        let result = rpc_persistent(
            host,
            json!({"type":"commitImport","request_id":format!("commit-{tag}"),"preview_id":id,"options":{"replace":null,"add_account":true}}),
        );
        assert_eq!(result["type"], "accountState");
        serde_json::from_value(result["account"]["account_id"].clone()).unwrap()
    }
    let mut host = open_host();
    let a = add_account(&mut host, &path, 101, "a");
    save_persistent_page(&host, &a);
    let b = add_account(&mut host, &path, 102, "b");
    assert_ne!(a, b);
    save_persistent_page(&host, &b);
    let snap = host.snapshot();
    assert_eq!(snap.accounts.len(), 2);
    assert_eq!(snap.account.as_ref().map(|s| &s.account_id), Some(&b));
    assert_eq!(snap.accounts.iter().filter(|s| s.active).count(), 1);
    assert!(host.vault().load(&a).unwrap().is_some());
    let switched = rpc_persistent(
        &mut host,
        json!({"type":"switchAccount","request_id":"switch-a","account_id":a}),
    );
    assert_eq!(switched["type"], "accountState");
    let snap = host.snapshot();
    assert_eq!(snap.account.as_ref().map(|s| &s.account_id), Some(&a));
    assert_eq!(snap.accounts.iter().filter(|s| s.active).count(), 1);
    let hydrated = host.vault().hydrate_all().unwrap().unwrap();
    assert_eq!(hydrated.accounts.len(), 2);
    assert_eq!(hydrated.active, Some(a.clone()));
    let history_b = host.vault().load_history(&b).unwrap().unwrap();
    assert_eq!(history_b.export_account(&b).unwrap().records.len(), 1);
    drop(host);
    // Restart: roster and active selection survive in the vault index.
    let mut host = open_host();
    let hydrated = host.vault().hydrate_all().unwrap().unwrap();
    assert_eq!(hydrated.accounts.len(), 2);
    assert_eq!(hydrated.active, Some(a.clone()));
    // Reopen host with engine state restored from the same roster.
    host.restore_desktop_accounts(hydrated.accounts, hydrated.active, hydrated.history)
        .unwrap();
    assert_eq!(
        host.snapshot().account.as_ref().map(|s| &s.account_id),
        Some(&a)
    );
    assert_eq!(
        rpc_persistent(
            &mut host,
            json!({"type":"removeAccount","request_id":"remove-a","account_id":a})
        )["type"],
        "ok"
    );
    let snap = host.snapshot();
    assert_eq!(snap.accounts.len(), 1);
    assert_eq!(snap.account.as_ref().map(|s| &s.account_id), Some(&b));
    assert!(host.vault().load(&a).unwrap().is_none());
    assert!(host.vault().load(&b).unwrap().is_some());
    assert_eq!(
        rpc_persistent(
            &mut host,
            json!({"type":"removeAccount","request_id":"remove-b","account_id":b})
        )["type"],
        "ok"
    );
    assert!(host.snapshot().account.is_none());
    assert!(host.vault().load(&b).unwrap().is_none());
    assert!(host.vault().hydrate_all().unwrap().is_none());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

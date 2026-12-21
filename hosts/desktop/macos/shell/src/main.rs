#![forbid(unsafe_code)]
//! Start the NSH AppKit surface on the main thread. The distribution build
//! uses the matching precompiled NSH runner and a private stdio owner. The
//! embedded manifest builds the registry into the application itself.
#[cfg(embedded)]
mod embedded;
mod qr_image;
#[cfg(not(embedded))]
mod runner;
#[cfg(not(embedded))]
mod playback;
#[cfg(not(embedded))]
mod login;
use audio_engine::{AudioIo, CpalAudioIo};
use host_desktop::{Desktop, NativeAdapter, Permission};
use secure_store::MacOsKeychainVault;
use softphone_desktop_runtime::{LiveTransportConfig, NativeServices, SoftphoneDesktopRuntime};
use std::{
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use zeroize::Zeroizing;
type Result<T> = std::result::Result<T, ()>;

struct Services;
impl NativeServices for Services {
    fn microphone(&self) -> Option<Box<dyn AudioIo>> {
        let io = CpalAudioIo::open_input_test().ok()?;
        std::thread::sleep(std::time::Duration::from_millis(80));
        Some(Box::new(io))
    }
}
fn read_private(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let meta = fs::symlink_metadata(path).map_err(|_| ())?;
    if !meta.is_file() || meta.len() > core_account::MAX_SIZE as u64 {
        return Err(());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
    fs::File::open(path)
        .map_err(|_| ())?
        .take(core_account::MAX_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() != meta.len() as usize {
        return Err(());
    }
    Ok(bytes)
}
fn import(runtime: &SoftphoneDesktopRuntime, path: &Path) -> Result<String> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("3cxconfig"))
    {
        return Err(());
    }
    let mut bytes = read_private(path)?;
    runtime
        .import_file_handle(std::mem::take(&mut *bytes))
        .map_err(|_| ())
}
fn identity(dir: &Path) -> Result<Option<LiveTransportConfig>> {
    if !dir.try_exists().map_err(|_| ())? {
        return Ok(None);
    }
    let raw = read_private(&dir.join("pin.sha256"))?;
    let hex = std::str::from_utf8(&raw).map_err(|_| ())?.trim();
    if hex.len() != 64 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(());
    }
    let mut server_pin = [0; 32];
    for (i, b) in server_pin.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| ())?;
    }
    Ok(Some(LiveTransportConfig {
        ca_pem: read_private(&dir.join("ca.pem"))?.to_vec(),
        chain_pem: read_private(&dir.join("chain.pem"))?.to_vec(),
        key_pem: read_private(&dir.join("key.pem"))?,
        server_pin,
        live_audio: true,
    }))
}
fn runtime(dir: &Path) -> Result<SoftphoneDesktopRuntime> {
    let vault = MacOsKeychainVault::login().map_err(|_| ())?;
    SoftphoneDesktopRuntime::new_with_transport(
        dir,
        Desktop::MacOs,
        vault,
        NativeAdapter::new(|| Permission::Undetermined, |_| {}),
        Arc::new(Services),
        identity(&dir.join("tunnel-identity"))?,
    )
    .map_err(|_| ())
}
fn contents(exe: &Path) -> Result<PathBuf> {
    let bin = exe.parent().ok_or(())?;
    Ok(if bin.ends_with("MacOS") {
        bin.parent().ok_or(())?.to_owned()
    } else {
        bin.join("gui/Contents")
    })
}
fn run() -> Result<()> {
    let exe = std::env::current_exe().map_err(|_| ())?;
    let contents = contents(&exe)?;
    if std::env::args_os().nth(1).is_some_and(|v| v == "--check") {
        if !contents.join("Resources/app.bundle.js").is_file() {
            return Err(());
        }
        #[cfg(not(embedded))]
        if !contents.join("MacOS/SoftphoneAppKit").is_file()
            || !contents.join("MacOS/SoftphoneLogin").is_file()
            || !contents.join("Resources/nsh/bundle.nshc").is_file()
        {
            return Err(());
        }
        return Ok(());
    }
    let dir = PathBuf::from(std::env::var_os("HOME").ok_or(())?)
        .join("Library/Application Support/com.thirdparty.softphone");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|_| ())?;
    let meta = fs::symlink_metadata(&dir).map_err(|_| ())?;
    if !meta.is_dir() {
        return Err(());
    }
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|_| ())?;
    }
    #[cfg(embedded)]
    return embedded::launch(&contents, runtime(&dir)?);
    #[cfg(not(embedded))]
    runner::launch(&contents, &exe, &dir)
}
fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

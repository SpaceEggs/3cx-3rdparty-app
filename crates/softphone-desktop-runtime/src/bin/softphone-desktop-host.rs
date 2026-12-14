#![forbid(unsafe_code)]
//! Local, bounded NDJSON transport. Only the RPC id and sanitized result
//! leave this process. Never reflect an unparsed request in an error.
use core_account::MAX_SIZE;
use host_desktop::{Desktop, NativeAdapter, Permission};
use serde::Deserialize;
use serde_json::{json, Value};
use softphone_desktop_runtime::{
    MemorySystemVault, ModuleError, NativeServices, SoftphoneDesktopRuntime,
};
use std::{
    fs::File,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use zeroize::Zeroizing;
use ModuleError::{InvalidRequest, Source, Storage};
type Result<T> = std::result::Result<T, ModuleError>;

#[derive(Default)]
struct Options {
    dir: PathBuf,
    memory: bool,
    #[cfg(debug_assertions)]
    fixture: Option<PathBuf>,
}
impl Options {
    fn parse() -> Result<Self> {
        let mut args = std::env::args_os().skip(1);
        let mut options = Self::default();
        while let Some(k) = args.next() {
            match k.to_str() {
                Some("--data-dir") if options.dir.as_os_str().is_empty() => {
                    options.dir = args.next().ok_or(InvalidRequest)?.into()
                }
                Some("--memory-vault") if !options.memory => options.memory = true,
                #[cfg(debug_assertions)]
                Some("--test-vault-file") if options.fixture.is_none() => {
                    options.fixture = Some(args.next().ok_or(InvalidRequest)?.into())
                }
                _ => return Err(InvalidRequest),
            }
        }
        if options.dir.as_os_str().is_empty() {
            return Err(InvalidRequest);
        }
        #[cfg(debug_assertions)]
        if options.memory && options.fixture.is_some() {
            return Err(InvalidRequest);
        }
        Ok(options)
    }
    fn isolated(&self) -> bool {
        #[cfg(debug_assertions)]
        {
            self.memory || self.fixture.is_some()
        }
        #[cfg(not(debug_assertions))]
        {
            false
        }
    }
}

struct Services {
    #[cfg(debug_assertions)]
    isolated: bool,
}
impl NativeServices for Services {
    // Never treat staging, parsing or an IPC flag as production verification.
    #[cfg(debug_assertions)]
    fn verify(&self, staged: &core_account::StagedImport) -> bool {
        let host = &staged.preview().pbx_host;
        self.isolated && (host.ends_with(".invalid") || host.ends_with(".test"))
    }
    #[cfg(debug_assertions)]
    fn microphone(&self) -> Option<Box<dyn audio_engine::AudioIo>> {
        if self.isolated {
            return Some(Box::new(
                audio_engine::LoopbackAudioIo::new(audio_engine::resample::Format::MONO_8K).ok()?,
            ));
        }
        #[cfg(feature = "device-audio")]
        {
            audio_engine::CpalAudioIo::open_input_test()
                .ok()
                .map(|io| Box::new(io) as Box<dyn audio_engine::AudioIo>)
        }
        #[cfg(not(feature = "device-audio"))]
        {
            None
        }
    }
    #[cfg(all(not(debug_assertions), feature = "device-audio"))]
    fn microphone(&self) -> Option<Box<dyn audio_engine::AudioIo>> {
        audio_engine::CpalAudioIo::open_input_test()
            .ok()
            .map(|io| Box::new(io) as Box<dyn audio_engine::AudioIo>)
    }
}
fn start(options: &Options) -> Result<SoftphoneDesktopRuntime> {
    let desktop = if cfg!(windows) {
        Desktop::Windows
    } else {
        Desktop::MacOs
    };
    let native = NativeAdapter::new(|| Permission::Denied, |_| {});
    let services = Arc::new(Services {
        #[cfg(debug_assertions)]
        isolated: options.isolated(),
    });
    #[cfg(debug_assertions)]
    if let Some(path) = &options.fixture {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&options.dir).map_err(|_| Storage)?;
        let vault = softphone_desktop_runtime::TestFileVault::open(&options.dir, path)?;
        return SoftphoneDesktopRuntime::new(&options.dir, desktop, vault, native, services);
    }
    if options.memory {
        return SoftphoneDesktopRuntime::new(
            &options.dir,
            desktop,
            MemorySystemVault::default(),
            native,
            services,
        );
    }
    #[cfg(target_os = "macos")]
    {
        SoftphoneDesktopRuntime::new(
            &options.dir,
            desktop,
            secure_store::MacOsKeychainVault::login()?,
            native,
            services,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(ModuleError::Unavailable)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u64,
    method: String,
    params: Value,
    #[serde(default)]
    jsonrpc: Option<String>,
}
fn source(path: &Path) -> Result<Vec<u8>> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("3cxconfig"))
    {
        return Err(Source);
    }
    let file = File::open(path).map_err(|_| Source)?;
    let meta = file.metadata().map_err(|_| Source)?;
    if !meta.is_file() || meta.len() > MAX_SIZE as u64 {
        return Err(Source);
    }
    read_source(file, MAX_SIZE + 1)
}
fn read_source(file: File, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(max));
    file.take(max as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Source)?;
    if bytes.len() > MAX_SIZE {
        return Err(Source);
    }
    Ok(std::mem::take(&mut *bytes))
}
fn rpc(host: &SoftphoneDesktopRuntime, r: Request, _isolated: bool) -> Result<Value> {
    if r.jsonrpc.is_some_and(|s| s != "2.0") {
        return Err(InvalidRequest);
    }
    let p = r.params;
    let string = |key: &str| p.get(key).and_then(Value::as_str).ok_or(InvalidRequest);
    match r.method.as_str() {
        "dispatch_ui_json" => Ok(Value::String(host.dispatch_ui_json(string("json")?))),
        "events_since" => {
            serde_json::from_str(&host.events_since(p["revision"].as_u64().ok_or(InvalidRequest)?)?)
                .map_err(|_| InvalidRequest)
        }
        "import_file" => {
            #[cfg(all(unix, debug_assertions))]
            if _isolated && p.get("pipe_length").is_some() {
                // Inherited, one-shot byte pipe for the integration test. The
                // provisioning document never enters JSON or the filesystem.
                let n = p["pipe_length"]
                    .as_u64()
                    .filter(|n| *n > 0 && *n <= MAX_SIZE as u64)
                    .ok_or(Source)? as usize;
                let data = read_source(File::open("/dev/fd/3").map_err(|_| Source)?, n)?;
                if data.len() != n {
                    return Err(Source);
                }
                return host.import_file_handle(data).map(Value::String);
            }
            host.import_file_handle(source(Path::new(string("path")?))?)
                .map(Value::String)
        }
        "test_microphone" => Ok(json!(host.test_microphone())),
        "choose_output" => Ok(json!(host.choose_output(
            serde_json::from_value(p["route"].clone()).map_err(|_| InvalidRequest)?
        ))),
        "save_diagnostics" => Ok(json!(
            host.save_diagnostics(Path::new(string("path")?), string("json")?)?
        )),
        "persist_history" => {
            host.persist_active_history()?;
            Ok(json!(true))
        }
        #[cfg(debug_assertions)]
        "test_history_page" if _isolated => {
            let rows = serde_json::from_value(p["items"].clone()).map_err(|_| InvalidRequest)?;
            host.commit_history_page(
                &core_model::AccountId(string("account_id")?.into()),
                None,
                Some("fixture-page".into()),
                rows,
            )?;
            Ok(json!(true))
        }
        "quit" => Ok(json!(host.quit(p["force"].as_bool().unwrap_or(false))?)),
        _ => Err(InvalidRequest),
    }
}
fn run() -> Result<()> {
    let options = Options::parse()?;
    let runtime = start(&options)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    const LIMIT: u64 = (MAX_SIZE * 2) as u64;
    loop {
        let mut line = Zeroizing::new(Vec::new());
        let n = input
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| InvalidRequest)?;
        if n == 0 {
            runtime.quit(true)?;
            return Ok(());
        }
        if n as u64 > LIMIT {
            return Err(InvalidRequest);
        }
        let mut id = None;
        let mut quit = false;
        let result = serde_json::from_slice::<Request>(&line)
            .map_err(|_| InvalidRequest)
            .and_then(|r| {
                id = Some(r.id);
                quit = r.method == "quit";
                rpc(&runtime, r, options.isolated())
            });
        let done = quit && matches!(result, Ok(Value::Bool(true)));
        let response = match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err(e) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":e.to_string()}})
            }
        };
        serde_json::to_writer(&mut output, &response).map_err(|_| Storage)?;
        output
            .write_all(b"\n")
            .and_then(|_| output.flush())
            .map_err(|_| Storage)?;
        if done {
            return Ok(());
        }
    }
}
fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

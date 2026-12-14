//! Reference AppKit + NSH (`longbridge/nsh` pinned commit `f850a2cf`) native
//! module wiring for `host/softphone`.
//!
//! Copy this into the signed macOS shell crate alongside `nsh-platform-macos`
//! and `softphone-desktop-runtime`. Only the 7 UI-facing methods cross the
//! `nshm` boundary; the engine, vault, credentials, and raw provisioning bytes
//! remain strictly inside native Rust memory.

/*
use std::path::PathBuf;
use std::sync::Arc;

use core_nshm_bridge::AudioRoute;
use host_desktop::{Desktop, NativeAdapter};
use nsh_platform_macos::{App, AppView, NativeModuleBuilder};
use secure_store::MacOsKeychainVault;
use softphone_desktop_runtime::{NativeServices, SoftphoneDesktopRuntime};

/// Register the process-owned `host/softphone` module before calling
/// `surface.load(App::Js(signed_bundle))`.
pub fn register_softphone_module(
    data_dir: PathBuf,
    native_adapter: NativeAdapter,
    services: Arc<dyn NativeServices>,
    shell_pickers: Arc<dyn ShellPickers>,
) -> Result<Arc<SoftphoneDesktopRuntime>, String> {
    let vault = MacOsKeychainVault::login().map_err(|_| "vault_init_failed".to_string())?;
    let runtime = Arc::new(
        SoftphoneDesktopRuntime::new(&data_dir, Desktop::MacOs, vault, native_adapter, services)
            .map_err(|e| format!("runtime_init_failed:{e}"))?,
    );

    let rt = Arc::clone(&runtime);
    let pickers = Arc::clone(&shell_pickers);

    NativeModuleBuilder::new("host/softphone")
        // 1. Serialized UI command dispatch (returns sanitized JSON response).
        .method("dispatch_ui_json", {
            let rt = Arc::clone(&rt);
            move |json: String| Ok::<String, String>(rt.dispatch_ui_json(&json))
        })
        // 2. Monotonic event stream (returns RevisionGap error on lag -> UI calls getSnapshot).
        .method("events_since", {
            let rt = Arc::clone(&rt);
            move |revision: u64| rt.events_since(revision).map_err(|e| e.to_string())
        })
        // 3. Native file/QR picker: reads bytes in native code, returns opaque handle or null.
        .method("pickSource", {
            let rt = Arc::clone(&rt);
            let pickers = Arc::clone(&pickers);
            move |method: String| -> Result<Option<String>, String> {
                match method.as_str() {
                    "file" | "drop" | "share" => {
                        let Some(bytes) = pickers.open_config_file() else {
                            return Ok(None);
                        };
                        rt.import_file_handle(bytes)
                            .map(Some)
                            .map_err(|e| e.to_string())
                    }
                    "camera" | "image" => {
                        let Some(qr) = pickers.decode_qr_locally(&method) else {
                            return Ok(None);
                        };
                        rt.import_qr_handle(&qr)
                            .map(Some)
                            .map_err(|e| e.to_string())
                    }
                    _ => Err("InvalidRequest".into()),
                }
            }
        })
        // 4. Save only the exact redacted diagnostics JSON issued by the engine after preview.
        .method("saveDiagnostics", {
            let rt = Arc::clone(&rt);
            let pickers = Arc::clone(&pickers);
            move |json: String| -> Result<bool, String> {
                let Some(dest) = pickers.choose_save_json_path() else {
                    return Ok(false);
                };
                rt.save_diagnostics(&dest, &json).map_err(|e| e.to_string())
            }
        })
        // 5. Bounded local microphone capture check (never hangs UI thread).
        .method("testMicrophone", {
            let rt = Arc::clone(&rt);
            move || Ok::<bool, String>(rt.test_microphone())
        })
        // 6. Open macOS Privacy & Security -> Microphone settings on explicit user request.
        .method("openSettings", {
            let pickers = Arc::clone(&pickers);
            move || {
                pickers.open_microphone_privacy_pane();
                Ok::<(), String>(())
            }
        })
        // 7. Enumerate CoreAudio outputs natively and apply the opaque AudioRoute.
        .method("chooseOutput", {
            let rt = Arc::clone(&rt);
            let pickers = Arc::clone(&pickers);
            move || -> Result<Option<AudioRoute>, String> {
                let selected = pickers.choose_audio_output();
                Ok(rt.choose_output(selected))
            }
        })
        .install();

    Ok(runtime)
}

/// AppKit dialogs and OS privacy settings provided by the signed macOS shell.
pub trait ShellPickers: Send + Sync + 'static {
    fn open_config_file(&self) -> Option<Vec<u8>>;
    fn decode_qr_locally(&self, method: &str) -> Option<String>;
    fn choose_save_json_path(&self) -> Option<PathBuf>;
    fn open_microphone_privacy_pane(&self);
    fn choose_audio_output(&self) -> Option<AudioRoute>;
}
*/

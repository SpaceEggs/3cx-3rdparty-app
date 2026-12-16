//! In-process NSH 0.9 registry for the pinned source build. AppSource::Bundle
//! is loaded by the platform delegate as AppView::load(App::Js(bundle)).
use super::SoftphoneDesktopRuntime;
use core_nshm_bridge::AudioRoute;
use nsh_core::{
    element::{dialog, Function, Module},
    file_dialog::{FileFilter, OpenDialog, SaveDialog},
    prelude::{blocking, module, open_url, pick_paths, pick_save_path, Registry},
    AlertDialogRequest, DialogButton, DialogButtonStyle, JsonValue,
};
use nsh_platform_macos::{run_app, set_ui_sets, AppOptions, AppSource, Bundle};
use std::{path::Path, sync::OnceLock};

static OWNER: OnceLock<SoftphoneDesktopRuntime> = OnceLock::new();
fn owner() -> Result<&'static SoftphoneDesktopRuntime, String> {
    OWNER.get().ok_or_else(unavailable)
}
fn unavailable() -> String {
    "Unavailable".to_owned()
}

#[module]
struct Native;

#[module(flat)]
impl Native {
    pub async fn dispatch_ui_json(json: String) -> Result<String, String> {
        let rt = owner()?;
        blocking(move || rt.dispatch_ui_json(&json))
            .await
            .map_err(|_| unavailable())
    }
    pub async fn events_since(revision: u64) -> Result<JsonValue, String> {
        let rt = owner()?;
        blocking(move || {
            let raw = rt.events_since(revision).map_err(|e| e.to_string())?;
            serde_json::from_str(&raw).map_err(|_| unavailable())
        })
        .await
        .map_err(|_| unavailable())?
    }
    pub async fn pick_source(method: String) -> Result<Option<String>, String> {
        if method == "image" {
            let filter = FileFilter::new(
                "图片",
                ["png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "bmp"],
            );
            let Some(mut files) = pick_paths(OpenDialog::files().filter(filter))
                .await
                .map_err(|_| unavailable())?
            else {
                return Ok(None);
            };
            let Some(path) = files.pop() else {
                return Ok(None);
            };
            let candidates = blocking(move || crate::qr_image::decode_qr_image(&path))
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| "image.no_qr".to_owned())?;
            if candidates.is_empty() {
                return Err("image.no_qr".to_owned());
            }
            let rt = owner()?;
            return blocking(move || {
                let mut last_error = unavailable();
                for qr in &candidates {
                    match rt.import_provisioning_url_detailed(qr) {
                        Ok(handle) => return Ok(Some(handle)),
                        Err(e) => last_error = e.code(),
                    }
                }
                Err(last_error)
            })
            .await
            .map_err(|_| unavailable())?;
        }
        if !matches!(method.as_str(), "file" | "drop" | "share") {
            return Err(unavailable());
        }
        let filter = FileFilter::new("3CX", ["3cxconfig"]);
        let Some(mut files) = pick_paths(OpenDialog::files().filter(filter))
            .await
            .map_err(|_| unavailable())?
        else {
            return Ok(None);
        };
        let Some(path) = files.pop() else {
            return Ok(None);
        };
        let rt = owner()?;
        blocking(move || {
            super::import(rt, &path)
                .map(Some)
                .map_err(|_| unavailable())
        })
        .await
        .map_err(|_| unavailable())?
    }
    pub async fn save_diagnostics(json: String) -> Result<bool, String> {
        let panel = SaveDialog::new()
            .file_name("diagnostics.json")
            .filter(FileFilter::new("JSON", ["json"]));
        let Some(path) = pick_save_path(panel).await.map_err(|_| unavailable())? else {
            return Ok(false);
        };
        let rt = owner()?;
        blocking(move || rt.save_diagnostics(&path, &json).map_err(|e| e.to_string()))
            .await
            .map_err(|_| unavailable())?
    }
    pub async fn test_microphone() -> Result<bool, String> {
        let rt = owner()?;
        blocking(move || rt.test_microphone())
            .await
            .map_err(|_| unavailable())
    }
    pub async fn open_settings() -> Result<(), String> {
        if !open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .await
        {
            return Err(unavailable());
        }
        Ok(())
    }
    pub async fn choose_output() -> Result<JsonValue, String> {
        let devices = blocking(audio_engine::device::list_output_devices)
            .await
            .map_err(|_| unavailable())?;
        let mut buttons = vec![DialogButton {
            text: "系统默认".into(),
            style: DialogButtonStyle::Default,
        }];
        buttons.extend(devices.iter().map(|d| DialogButton {
            text: d.label.clone(),
            style: DialogButtonStyle::Default,
        }));
        buttons.push(DialogButton {
            text: "取消".into(),
            style: DialogButtonStyle::Cancel,
        });
        let answer = dialog(AlertDialogRequest {
            id: 0,
            title: Some("音频输出".into()),
            message: None,
            buttons,
            cancelable: true,
            sheet: true,
            input: None,
        })
        .await;
        let route = match answer.index {
            0 => Some(AudioRoute::Default),
            i if i > 0 => devices
                .get(i as usize - 1)
                .map(|d| AudioRoute::DesktopDevice(d.id.clone())),
            _ => None,
        };
        serde_json::to_value(owner()?.choose_output(route)).map_err(|_| unavailable())
    }
}

// #[module] normally camel-cases everything. Keep both legacy RPC names
// byte-for-byte, using the very same generated argument decoders and calls.
const fn named(index: usize, name: &'static str) -> Function {
    let f = &Native::FUNCTIONS[index];
    Function {
        name,
        doc: f.doc,
        params: f.params,
        returns: f.returns,
        refs: f.refs,
        call: f.call,
        getter: f.getter,
        overloads: f.overloads,
    }
}
struct Softphone;
impl Module for Softphone {
    const NAME: &'static str = "Softphone";
    const DOC: &'static str = "";
    const FLAT: bool = true;
    const FUNCTIONS: &'static [Function] = &[
        named(0, "dispatch_ui_json"),
        named(1, "events_since"),
        named(2, "pickSource"),
        named(3, "saveDiagnostics"),
        named(4, "testMicrophone"),
        named(5, "openSettings"),
        named(6, "chooseOutput"),
    ];
}
pub fn launch(contents: &Path, rt: SoftphoneDesktopRuntime) -> super::Result<()> {
    let code = std::fs::read_to_string(contents.join("Resources/app.bundle.js")).map_err(|_| ())?;
    OWNER.set(rt).map_err(|_| ())?;
    let mut registry = Registry::ui_set("host/softphone");
    registry.module::<Softphone>();
    set_ui_sets(vec![nsh_base::registry(), registry]);
    let mut bundle = Bundle::source(code);
    bundle.app_id = Some("com.thirdparty.softphone".into());
    bundle.policy.declared = Some(
        nsh_core::access::Capabilities::from_json(
            &serde_json::json!({"picker":true,"openUrl":true,"windows":true,"application":true,"statusBar":true,"clipboard":true}),
        )
        .map_err(|_| ())?,
    );
    let status = run_app(
        AppSource::Bundle(bundle),
        AppOptions {
            title: "Softphone".into(),
            app_id: "com.thirdparty.softphone".into(),
            keep_alive_on_close: true,
            size: (1024, 780),
            ..Default::default()
        },
    );
    OWNER.get().ok_or(())?.quit(true).map_err(|_| ())?;
    if status == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(())
    }
}

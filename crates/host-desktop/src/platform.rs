use core_call::Effect;
use core_model::{CallId, Platform};
use core_nshm_bridge::AudioRoute;
use core_sip::Message;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    MacOs,
    Windows,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tray {
    MenuBar,
    SystemTray,
}
impl Desktop {
    pub fn tray(self) -> Tray {
        match self {
            Self::MacOs => Tray::MenuBar,
            Self::Windows => Tray::SystemTray,
        }
    }
    pub(crate) fn platform(self) -> Platform {
        match self {
            Self::MacOs => Platform::MacOs,
            Self::Windows => Platform::Windows,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Undetermined,
    Granted,
    Denied,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicAction {
    RequestOnce,
    AwaitDecision,
    Ready,
    OpenSystemSettings,
}
#[derive(Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    Attached(AudioRoute),
    Removed(AudioRoute),
}
pub trait DesktopAudioHost {
    fn microphone_status(&self) -> Permission;
    fn request_microphone(&mut self);
    fn select_default(&mut self);
    fn release_audio(&mut self);
}
pub trait IncomingPresenter {
    fn show(&mut self, id: &CallId);
    fn dismiss(&mut self, id: &CallId);
}
/// All callbacks enqueue nonblocking platform work. Never wait for SIP replies
/// or reenter the host. Process effects in FIFO order on the native side.
pub trait TrayAndLifecycleController {
    fn visibility(&mut self, tray: Tray, visible: bool, explain_quit: bool);
    fn pause_timers(&mut self);
    fn reconnect(&mut self, generation: u64);
    fn effect(&mut self, effect: Effect);
    fn try_deregister(&mut self, request: Message);
    fn release_network(&mut self);
}

/// Process-private work for the native queues. No Debug or serialization:
/// signaling effects may contain dial targets and DTMF.
pub enum NativeAction {
    Window {
        tray: Tray,
        visible: bool,
        explain_quit: bool,
    },
    ShowIncoming(CallId),
    DismissIncoming(CallId),
    RequestMicrophone,
    SelectDefault,
    PauseTimers,
    Reconnect(u64),
    Call(Effect),
    Deregister(Message),
    ReleaseAudio,
    ReleaseNetwork,
}

/// Connect to the main-loop dispatcher (AppKit main queue or Win32 posted
/// messages). The permission reader returns the shell's cached privacy status.
pub struct NativeAdapter {
    status: Box<dyn Fn() -> Permission + Send>,
    post: Box<dyn FnMut(NativeAction) + Send>,
}
impl NativeAdapter {
    pub fn observe_calls(mut self, sender: std::sync::mpsc::Sender<Effect>) -> Self {
        let mut post = self.post;
        self.post = Box::new(move |action| {
            if let NativeAction::Call(effect) = &action {
                let _ = sender.send(effect.clone());
            }
            post(action)
        });
        self
    }

    pub fn new(
        status: impl Fn() -> Permission + Send + 'static,
        post: impl FnMut(NativeAction) + Send + 'static,
    ) -> Self {
        Self {
            status: Box::new(status),
            post: Box::new(post),
        }
    }
}
impl DesktopAudioHost for NativeAdapter {
    fn microphone_status(&self) -> Permission {
        (self.status)()
    }
    fn request_microphone(&mut self) {
        (self.post)(NativeAction::RequestMicrophone)
    }
    fn select_default(&mut self) {
        (self.post)(NativeAction::SelectDefault)
    }
    fn release_audio(&mut self) {
        (self.post)(NativeAction::ReleaseAudio)
    }
}
impl IncomingPresenter for NativeAdapter {
    fn show(&mut self, id: &CallId) {
        (self.post)(NativeAction::ShowIncoming(id.clone()))
    }
    fn dismiss(&mut self, id: &CallId) {
        (self.post)(NativeAction::DismissIncoming(id.clone()))
    }
}
impl TrayAndLifecycleController for NativeAdapter {
    fn visibility(&mut self, tray: Tray, visible: bool, explain_quit: bool) {
        (self.post)(NativeAction::Window {
            tray,
            visible,
            explain_quit,
        })
    }
    fn pause_timers(&mut self) {
        (self.post)(NativeAction::PauseTimers)
    }
    fn reconnect(&mut self, generation: u64) {
        (self.post)(NativeAction::Reconnect(generation))
    }
    fn effect(&mut self, effect: Effect) {
        (self.post)(NativeAction::Call(effect))
    }
    fn try_deregister(&mut self, request: Message) {
        (self.post)(NativeAction::Deregister(request))
    }
    fn release_network(&mut self) {
        (self.post)(NativeAction::ReleaseNetwork)
    }
}

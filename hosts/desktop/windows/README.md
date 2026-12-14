# Win32 entry point

Target Windows 10 1809+ x64. The signed shell owns the message loop and
platform bindings. Keep the offline workspace independent of Win32 and NSH.

1. In the application entry point initialize the UI thread, create a hidden
   top-level frame and start a serialized control queue. Construct
   DesktopHost::new(Desktop::Windows, credman_windows(system), adapter) once.
   Use current-user generic credentials keyed by the exact target supplied
   by the adapter. Fail closed on size limits or storage failure.
2. On the UI thread retain the child Rc in the frame controller. Follow the
   [pinned Win32 API](https://github.com/longbridge/nsh/blob/f850a2cff93403216cbb6b9bc237fe44d89018dc/crates/nsh-platform-windows/src/app.rs).

   ```rust
   use nsh_platform_windows::{App, AppView};
   let surface = AppView::new(Some(frame_hwnd), options)?;
   let child = surface.hwnd();
   // Install the process-owned host/softphone module before loading JS.
   surface.load(App::Js(signed_bundle));
   surface.show();
   ```

3. Follow the [shared module contract](../README.md). Size the child to the
   client area on WM_SIZE and DPI changes. Post a private WM_APP message
   to drain the NativeAdapter queue. Keep action data in process memory.
   Add a Shell_NotifyIcon tray icon and recreate it on TaskbarCreated.
   On WM_CLOSE enqueue close_window and return zero. Hide the frame, show
   the first-close explanation, and route tray Show to restore.
4. Show incoming calls in an independent top-level popup keyed by CallId.
   Destroy it on dismissal. Map WM_POWERBROADCAST suspend and automatic
   resume to sleep and wake. Observe Windows microphone privacy and WASAPI
   endpoint changes. On denial offer ms-settings:privacy-microphone.
   Switch both WASAPI streams on SelectDefault.
5. Route tray Quit through confirmation. After Stopped drain teardown,
   delete the tray icon, stop the surface, destroy the frame and post quit.

## Release checks

- [ ] Explicitly list signed resources. Verify dependency licenses and
      microphone and optional camera capabilities for the package model.
- [ ] Authenticode sign and timestamp executables and installer. Verify
      signatures and publisher identity on a clean Windows installation.
- [ ] Test install, upgrade preserving credentials and history, migration
      rollback, privacy denial, offline exit and uninstall cleanup.

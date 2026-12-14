# AppKit entry point

Target macOS 14+ on Apple Silicon. Merge the adjacent usage strings into
the signed application's Info.plist. This is a wiring blueprint for the
external shell. The offline workspace has no AppKit or NSH dependency.

1. In applicationDidFinishLaunching create one serialized control queue.
   Construct DesktopHost::new(Desktop::MacOs, keychain_macos(system), adapter)
   there. Use a user Keychain generic password scoped to the bundle service
   and the adapter's account key. Preserve the old item on failure.
2. On the main thread use the [pinned AppKit API](https://github.com/longbridge/nsh/blob/f850a2cff93403216cbb6b9bc237fe44d89018dc/crates/nsh-platform-macos/src/app.rs).
   Retain the Rc in the window controller. The equivalent Rust sequence is

   ```rust
   use nsh_platform_macos::{App, AppView as NshAppView};
   let surface = NshAppView::new(mtm, options);
   window.setContentView(Some(&surface.view()));
   // Install the process-owned host/softphone module before loading JS.
   surface.load(App::Js(signed_bundle));
   ```

3. Follow the [shared module contract](../README.md). Route NativeAdapter posts
   back to the main queue. Install an NSStatusItem with Show and Quit.
   In windowShouldClose enqueue close_window, return false and orderOut on
   the visibility action. Show the explanation once. Reopen with restore
   and makeKeyAndOrderFront. Keep the application running without windows.
4. Use a separate incoming NSPanel or notification keyed by CallId, including
   when hidden. Remove pending and delivered notifications on dismissal.
   Observe NSWorkspace sleep and wake notifications. Feed AV capture audio
   authorization changes into the permission cache, request only on
   RequestMicrophone and offer Privacy & Security → Microphone on denial.
   Use Core Audio device listeners and apply SelectDefault to both streams.
5. In applicationShouldTerminate defer termination until the quit decision.
   Cancel on rejected confirmation. On Stopped drain local teardown, remove
   observers and status item, stop the surface and reply to AppKit.

## Release checks

- [ ] Verify explicit signed bundle resources and dependency licenses.
- [ ] Enable hardened runtime and required audio input and camera entitlements.
      Sign nested code first, then the app and distribution container.
- [ ] Notarize, staple, verify Gatekeeper on a clean Mac and test denied
      permissions, Keychain access, upgrade, rollback and uninstall.

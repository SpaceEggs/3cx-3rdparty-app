# Softphone for macOS

This package has its own Cargo workspace. Build from the repository root with an NSH 0.9.0 distribution on PATH, or set NSH_BIN to its executable. The build also recognizes the local prototype distribution by SHA-256. Keep the matching AppKit runtime installed beside the CLI.

```sh
cargo build --release --manifest-path hosts/desktop/macos/shell/Cargo.toml
./scripts/package-macos.sh --gui --out /tmp/softphone-macos-dist
/tmp/softphone-macos-dist/Softphone.app/Contents/MacOS/Softphone --check
```

The check validates the resource layout without opening a window, using the Keychain, or contacting a PBX. The package is ad hoc signed for local testing. Distribution requires a Developer ID signature and notarization.

## Runtime choices

* The offline build starts the precompiled NSH AppKit runner with release bytecode compiled from the allowlisted app sources. NSH creates the full-size window and status item. The runner is granted permission to spawn only its sibling `Softphone --service`. One Rust owner runs the serialized desktop host, Keychain, media and network session behind a private pipe. File and save panels use system AppKit through fixed JXA commands. No file contents or key material pass through the UI.
* `./scripts/package-macos.sh --embedded` builds the alternate in-process executable from `embedded/Cargo.toml`. It requires the pinned NSH checkout, its dependencies, and Rust 1.97 or newer. Use the matching NSH compiler. The native registry in `src/embedded.rs` registers the seven flat functions before `run_app` loads `app.bundle.js`. This path uses the platform's own open and save panels.

## Deployment

The private directory is `~/Library/Application Support/com.thirdparty.softphone/`. Put deployment material under its `tunnel-identity/` subdirectory, outside the application bundle. It expects `ca.pem` (server trust anchors), `chain.pem` (client certificate and issuer chain), `key.pem` (client private key), and `pin.sha256` (64 hex characters for the SHA-256 of server leaf DER). Restrict the directory to the current user. Missing deployment identity leaves the app offline. A partial identity fails startup. New accounts require successful registration before commit. Accounts saved before transport settings were persisted need reimporting for live service.

Closing the window keeps the call and registration alive. Use the menu bar to show the window or quit. The live worker accepts one dialog at a time and rejects a concurrent incoming invitation as busy. Only blind transfer is supported by this worker.

## Sign in with a 3CX account

The GUI bundle includes the signed SoftphoneLogin helper. From the account
switcher, choose Add account and then username/password login. Enter the
HTTPS origin of the PBX, including the port if needed. Complete password
and any two-factor challenge on the PBX's own page in a nonpersistent
WebKit session. Cross-origin sign-in providers are outside this flow.

Open Apps, display the mobile device provisioning QR, and choose Import.
Only the WebKit view of the Apps page is scanned, in memory. The helper
accepts a single same-origin provisioning URL and passes it to the Rust
service over a private pipe. The existing preview and explicit confirmation
still apply. PBXs that disable QR provisioning need another import method.
The helper is not required for existing registered accounts.

Test origin checks, OTP rejection, and a synthetic device QR locally with

```sh
xcrun swiftc -swift-version 6 -warnings-as-errors -D LOGIN_TEST hosts/desktop/macos/shell/Login.swift -o /tmp/softphone-login-check
/tmp/softphone-login-check
```

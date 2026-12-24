# Softphone for macOS

This package has its own Cargo workspace. Build from the repository root with an NSH 0.10.1 distribution on PATH, or set NSH_BIN to its executable. The build also recognizes the local prototype distribution by SHA-256. Keep the matching AppKit runtime installed beside the CLI.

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

The private directory is `~/Library/Application Support/com.thirdparty.softphone/`. Put deployment material under its `tunnel-identity/` subdirectory, outside the application bundle. It expects `ca.pem` (server trust anchors), `chain.pem` (client certificate and issuer chain), and `key.pem` (client private key). An optional `pin.sha256` must contain 64 hex characters for the SHA-256 of the server leaf DER. Invalid or unreadable pins fail startup. Mismatches fail TLS. Only directly CA-signed X.509 v1 leaves can omit hostname verification. Without a pin this identifies an issuer, not a particular PBX. Keep existing trusted pins when possible. Restrict the directory to the current user. Missing deployment identity leaves the app offline. A partial identity fails startup. New accounts require successful registration before commit. Accounts saved before transport settings were persisted need reimporting for live service.

Closing the window keeps the call and registration alive. Use the menu bar to show the window or quit. The live worker accepts one dialog at a time and rejects a concurrent incoming invitation as busy. Only blind transfer is supported by this worker.

## Sign in with a 3CX account

Choose Add Account in the account switcher. The centered form replaces
the workspace, leaving the sidebar available. Enter the HTTPS server address
(with port when needed), email or extension, and password. The masked field
belongs to the main window. A signed headless helper receives credentials
over private pipes and keeps a single ephemeral session for the challenge
and code retries. Changing the credentials, leaving the page, an incoming
call or three minutes of inactivity while waiting for a code ends the session.
No rejected credential is retried automatically.

The helper uses the PBX Web Client login contract at
`/webclient/api/Login/GetAccessToken` and the authenticated user's own
`GET /xapi/v1/MyUser/Pbx.GenerateProvLink()`. The server must support both.
No browser or QR is involved. The helper rejects HTTP redirects and passes
only a same-origin device URL through a private pipe. The service verifies
the downloaded configuration and registers the extension before committing
it. Manual imports still require confirmation.

Run the offline native contract tests from the repository root with

```sh
xcrun swiftc -swift-version 6 -parse-as-library -warnings-as-errors -D LOGIN_TEST hosts/desktop/macos/shell/Login.swift -o /tmp/softphone-login-check
/tmp/softphone-login-check
```

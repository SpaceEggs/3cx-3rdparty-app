# Desktop shell contract

Keep the control queue alive across navigation, window replacement and tray
residency. Only the process owner constructs DesktopHost. Register the nshm
module named host/softphone before the signed local app bundle starts. Match
the Host interface in app/src/state/store.ts and the Transport interface in
app/src/bridge/client.ts. Never export the engine, native callbacks or vault.

| Module member | Binding |
| --- | --- |
| dispatch_ui_json | Queue the JSON string to DesktopHost::dispatch_ui_json and resolve the response string. Reject host failures with a sanitized category. |
| events_since | Resolve the array for the supplied revision. Reject revision gaps so the client requests getSnapshot. |
| pickSource | File picker and drop use import_file. Screen and camera QR decoders use import_qr. Return the handle or null when cancelled, no QR is visible, or capture permission is unavailable. Keep screen and file options after camera denial. |
| prepareScreenQr | Preflight macOS screen capture permission without logging. If it is not effective yet, request it once per process and resolve false so the UI can direct the user to enable it and restart the app. |
| openScreenSettings | Open the platform Screen Recording privacy pane on explicit user action. |
| testMicrophone | Run microphone on user request. Resolve true only after a successful local capture test. |
| openSettings | Open the platform microphone privacy pane on explicit user action. |
| chooseOutput | Enumerate current endpoints and return an opaque AudioRoute or null. Apply selectRoute through the normal command path. |
| saveDiagnostics | Save only the engine's redacted export after preview and user file selection. |

After preview confirmation prepare a native verification_job and return
verified with the original generation and preview ID before commit. Validate
TLS, issuance and account identity. Never follow redirects inside the HTTP
client. Use a bounded worker for source I/O. No third-party image service.
Use take_removal_notice to explain that the user retains the original file.

On Reconnect capture the generation in every worker. Open the approved
transport, register with its local socket, send RegistrationEvent::Send,
feed replies to sip_response and drive tick with monotonic milliseconds.
Report health separately for network, registration and media. On wake
revalidate the original dialog and both media directions using the sequence
in VerifyDialogMedia. Keep ticking during recovery. Never synthesize a dial.

Route SIP inputs through callback and native buttons through dispatch with
stable request IDs. Process NativeAction in order. Gate capture before
signaling, keep real-time audio independent of the UI, and dismiss ringing
on StopRing or Release. Hide caller details when locked. Ask quit(false)
first. Only on explicit confirmation call quit(true). Attempt the supplied
local deregistration without waiting for replies. Release devices and
network even offline. Quitting disables incoming calls until next launch.

Package only allowlisted signed assets. Exclude development loaders, private
keys, imports, recordings and diagnostic samples. Keep logs free of source
paths, QR content, URLs, credentials, SIP, SDP, numbers and media. Verify
encrypted per-account history and recoverable migrations before release.

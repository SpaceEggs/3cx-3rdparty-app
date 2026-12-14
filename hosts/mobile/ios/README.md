# iOS integration checklist

This is a target blueprint for iOS 15+ arm64. Supply ProcessHost and the pinned NSH view factory in the native build. No Swift binding is linked by Cargo.

- At application launch restore the authenticated vault record and retain one IncomingHost before scene creation. Keep an install marker outside backups. Discard orphaned Keychain records when it disappears. Use device-only Keychain protection appropriate for locked operation. Test before first unlock separately.
- Merge the plist fragment, localize prompts and enable Push Notifications and background VoIP/audio in the signed target. Verify the project's own bundle identifier, VoIP topic, entitlement, certificate and production profile independently from sandbox. Check the sender has permission for this application.
- Validate PushKit reporting obligations and completion exactly once on real hardware, including duplicate, invalidated and stale deliveries. Block release if delivery cannot be authenticated and reported correctly. Never wait for registration, a scene or microphone permission before reporting a valid call.
- Use playAndRecord / voiceChat with Bluetooth hands-free input and output, one echo canceller and CallKit activation. Wire route removal to unplugged and cellular interruptions to Interrupted / InterruptionEnded. Resume only by explicit user action.
- Decode QR locally. Share sheet and document picker feed the same verified staged import. Keep file access available after camera denial. Never retain the image or raw configuration in logs.
- Package allowlisted signed assets only. Exercise signed upgrade, database migration rollback, encrypted per-account history and logout cleanup. Verify license and branding rights.

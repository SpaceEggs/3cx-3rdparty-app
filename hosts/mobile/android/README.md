# Android integration checklist

API 26+ arm64 blueprint. Implement PhoneApp and ProcessHost in the signed application. Supply NshView from the pinned NSH build. The manifest is a merge fragment.

- Register a self-managed PhoneAccount for Calls. Map the opaque internal CallId to a single Connection. On report failure send NetworkFailure. On confirmed two-way media call setActive. On release finish the connection, cancel notifications, timers and foreground work, and abandon focus.
- Add the channel receiver and foreground phoneCall/microphone service in the applicable source set. Check runtime permissions, background start eligibility, call notification channel, full-screen eligibility, lock-screen privacy and battery restrictions on each OS version. Test permission denial. Start capture only when authorized.
- Route input and output together on the communication device. Test wired and Bluetooth removal, audio focus loss, cellular interruption and manual resume. Keep a single echo canceller.
- Decode camera QR locally. Support document picker and share intents with bounded reads, including after camera denial. Use opaque import handles. Encrypt credentials, bindings and per-account history with Keystore-protected keys. Keep installation identity in no-backup storage.
- Sign each flavor with project-owned identity. Check package, signing fingerprint, provider project, sender authorization, release signing and upgrade compatibility. Package only explicitly listed signed resources. Verify migration rollback, logout isolation, diagnostics and dependency licenses.

| Flavor | Required device evidence |
| --- | --- |
| FCM GMS | Own Firebase project, authorized PBX sender, Google services present, token rotation and real locked call |
| Huawei HMS China | Mainland hardware first, Android app compatibility, HMS eligibility and delivery to this signed package |
| Xiaomi, OPPO, vivo | Separate mainland devices, OS versions, official package sources, actual providers, third-party eligibility and results per vendor |

A disabled-GMS emulator cannot qualify. Record native HarmonyOS separately as out of scope. Never reuse official identities or introduce a relay.

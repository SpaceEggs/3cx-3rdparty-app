import type { UiCommand, UiResponse, UiEvent, EngineEvent } from "./contracts";

// Rust reads this JSON literal directly. Keep each variant represented.
const examples = {
  "commands": [
    {"type":"previewImport","source_handle":"s","request_id":"r0"},
    {"type":"cancelPreview","preview_id":"p","request_id":"r1"},
    {"type":"commitImport","preview_id":"p","options":{"confirm_extension_identity":true,"replace":null},"request_id":"r2"},
    {"type":"removeAccount","account_id":"a","request_id":"r3"},
    {"type":"switchAccount","account_id":"a","request_id":"r3b"},
    {"type":"markVoicemailRead","voicemail_id":"v1","request_id":"r3c"},
    {"type":"getRecordingTranscript","recording_id":"rec-1","request_id":"r3d"},
    {"type":"setPresence","profile":"Away","request_id":"r4"},
    {"type":"dial","account_id":"a","target":"123","request_id":"r5"},
    {"type":"answer","call_id":"c","request_id":"r6"},
    {"type":"decline","call_id":"c","request_id":"r7"},
    {"type":"end","call_id":"c","request_id":"r8"},
    {"type":"mute","call_id":"c","muted":true,"request_id":"r9"},
    {"type":"hold","call_id":"c","held":true,"request_id":"r10"},
    {"type":"sendDtmf","call_id":"c","digit":"#","request_id":"r11"},
    {"type":"selectRoute","call_id":"c","route":{"DesktopDevice":"abc"},"request_id":"r12"},
    {"type":"transferBlind","call_id":"c","target":"123","request_id":"r13"},
    {"type":"startConsult","call_id":"c","target":"123","request_id":"r14"},
    {"type":"completeTransfer","orig_call_id":"c","consult_call_id":"d","request_id":"r15"},
    {"type":"cancelConsult","orig_call_id":"c","consult_call_id":"d","request_id":"r16"},
    {"type":"listHistory","cursor":null,"filter":"Missed","query":null},
    {"type":"getSnapshot"},
    {"type":"previewDiagnostics"},
    {"type":"exportDiagnostics"}
  ],
  "responses": [
    {"type":"ok"},
    {"type":"accountPreview","import":{"preview_id":"p","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false}}},
    {"type":"accountState","account":{"account_id":"a","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false},"capabilities":{"dial":"Verified","history":"Pending","push":"Pending"}}},
    {"type":"historyPage","items":[{"account_id":"a","call_id":"c","server_id":null,"direction":"Outgoing","peer_name":null,"peer_number":"123","anonymous":false,"result":"Answered","started_at_utc":10,"answered_at_utc":11,"ended_at_utc":13,"duration_sec":2,"source":"Local","sync_status":"Pending"}],"next":null},
    {"type":"snapshot","snapshot":{"revision":1,"account":{"account_id":"a","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false},"capabilities":{"dial":"Verified","history":"Pending","push":"Pending"}},"profile":"Away","profile_labels":{"custom1":"Lunch 22"},"health":{"network":"Wifi","tunnel":"Connected","registration":"Registered","media":"Ready","push":"Reachable","generation":1},"status":{"indicator":"Away","readiness":"ReadyToCall","foreground_only":false},"calls":[{"summary":{"account_id":"a","call_id":"c","direction":"Outgoing","phase":"Connected","hold":"Held","muted":true,"transfer_mode":"Consultative","transfer_state":"Consulting","consult_call_id":"d"},"duration_ms":23,"peer_name":null,"peer_number":"123"}],"route":{"DesktopDevice":"abc"},"missed_count":0,"preview":null}},
    {"type":"diagnosticScopePreview","scope":{"included":["app_build"],"excluded":["tokens"]}},
    {"type":"diagnostics","json":"{}"},
    {"type":"error","error":{"code":"busy","retryable":true,"user_action":"Retry","diag_id":"abcd"}}
  ],
  "events": [
    {"revision":1,"request_id":null,"payload":{"type":"accountChanged","account":{"account_id":"a","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false},"capabilities":{"dial":"Verified","history":"Pending","push":"Pending"}}}},
    {"revision":2,"request_id":null,"payload":{"type":"previewChanged","preview":{"preview_id":"p","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false}}}},
    {"revision":2,"request_id":null,"payload":{"type":"accountsChanged","accounts":[{"account_id":"a","preview":{"extension":"999","pbx_host":"example.test","account_name":null,"requires_identity_confirmation":false},"active":true}]}},
    {"revision":2,"request_id":null,"payload":{"type":"contactsChanged","contacts":[{"id":"team:101","external":false,"display_name":"Alice","extension":"101","number":null,"group_ids":["g1"],"avatar":null}],"groups":[{"id":"g1","name":"团队"}]}},
    {"revision":2,"request_id":null,"payload":{"type":"voicemailsChanged","items":[{"id":"v1","from_name":"Alice","from_number":"101","received_at_utc":10,"duration_sec":5,"unread":true,"transcript":null}]}},
    {"revision":2,"request_id":null,"payload":{"type":"recordingsChanged","items":[{"id":"r1","peer_name":"Alice","peer_number":"101","direction":"Incoming","started_at_utc":10,"duration_sec":5}],"permitted":true}},
    {"revision":2,"request_id":null,"payload":{"type":"qualityReportsChanged","reports":{"c":{"call_key":"c","grade":"Good","mos":4.2,"jitter_ms":5.0,"packet_loss_pct":0.1,"latency_ms":32.0,"codec":"PCMA"}}}},
    {"revision":3,"request_id":null,"payload":{"type":"reachabilityChanged","health":{"network":"Wifi","tunnel":"Connected","registration":"Registered","media":"Ready","push":"Reachable","generation":1},"profile":"Away","profile_labels":{"custom2":"Trip"},"status":{"indicator":"Away","readiness":"ReadyToCall","foreground_only":false}}},
    {"revision":4,"request_id":null,"payload":{"type":"callChanged","call":{"summary":{"account_id":"a","call_id":"c","direction":"Outgoing","phase":"Connected","hold":"Held","muted":true,"transfer_mode":"Consultative","transfer_state":"Consulting","consult_call_id":"d"},"duration_ms":23,"peer_name":null,"peer_number":"123"}}},
    {"revision":5,"request_id":null,"payload":{"type":"callEnded","call_id":"c"}},
    {"revision":6,"request_id":null,"payload":{"type":"mediaChanged","call_id":"c","route":{"DesktopDevice":"abc"},"fallback_notice":false}},
    {"revision":7,"request_id":null,"payload":{"type":"transferChanged","orig_call_id":"c","consult_call_id":"d","state":"Consulting"}},
    {"revision":8,"request_id":null,"payload":{"type":"historyChanged","missed_count":0}},
    {"revision":9,"request_id":null,"payload":{"type":"avatarsChanged","avatar":"data:image/png;base64,AA==","peer_avatars":{"805":"data:image/png;base64,AA=="},"peer_names":{"805":"Alice"}}},
    {"revision":10,"request_id":null,"payload":{"type":"actionFailed","error":{"code":"busy","retryable":true,"user_action":"Retry","diag_id":"abcd"}}}
  ]
} satisfies { commands: UiCommand[]; responses: UiResponse[]; events: UiEvent[] };

type Covered<T extends never> = T;
export type MissingCommands = Covered<Exclude<UiCommand["type"], typeof examples.commands[number]["type"]>>;
export type MissingResponses = Covered<Exclude<UiResponse["type"], typeof examples.responses[number]["type"]>>;
export type MissingEvents = Covered<Exclude<EngineEvent["type"], typeof examples.events[number]["payload"]["type"]>>;

import { test, expect, mock } from "bun:test";
import type {
  UiSnapshot,
  UiCommand,
  UiResponse,
  LiveCall,
  UiEvent,
  CallHistoryItem,
} from "../bridge/contracts";
import { canComplete } from "../state/models";

// Exercise the store against an in-memory NSH signal and native module boundary.
const commands: UiCommand[] = [];
const events: UiEvent[] = [];
const account = {
  account_id: "a",
  preview: {
    pbx_host: "example.test",
    account_name: null,
    extension: "001",
    requires_identity_confirmation: false,
  },
  capabilities: { dial: "Verified", history: "Pending", push: "Pending" },
} as const;
const snap: UiSnapshot = {
  revision: 1,
  account,
  profile: "Available",
  health: {
    network: "Wifi",
    registration: "Registered",
    tunnel: "Connected",
    media: "Ready",
    push: "Pending",
    generation: 0,
  },
  status: { readiness: "ReadyToCall", indicator: "Available", foreground_only: false },
  preview: null,
  calls: [],
  route: "Default",
  missed_count: 0,
};
const row: CallHistoryItem = {
  account_id: "a",
  call_id: "b",
  server_id: null,
  direction: "Incoming",
  peer_name: null,
  peer_number: "002",
  anonymous: false,
  result: "Answered",
  started_at_utc: 10,
  answered_at_utc: 11,
  ended_at_utc: 14,
  duration_sec: 3,
  source: "Local",
  sync_status: "Pending",
};
const transport = {
  dispatch_ui_json(json: string) {
    const cmd: UiCommand = JSON.parse(json);
    commands.push(cmd);
    const result: UiResponse =
      cmd.type === "getSnapshot"
        ? { type: "snapshot", snapshot: snap }
        : cmd.type === "listHistory"
          ? { type: "historyPage", items: [row], next: null }
          : { type: "ok" };
    return JSON.stringify(result);
  },
  async events_since(rev: number) {
    return events.filter((e) => e.revision > rev);
  },
};
await mock.module("nsh", () => ({
  platform: { os: "ios" },
  windowSize: () => ({ width: 390, height: 820 }),
  colorScheme: () => "light",
  signal: <T>(value: T) =>
    Object.assign(() => value, {
      set: (x: T) => {
        value = x;
      },
      update: (fn: (old: T) => T) => {
        value = fn(value);
      },
    }),
  computed: (fn: () => unknown) => fn,
  nativeModule: () => transport,
}));
const store = await import("../state/store");
const leg = (id: string): LiveCall => ({
  peer_name: id,
  peer_number: null,
  duration_ms: 3000,
  summary: {
    account_id: "a",
    call_id: id,
    phase: "Connected",
    hold: "Active",
    direction: "Outgoing",
    muted: false,
    transfer_mode: null,
    transfer_state: "Idle",
    consult_call_id: null,
  },
});
test("live call survives theme, tab, and transfer failure until its own end", async () => {
  commands.length = 0;
  events.length = 0;
  snap.account = account;
  snap.revision++;
  const b = leg("b"),
    c = leg("c");
  Object.assign(b.summary, {
    hold: "Held",
    transfer_state: "Consulting",
    transfer_mode: "Consultative",
    consult_call_id: "c",
  });
  snap.calls = [b, c];
  await store.refresh();
  expect(canComplete(store.original(), store.consult())).toBe(true);
  store.collapsed.set(true);
  store.tab.set("设置");
  store.appearance.set("深色");
  expect(store.current()?.summary.call_id).toBe("c");
  expect(commands.map((c) => c.type)).toEqual(["getSnapshot", "listHistory"]);
  events.push(
    {
      revision: snap.revision + 1,
      request_id: null,
      payload: { type: "transferChanged", orig_call_id: "b", consult_call_id: "c", state: "Failed" },
    },
    { revision: snap.revision + 2, request_id: null, payload: { type: "callEnded", call_id: "b" } },
  );
  await store.send({ type: "mute", call_id: "c", muted: true });
  expect(store.orphan()).toMatchObject({ name: "b", id: "c" });
  expect(canComplete(store.original(), store.current())).toBe(false);
  expect(store.current()?.summary.call_id).toBe("c");
  events.push({
    revision: snap.revision + 3,
    request_id: null,
    payload: { type: "callEnded", call_id: "c" },
  });
  await store.send({ type: "end", call_id: "c" });
  expect(store.current()).toBeUndefined();
  expect(store.orphan()).toBeNull();
  snap.revision += 3;
});
test("account boundary clears previous detail and rejects old rows", async () => {
  snap.calls = [];
  snap.account = account;
  snap.revision++;
  await store.refresh();
  await store.loadHistory();
  expect(store.history().length).toBe(1);
  store.detail.set(row);
  store.number.set("003");
  store.query.set("002");
  snap.account = { ...account, account_id: "other" };
  snap.revision++;
  await store.refresh();
  await store.loadHistory();
  expect(store.history()).toEqual([]);
  expect(store.detail()).toBeNull();
  expect(store.query()).toBe("");
  expect(store.number()).toBe("");
});

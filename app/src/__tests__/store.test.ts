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
import { darkTrayIcon, lightTrayIcon } from "../theme/trayIcons";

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
let notify: (() => void) | undefined;
const transport = {
  onEvents(listener: () => void) {
    notify = listener;
    return () => { notify = undefined; };
  },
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
let systemScheme = "light";
await mock.module("nsh", () => ({
  platform: { os: "ios" },
  windowSize: () => ({ width: 390, height: 820 }),
  colorScheme: () => systemScheme,
  signal: <T>(value: T) =>
    Object.assign(() => value, {
      set: (x: T) => {
        value = x;
      },
      update: (fn: (old: T) => T) => {
        value = fn(value);
      },
    }),
  effect: (fn: () => void) => fn(),
  cleanup: () => {},
  computed: (fn: () => unknown) => fn,
  nativeModule: () => transport,
}));
const store = await import("../state/store");
test("tray follows system appearance and honors explicit overrides", () => {
  const previous = store.appearance();
  try {
    store.appearance.set("系统");
    expect(store.trayIcon()).toBe(lightTrayIcon);
    systemScheme = "dark";
    expect(store.trayIcon()).toBe(darkTrayIcon);
    store.appearance.set("浅色");
    expect(store.trayIcon()).toBe(lightTrayIcon);
    systemScheme = "light";
    store.appearance.set("深色");
    expect(store.trayIcon()).toBe(darkTrayIcon);
    store.appearance.set("系统");
    expect(store.trayIcon()).toBe(lightTrayIcon);
  } finally {
    systemScheme = "light";
    store.appearance.set(previous);
  }
});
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

test("push coalesces bursts, drains in-flight changes and stops listening on teardown", async () => {
  await store.refresh();
  const original = transport.events_since;
  let reads = 0;
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  transport.events_since = async (revision) => {
    reads++;
    if (reads === 1) {
      await gate;
      return [];
    }
    return [{ revision: revision + 1, request_id: null,
      payload: { type: "historyChanged", missed_count: 7 } }];
  };
  const stop = store.start();
  try {
    notify?.();
    notify?.();
    release();
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(reads).toBe(2);
    expect(store.state()?.missed_count).toBe(7);
    await new Promise<void>((resolve) => setTimeout(resolve, 450));
    expect(reads).toBe(2);
  } finally {
    stop();
    transport.events_since = original;
  }
  expect(notify).toBeUndefined();
});

test("password login stages and registers the authenticated extension without a manual import", async () => {
  const original = transport.dispatch_ui_json;
  const previous = snap.account;
  const preview = { preview_id: "login-preview", preview: account.preview };
  const next = { ...account, account_id: "logged-in" };
  const steps: UiCommand[] = [];
  transport.dispatch_ui_json = (json) => {
    const cmd = JSON.parse(json) as UiCommand;
    if (cmd.type === "previewImport") {
      steps.push(cmd);
      snap.revision++;
      snap.preview = preview;
      return JSON.stringify({ type: "accountPreview", import: preview });
    }
    if (cmd.type === "commitImport") {
      steps.push(cmd);
      snap.revision++;
      snap.account = next;
      snap.preview = null;
      return JSON.stringify({ type: "accountState", account: next });
    }
    if (cmd.type === "cancelPreview") {
      steps.push(cmd);
      snap.revision++;
      snap.preview = null;
      return JSON.stringify({ type: "ok" });
    }
    return original(json);
  };
  try {
    await store.refresh();
    store.accountPage.set("add");
    expect(store.onboarding()).toBe(true);
    expect(store.modal()).toBeNull();
    await store.configureLogin("opaque-handle", () => true);
    expect(steps.map(x => x.type)).toEqual(["previewImport", "commitImport"]);
    expect(steps[1]).toMatchObject({
      preview_id: preview.preview_id,
      options: { replace: null, add_account: true },
    });
    expect(store.state()?.account?.account_id).toBe(next.account_id);
    expect(store.modal()).toBeNull();
    expect(store.tab()).toBe("按键");
    expect(store.onboarding()).toBe(false);
    steps.length = 0;
    let open = true;
    await store.configureLogin("cancelled-handle", () => { const wasOpen = open; open = false; return wasOpen; });
    expect(steps.map(x => x.type)).toEqual(["previewImport", "cancelPreview"]);
  } finally {
    transport.dispatch_ui_json = original;
    snap.preview = null;
    snap.account = previous;
    snap.revision++;
    await store.refresh();
  }
});

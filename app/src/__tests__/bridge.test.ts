import { expect, test } from "bun:test";
import { reduceEvent, SoftphoneBridgeClient } from "../bridge/client";
import type { UiSnapshot, UiCommand, UiEvent, EngineEvent } from "../bridge/contracts";

function snapshot(revision: number): UiSnapshot {
  return {
    revision,
    profile: "Available",
    account: null,
    health: {
      network: "Offline",
      registration: "Unregistered",
      tunnel: "Disabled",
      media: "Unknown",
      push: "Pending",
      generation: 0,
    },
    status: { readiness: "Offline", indicator: "Offline", foreground_only: false },
    preview: null,
    calls: [],
    route: "Default",
    missed_count: 0,
  };
}
const event = (
  revision: number,
  payload: EngineEvent = { type: "historyChanged", missed_count: revision },
): UiEvent => ({ revision, payload, request_id: null });
function setup() {
  const commands: UiCommand[] = [],
    states: UiSnapshot[] = [];
  let engine = snapshot(1);
  const client = new SoftphoneBridgeClient(
    {
      dispatch_ui_json(json) {
        const cmd: UiCommand = JSON.parse(json);
        commands.push(cmd);
        return JSON.stringify(
          cmd.type === "getSnapshot" ? { type: "snapshot", snapshot: engine } : { type: "ok" },
        );
      },
      async events_since() {
        throw Error("revision_gap");
      },
    },
    (s) => states.push(s),
  );
  return {
    client,
    commands,
    states,
    advance: (revision: number) => {
      engine = snapshot(revision);
    },
  };
}
test("concurrent writes generate unique engine-safe IDs, reads stay unmodified", async () => {
  const { client, commands } = setup();
  await Promise.all(
    Array.from({ length: 100 }, () => client.dispatch({ type: "hold", call_id: "c", held: true })),
  );
  const ids = commands.map((c) => ("request_id" in c ? c.request_id : ""));
  expect(new Set(ids).size).toBe(100);
  expect(ids.every((id) => /^[a-zA-Z0-9._-]{1,128}$/.test(id))).toBe(true);
  await client.getSnapshot();
  expect(commands.at(-1)).toEqual({ type: "getSnapshot" });
});
test("label-only updates reach the store and account removal clears them", async () => {
  const { client, states } = setup();
  await client.getSnapshot();
  const { profile, health, status } = snapshot(1);
  const labels = { custom1: "Lunch 22", custom2: "Bussiness Trip" };
  await client.receive(event(2, { type: "reachabilityChanged", profile, health, status, profile_labels: labels }));
  expect(states.at(-1)?.profile_labels).toEqual(labels);
  await client.receive(
    event(3, {
      type: "avatarsChanged",
      avatar: "data:image/png;base64,AA==",
      peer_avatars: { "805": "data:image/png;base64,BB==" },
    }),
  );
  expect(states.at(-1)?.avatar).toBe("data:image/png;base64,AA==");
  expect(states.at(-1)?.peer_avatars).toEqual({ "805": "data:image/png;base64,BB==" });
  // Same-account capability update preserves profile_labels and avatars.
  const sameAcct = states.at(-1)?.account;
  if (sameAcct) {
    await client.receive(
      event(4, {
        type: "accountChanged",
        account: { ...sameAcct, capabilities: { ...sameAcct.capabilities, history: "Verified" } },
      }),
    );
    expect(states.at(-1)?.profile_labels).toEqual(labels);
    expect(states.at(-1)?.avatar).toBe("data:image/png;base64,AA==");
  }
  await client.receive(event(sameAcct ? 5 : 4, { type: "accountChanged", account: null }));
  expect(states.at(-1)?.profile_labels).toEqual({});
  expect(states.at(-1)?.avatar).toBeNull();
  expect(states.at(-1)?.peer_avatars).toEqual({});
});
test("gap snapshot supersedes buffered and duplicate events", async () => {
  const { client, advance, states, commands } = setup();
  await client.getSnapshot();
  advance(7);
  await Promise.all([client.receive(event(5)), client.receive(event(6))]);
  await client.receive(event(7));
  await client.receive(event(2));
  expect(commands.length).toBe(2);
  expect(states.map((s) => s.revision)).toEqual([1, 7]);
  expect(states.at(-1)?.missed_count).toBe(0);
});
test("apply contiguous tail after snapshot and refuse stale snapshots", async () => {
  const { client, advance, states } = setup();
  await client.getSnapshot();
  advance(3);
  await client.receive(event(4));
  advance(1);
  await client.getSnapshot();
  expect(client.revision).toBe(4);
  expect(states.map((s) => s.revision)).toEqual([1, 3, 4]);
  expect(states.at(-1)?.missed_count).toBe(4);
});
test("unresolved gaps cannot advance revision, poll recovers from native gap", async () => {
  const { client, advance } = setup();
  await client.getSnapshot();
  await expect(client.receive(event(8))).rejects.toThrow("Revision gap");
  expect(client.revision).toBe(1);
  advance(10);
  await client.poll();
  expect(client.revision).toBe(10);
});
test("terminal transfer before callEnded keeps the consultation leg", async () => {
  const { client, states } = setup();
  await client.getSnapshot();
  for (const [i, id] of ["b", "c"].entries())
    await client.receive(
      event(i + 2, {
        type: "callChanged",
        call: {
          peer_name: null,
          peer_number: null,
          duration_ms: 0,
          summary: {
            account_id: "a",
            call_id: id,
            direction: "Incoming",
            phase: "Connected",
            hold: i ? "Active" : "Held",
            muted: false,
            transfer_mode: i ? null : "Consultative",
            transfer_state: i ? "Idle" : "Consulting",
            consult_call_id: i ? null : "c",
          },
        },
      }),
    );
  await client.receive(
    event(4, { type: "transferChanged", orig_call_id: "b", consult_call_id: "c", state: "Failed" }),
  );
  expect(states.at(-1)?.calls[0].summary.consult_call_id).toBeNull();
  await client.receive(event(5, { type: "callEnded", call_id: "b" }));
  expect(states.at(-1)?.calls.map((c) => c.summary.call_id)).toEqual(["c"]);
});
test("poll applies contiguous incoming and caller_identity events in the same turn", async () => {
  const seen: string[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let latest: UiSnapshot | undefined;
  const incomingSummary = {
    account_id: "a",
    call_id: "inc-1",
    direction: "Incoming" as const,
    phase: "Ringing" as const,
    hold: "Active" as const,
    muted: false,
    transfer_mode: null,
    transfer_state: "Idle" as const,
    consult_call_id: null,
  };
  const batch: UiEvent[] = [
    event(2, {
      type: "callChanged",
      call: { peer_name: null, peer_number: "", duration_ms: 0, summary: incomingSummary },
    }),
    event(3, {
      type: "callChanged",
      call: { peer_name: "Lin Tony", peer_number: "805", duration_ms: 0, summary: incomingSummary },
    }),
  ];
  const client = new SoftphoneBridgeClient(
    {
      dispatch_ui_json: () => JSON.stringify({ type: "snapshot", snapshot: snapshot(1) }),
      events_since: async () => batch,
    },
    (s) => {
      latest = s;
      if (s.calls.length) {
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => {
          const c = latest?.calls[0];
          seen.push(`${c?.peer_name ?? ""}|${c?.peer_number ?? ""}`);
        }, 0);
      }
    },
  );
  await client.getSnapshot();
  await client.poll();
  await new Promise((r) => setTimeout(r, 10));
  expect(seen).toEqual(["Lin Tony|805"]);
});

test("workspace data events update snapshot and account switch clears them", async () => {
  const { client, states } = setup();
  await client.getSnapshot();
  await client.receive(
    event(2, {
      type: "accountsChanged",
      accounts: [
        {
          account_id: "a",
          preview: snapshot(1).account?.preview ?? {
            pbx_host: "example.test",
            extension: "001",
            account_name: null,
            requires_identity_confirmation: false,
          },
          active: true,
        },
        {
          account_id: "b",
          preview: {
            pbx_host: "example.test",
            extension: "002",
            account_name: null,
            requires_identity_confirmation: false,
          },
          active: false,
        },
      ],
    }),
  );
  expect(states.at(-1)?.accounts?.length).toBe(2);
  await client.receive(
    event(3, {
      type: "contactsChanged",
      contacts: [{ id: "team:101", external: false, display_name: "Alice", extension: "101", number: null, group_ids: ["g1"], avatar: null }],
      groups: [{ id: "g1", name: "销售" }],
    }),
  );
  expect(states.at(-1)?.contacts?.length).toBe(1);
  await client.receive(
    event(4, {
      type: "voicemailsChanged",
      items: [{ id: "v1", from_name: "Alice", from_number: "101", received_at_utc: 10, duration_sec: 3, unread: true, transcript: null }],
    }),
  );
  expect(states.at(-1)?.voicemails?.[0].unread).toBe(true);
  await client.receive(
    event(5, { type: "recordingsChanged", items: [], permitted: true }),
  );
  expect(states.at(-1)?.recordings_permitted).toBe(true);
  await client.receive(
    event(6, {
      type: "qualityReportsChanged",
      reports: { c: { call_key: "c", grade: "Good", mos: 4.2 } },
    }),
  );
  expect(states.at(-1)?.quality_reports?.c.mos).toBe(4.2);
  const acct = states.at(-1)?.account;
  await client.receive(
    event(7, {
      type: "accountChanged",
      account: acct ? { ...acct, account_id: "b" } : null,
    }),
  );
  expect(states.at(-1)?.contacts).toEqual([]);
  expect(states.at(-1)?.voicemails).toEqual([]);
  expect(states.at(-1)?.recordings).toEqual([]);
  expect(states.at(-1)?.recordings_permitted).toBe(false);
  expect(states.at(-1)?.quality_reports).toEqual({});
});

test("live permission replaces the sidebar hint even when access is denied", () => {
  const cached = { ...snapshot(1), recordings_hint: true, recordings_permitted: false };
  for (const permitted of [false, true]) {
    const next = reduceEvent(cached, event(2, { type: "recordingsChanged", items: [], permitted }));
    expect(next.recordings_hint).toBe(false);
    expect(next.recordings_permitted).toBe(permitted);
  }
});

/// <reference types="bun-types/test" />
import { expect, test } from "bun:test";
import type { CallHistoryItem, LiveCall } from "../bridge/contracts";
import { historyRow, incomingBanner, presence, sanitizeDial, dialModel, canComplete, dateTime, contactName, contactTarget, contactPresence, contactInitials, voicemailName, recordingPeer, qualityForRow } from "../state/models";
import { columns, platformTheme } from "../theme/platformTheme";

const now = new Date(2026, 0, 1, 16, 30);
const item: CallHistoryItem = {
  account_id: "a",
  call_id: null,
  server_id: null,
  direction: "Incoming",
  peer_name: "陈",
  peer_number: "001",
  anonymous: false,
  result: "Answered",
  started_at_utc: new Date(2026, 0, 1, 8, 2).getTime() / 1000,
  answered_at_utc: null,
  ended_at_utc: null,
  duration_sec: 62,
  source: "Server",
  sync_status: "Synced",
};
test("history projects one identity, connected duration and local clock only", () => {
  expect(historyRow(item, now)).toEqual({
    title: "陈",
    subtitle: "接通 01:02",
    time: "08:02",
    redial: true,
  });
  expect(historyRow({ ...item, peer_name: "  ", duration_sec: 0 }, now)).toEqual({
    title: "001",
    subtitle: "接通",
    time: "08:02",
    redial: true,
  });
});
test("unanswered rows use direction even with an unknown result", () => {
  expect(historyRow({ ...item, result: "Missed" }, now).subtitle).toBe("呼入");
  expect(historyRow({ ...item, result: "Unknown", direction: "Outgoing" }, now).subtitle).toBe("呼出");
  expect(
    historyRow({ ...item, result: "Unknown", answered_at_utc: item.started_at_utc }, now).subtitle,
  ).toBe("接通 01:02");
});
test("anonymous detail cannot redial", () => {
  expect(historyRow({ ...item, anonymous: true, peer_name: null }, now)).toMatchObject({
    title: "匿名来电",
    redial: false,
  });
});
test("calendar boundaries use local yesterday and MM/DD", () => {
  expect(
    historyRow({ ...item, started_at_utc: new Date(2025, 11, 31, 1).getTime() / 1000 }, now).time,
  ).toBe("昨天");
  expect(historyRow({ ...item, started_at_utc: new Date(2025, 0, 2).getTime() / 1000 }, now).time).toBe(
    "01/02",
  );
});
for (const [indicator, title, color] of [
  ["Available", "可用", "#36B213"],
  ["Dnd", "请勿打扰", "#E05B4A"],
  ["Away", "离开", "#FF9A0C"],
  ["Custom1", "自定义 1", "#2FBBB3"],
  ["Custom2", "自定义 2", "#1D8FD2"],
] as const) {
  test(indicator + " has a second readiness line", () => {
    expect(presence({ indicator, readiness: "ReadyToCall", foreground_only: false })).toEqual({
      title,
      subtitle: "准备通话",
      color,
    });
  });
}
test("custom names are trimmed and keep their slot colors", () => {
  const labels = { custom1: " Lunch 22 ", custom2: " Bussiness Trip " };
  const status = { readiness: "InCall", foreground_only: false } as const;
  for (const [indicator, title, color, fallback] of [
    ["Custom1", "Lunch 22", "#2FBBB3", "自定义 1"],
    ["Custom2", "Bussiness Trip", "#1D8FD2", "自定义 2"],
  ] as const) {
    expect(presence({ ...status, indicator }, labels)).toEqual({ title, color, subtitle: "通话中" });
    expect(presence({ ...status, indicator }, { custom1: " ", custom2: "" }).title).toBe(fallback);
  }
  expect(presence({ ...status, indicator: "Away" }, labels).title).toBe("离开");
});
test("offline and uncallable have the same gray dot", () => {
  const offline = presence({ indicator: "Offline", readiness: "Offline", foreground_only: false });
  expect(offline.color).toBe("#808080");
  expect(offline.title).toBe("离线");
  expect(
    presence({ indicator: "Available", readiness: "MediaUnavailable", foreground_only: true }),
  ).toEqual({ ...offline, subtitle: "媒体不可用" });
});
test("dial targets preserve international, service, and external prefixes", () => {
  for (const [raw, target] of [
    ["001", "001"],
    ["+1 (212) 555-0199", "+12125550199"],
    ["*0#", "*0#"],
    ["(020) 1234 5678", "02012345678"],
  ])
    expect(sanitizeDial(raw)).toBe(target);
});
test("multi-target, control characters, empty and malformed targets never dial", () => {
  for (const bad of [
    "",
    "+",
    "1+2",
    "123 456",
    "12  34",
    "1\n2",
    "1\u007f2",
    "12;34",
    "12,34",
    "10a",
    "(10",
    "()1",
    "1\u20282",
  ])
    expect(sanitizeDial(bad)).toBeNull();
});
test("no predictive chips or spurious inline error during entry", () => {
  for (const input of ["", "0", "+", "001", "*1#"])
    expect(dialModel(input)).toMatchObject({ suggestions: [], error: "" });
  expect(dialModel("1,2").error).toBeTruthy();
});
const leg = (id: string): LiveCall => ({
  peer_name: null,
  peer_number: null,
  duration_ms: 0,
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
test("only connected, paired, held original plus active consult can complete", () => {
  const b = leg("b"),
    c = leg("c");
  Object.assign(b.summary, {
    transfer_state: "Consulting",
    transfer_mode: "Consultative",
    consult_call_id: "c",
    hold: "Held",
  });
  expect(canComplete(b, c)).toBe(true);
  expect(canComplete(b, leg("other"))).toBe(false);
  expect(canComplete(undefined, c)).toBe(false);
  expect(canComplete(b, undefined)).toBe(false);
  b.summary.phase = "Ended";
  expect(canComplete(b, c)).toBe(false);
  b.summary.phase = "Connected";
  b.summary.transfer_state = "Completing";
  expect(canComplete(b, c)).toBe(false);
  b.summary.transfer_state = "Consulting";
  c.summary.phase = "Dialing";
  expect(canComplete(b, c)).toBe(false);
});
test("desktop columns adapt to width, tablets stay single-column", () => {
  for (const os of ["windows", "macos"] as const) {
    expect(columns(os, 1024)).toBe(2);
    expect(columns(os, 779)).toBe(1);
  }
  for (const os of ["ios", "android"] as const) expect(columns(os, 1200)).toBe(1);
});
test("theme changes preserve platform-specific materials", () => {
  for (const dark of [true, false]) {
    expect(platformTheme("ios", dark).capsule.glassEffect).toBe("clear");
    expect(platformTheme("macos", dark).panel.glassEffect).toBe("regular");
    expect(platformTheme("windows", dark).radius).toBe(8);
    expect(platformTheme("android", dark).capsule.borderRadius).toBe(40);
  }
  expect(platformTheme("android", true).ink).not.toBe(platformTheme("android", false).ink);
});
test("incoming banner formats caller name, number, and anonymous states", () => {
  expect(incomingBanner({ ...leg("c"), peer_name: "Lin Tony", peer_number: "805" })).toEqual({
    title: "Lin Tony",
    subtitle: "805 · 3CX 来电",
    avatar: "L",
  });
  expect(incomingBanner({ ...leg("c"), peer_name: "805", peer_number: "805" })).toEqual({
    title: "805",
    subtitle: "3CX 来电",
    avatar: "8",
  });
  expect(incomingBanner({ ...leg("c"), peer_name: null, peer_number: "805" })).toEqual({
    title: "805",
    subtitle: "3CX 来电",
    avatar: "☎",
  });
  expect(incomingBanner({ ...leg("c"), peer_name: null, peer_number: "" })).toEqual({
    title: "匿名来电",
    subtitle: "3CX 来电",
    avatar: "☎",
  });
});

test("workspace projections handle contacts, voicemail, recordings and quality", () => {
  const contact = {
    id: "team:105",
    external: false,
    display_name: "  ",
    extension: "105",
    number: null,
    group_ids: ["g1"],
  };
  expect(contactName(contact)).toBe("105");
  expect(contactTarget(contact)).toBe("105");
  expect(contactTarget({ ...contact, number: "+8613900001111" })).toBe("+8613900001111");
  const voicemail = {
    id: "v1",
    from_name: null,
    from_number: "105",
    received_at_utc: 10,
    duration_sec: 65,
    unread: true,
    transcript: null,
  };
  expect(voicemailName(voicemail)).toBe("105");
  expect(recordingPeer({ ...item, peer_name: " Alice ", direction: "Incoming", started_at_utc: 1, duration_sec: 2, id: "r1" })).toBe("Alice");
  const report = { call_key: "srv-1", grade: "Good", mos: 4.2 };
  expect(qualityForRow({ ...item, server_id: "srv-1" }, { "srv-1": report })).toEqual(report);
  expect(qualityForRow({ ...item, server_id: "other", call_id: "c" }, { c: report })).toEqual(report);
  expect(qualityForRow({ ...item, server_id: null, call_id: null }, {})).toBeNull();
  const now = new Date(2026, 0, 1, 16, 30);
  expect(dateTime(new Date(2026, 0, 1, 8, 2).getTime() / 1000, now)).toBe("08:02");
  expect(dateTime(new Date(2025, 11, 31, 8, 2).getTime() / 1000, now)).toBe("昨天 08:02");
  expect(dateTime(new Date(2025, 0, 2, 8, 2).getTime() / 1000, now)).toBe("2025/01/02");
});

test("team cards distinguish unknown, unregistered, active and external contacts", () => {
  const c = { id: "team:105", display_name: "Alice Chen", extension: "105", external: false };
  const presence = {
    registered: true, profile: "Available", name: "", status: "workingtime",
    busy: false, ringing: false, dnd: false,
  };
  expect(contactPresence(c)?.title).toBe("状态未知");
  expect(contactPresence({ ...c, external: true, presence })).toBeNull();
  expect(contactPresence({ ...c, presence })?.title).toBe("workingtime");
  expect(contactPresence({ ...c, presence: { ...presence, registered: false } })?.title).toBe("未注册");
  expect(contactPresence({ ...c, presence: { ...presence, busy: true } })?.title).toBe("通话中");
  expect(contactPresence({ ...c, presence: { ...presence, status: "", profile: "Away" } })?.title).toBe("离开");
  expect(contactInitials(c.display_name)).toBe("AC");
  expect(contactInitials("王小明")).toBe("王小");
});

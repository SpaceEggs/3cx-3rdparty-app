import { signal, computed, effect, cleanup, platform, windowSize, colorScheme, nativeModule } from "nsh";
import { SoftphoneBridgeClient, type Transport, type Command } from "../bridge/client";
import type {
  UiSnapshot,
  CallHistoryItem,
  LiveCall,
  AudioRoute,
  DiagnosticScopePreview,
} from "../bridge/contracts";
import { columns, platformTheme, mobile } from "../theme/platformTheme";
import { darkTrayIcon, lightTrayIcon } from "../theme/trayIcons";
import { duration, phase, hold, peer, sanitizeDial } from "./models";

// Host pickers register sources directly with the engine and return opaque handles only.
export interface MediaStatus {
  state: "loading" | "playing" | "paused" | "ended";
  position?: number;
  duration?: number;
}
export interface Host extends Transport {
  loginCredentials?(request:
    | { action: "start"; server: string; username: string; password: string }
    | { action: "verify"; code: string }
    | { action: "cancel" }
  ): Promise<string | { challenge: true; invalid: boolean } | null>;
  media?(request: {
    session: number;
    action: "start" | "status" | "pause" | "resume" | "stop";
    account?: string;
    item?: string;
  }): Promise<MediaStatus | null>;
  onEvents?(listener: () => void): () => void;
  pickSource(method: "file" | "camera" | "image" | "link" | "share" | "drop"): Promise<string | null>;
  saveDiagnostics(json: string): Promise<boolean>;
  testMicrophone(): Promise<boolean>;
  openSettings(): Promise<void>;
  chooseOutput(): Promise<AudioRoute | null>;
}
export const host = () => nativeModule<Host>("host/softphone");
export const os = platform.os,
  phone = mobile(os);
export const appearance = signal<"系统" | "浅色" | "深色">("系统");
export const theme = computed(() =>
  platformTheme(os, appearance() === "系统" ? colorScheme() === "dark" : appearance() === "深色"),
);
export const trayIcon = () => theme().dark ? darkTrayIcon : lightTrayIcon;
export const wide = () => columns(os, windowSize().width) === 2;
export type Tab = "团队" | "按键" | "通话" | "语音邮箱" | "录音" | "设置";
export const state = signal<UiSnapshot | null>(null),
  notice = signal(""),
  tab = signal<Tab>("按键"),
  accountMenu = signal(false),
  accountPage = signal<"add" | "replace" | null>(null),
  teamQuery = signal(""),
  teamGroup = signal("all"),
  voicemailOpen = signal(""),
  recordingSelected = signal(""),
  recordingQuery = signal(""),
  recordingOnlyTranscribed = signal(false),
  recordingTranscriptLoading = signal("");
export const modal = signal<"驻留" | "状态" | "诊断" | "移除" | "转接" | "音频" | null>(null);
export const scope = signal<DiagnosticScopePreview | null>(null);
export const transferTarget = signal<{ id: string; target: string } | null>(null);
export const number = signal(""),
  collapsed = signal(false),
  keypad = signal(false),
  transferMode = signal<"blind" | "consult" | null>(null),
  selectedCall = signal("");
export const history = signal<CallHistoryItem[]>([]),
  detail = signal<CallHistoryItem | null>(null);
export const accounts = computed(() => {
  const s = state();
  if (s?.accounts?.length) return s.accounts;
  return s?.account
    ? [{ account_id: s.account.account_id, preview: s.account.preview, active: true }]
    : [];
});
export const teamGroups = computed(() => state()?.contact_groups ?? []);
export const teamContacts = computed(() => state()?.contacts ?? []);
export const voicemails = computed(() => state()?.voicemails ?? []);
export const unreadVoicemails = computed(() => voicemails().filter((v) => v.unread).length);
export const recordings = computed(() => state()?.recordings ?? []);
export const recordingsPermitted = computed(() => !!state()?.recordings_permitted);
export const qualityReports = computed(() => state()?.quality_reports ?? {});
export const query = signal(""),
  missed = signal(false),
  cursor = signal<string | null>(null),
  loading = signal(false);
export const calls = computed(() => state()?.calls.filter((c) => c.summary.phase !== "Ended") ?? []);
export const incoming = (c: LiveCall) =>
  c.summary.direction === "Incoming" && c.summary.phase === "Ringing";
export const original = computed(() => calls().find((c) => c.summary.consult_call_id));
export const consult = computed(() =>
  calls().find((c) => c.summary.call_id === original()?.summary.consult_call_id),
);
export const orphan = signal<{ id: string; name: string } | null>(null);
export const current = computed(
  () =>
    calls().find(incoming) ??
    consult() ??
    calls().find((c) => c.summary.call_id === selectedCall()) ??
    calls().find((c) => c.summary.hold === "Active") ??
    calls()[0],
);
export const onboarding = computed(() => !current() && (!state()?.account || accountPage() !== null));
export const ready = computed(
  () => !!state()?.account && state()?.status.readiness === "ReadyToCall" && !current(),
);
const tick = signal(0);
const anchors = new Map<string, number>();
export function callStatus(c: LiveCall) {
  const s = c.summary;
  if (s.phase !== "Connected") return incoming(c) ? "来电" : phase[s.phase];
  const elapsed = Math.max(c.duration_ms, tick() - (anchors.get(s.call_id) ?? tick()));
  return hold[s.hold] + " · " + duration(elapsed / 1000) + (s.muted ? " · 已静音" : "");
}

let pair: { orig: string; id: string; name: string } | undefined;
const client = new SoftphoneBridgeClient(
  {
    dispatch_ui_json: (json) => host().dispatch_ui_json(json),
    events_since: (r) => host().events_since(r),
  },
  (s, e) => {
    const before = state();
    const changed = before?.account?.account_id !== s.account?.account_id;
    if (changed) {
      selectedCall.set("");
      transferTarget.set(null);
      notice.set("");
      history.set([]);
      detail.set(null);
      cursor.set(null);
      query.set("");
      missed.set(false);
      number.set("");
      scope.set(null);
      modal.set(null);
      tab.set("按键");
      accountMenu.set(false);
      accountPage.set(null);
      teamQuery.set("");
      teamGroup.set("all");
      voicemailOpen.set("");
      recordingSelected.set("");
      recordingQuery.set("");
      recordingOnlyTranscribed.set(false);
      recordingTranscriptLoading.set("");
      orphan.set(null);
    }
    if (!s.calls.some((c) => c.summary.call_id === transferTarget()?.id)) transferTarget.set(null);
    // A terminal transferChanged clears the link before callEnded arrives.
    const prev = original();
    const paired = prev?.summary.consult_call_id;
    if (prev && paired) pair = { orig: prev.summary.call_id, id: paired, name: peer(prev) };
    if (changed || !s.calls.some((c) => c.summary.call_id === pair?.id)) pair = undefined;
    if (pair && !s.calls.some((c) => c.summary.call_id === pair?.orig)) {
      orphan.set(pair);
      pair = undefined;
    }
    if (!s.calls.some((c) => c.summary.call_id === orphan()?.id)) orphan.set(null);
    const now = performance.now();
    for (const id of anchors.keys())
      if (!s.calls.some((c) => c.summary.call_id === id)) anchors.delete(id);
    for (const c of s.calls) {
      if (
        c.summary.phase === "Connected" &&
        (!e ||
          !anchors.has(c.summary.call_id) ||
          (e.type === "callChanged" && e.call.summary.call_id === c.summary.call_id))
      )
        anchors.set(c.summary.call_id, now - c.duration_ms);
    }
    const prior = current()?.summary.call_id;
    state.set(s);
    if (!s.recordings_permitted && tab() === "录音") tab.set("按键");
    if (current()?.summary.call_id !== prior) {
      keypad.set(false);
      transferMode.set(null);
      collapsed.set(false);
      modal.set(null);
      if (!calls().some((c) => c.summary.call_id === selectedCall())) selectedCall.set("");
    }
    if (current()) accountPage.set(null);
    if (e?.type === "actionFailed") notice.set(e.error.user_action);
    if (e?.type === "mediaChanged" && e.fallback_notice) notice.set("音频设备已断开，已切换音频路线");
    if (e?.type === "transferChanged" && e.state === "Failed") notice.set("转接失败，请检查原通话状态");
    if (e?.type === "callEnded") {
      const ended = before?.calls.find((c) => c.summary.call_id === e.call_id);
      if (
        ended?.summary.direction === "Outgoing" &&
        !ended.duration_ms &&
        ended.summary.phase !== "Connected"
      )
        void showOutcome(e.call_id);
    }
    if (changed || !e || e.type === "historyChanged" || e.type === "callEnded") void loadHistory();
  },
);

export async function attempt<T>(action: () => Promise<T>) {
  try {
    return await action();
  } catch {
    notice.set("本机服务不可用，请重试");
    return undefined;
  }
}
let syncing = false;
let dirty = false;
async function sync() {
  // A notification arriving while a snapshot/delta is in flight needs another read.
  dirty = true;
  if (syncing) return;
  syncing = true;
  try {
    do {
      dirty = false;
      await attempt(() => client.poll());
    } while (dirty);
  } finally {
    syncing = false;
  }
}
const connected = computed(() => current()?.summary.phase === "Connected");
export function start() {
  const unsubscribe = host().onEvents?.(() => void sync());
  void sync();
  // Only hosts without a notification channel need periodic reconciliation.
  const fallback = unsubscribe ? undefined : setInterval(() => void sync(), 400);
  effect(() => {
    if (!connected()) return;
    const timer = setInterval(() => tick.set(performance.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  return () => {
    unsubscribe?.();
    if (fallback !== undefined) clearInterval(fallback);
  };
}
export const refresh = () => {
  if (!state()) notice.set("");
  return attempt(() => client.getSnapshot());
};
export async function send(command: Command) {
  const r = await attempt(() => client.dispatch(command));
  if (!r) return;
  if (r.type === "error") {
    notice.set(r.error.user_action);
    return;
  }
  if (r.type === "diagnosticScopePreview") {
    scope.set(r.scope);
    modal.set("诊断");
  }
  if (
    r.type === "accountPreview" ||
    r.type === "accountState" ||
    command.type === "removeAccount" ||
    command.type === "switchAccount" ||
    command.type === "cancelPreview"
  )
    await refresh();
  else if (r.type === "ok") await sync();
  return r;
}
// Only the password flow returns a source bound to the authenticated MyUser.
// Keep manual file/link imports on their existing interactive preview path.
export async function configureLogin(handle: string, stillOpen: () => boolean) {
  if (!stillOpen() || current()) return;
  const adding = accountPage() === "add";
  const previous = state()?.account?.account_id ?? null;
  const staged = await send({ type: "previewImport", source_handle: handle });
  if (staged?.type !== "accountPreview") return;
  const id = staged.import.preview_id;
  if (state()?.preview?.preview_id !== id) return;
  if (!stillOpen() || current() || (state()?.account?.account_id ?? null) !== previous) {
    await send({ type: "cancelPreview", preview_id: id });
    return;
  }
  const result = await send({
    type: "commitImport",
    preview_id: id,
    options: {
      // The signed-in user requested their own device configuration, not a third-party file.
      confirm_extension_identity: true,
      replace: adding ? null : previous,
      add_account: adding,
    },
  });
  if (result?.type === "accountState") {
    modal.set(null);
    accountPage.set(null);
    tab.set("按键");
    notice.set("分机 " + result.account.preview.extension + " 已登录。");
  } else {
    const reason = notice() || "分机注册失败，请检查网络或联系管理员。";
    if (state()?.preview?.preview_id === id) await send({ type: "cancelPreview", preview_id: id });
    notice.set(reason);
  }
}

// The call-ended envelope only carries an ID. Only the matching history row can supply the outcome.
async function showOutcome(id: string) {
  const account = state()?.account?.account_id;
  if (!account) return;
  const page = await attempt(() =>
    client.dispatch({ type: "listHistory", filter: "All", cursor: null, query: null }),
  );
  if (page?.type !== "historyPage" || account !== state()?.account?.account_id || current()) return;
  const item = page.items.find((h) => h.account_id === account && h.call_id === id);
  if (!item) return;
  switch (item.result) {
    case "Busy":
      notice.set("对方忙线");
      break;
    case "NoAnswer":
      notice.set("无人接听");
      break;
    case "Declined":
      notice.set("对方已拒接");
      break;
    case "Failed":
      notice.set("呼叫失败，请检查连接");
      break;
  }
}
let generation = 0;
export async function loadHistory(more = false) {
  const id = ++generation,
    account = state()?.account?.account_id;
  loading.set(!!account);
  if (!account) return;
  const page = await attempt(() =>
    client.dispatch({
      type: "listHistory",
      filter: missed() ? "Missed" : "All",
      query: query().trim() || null,
      cursor: more ? cursor() : null,
    }),
  );
  if (id !== generation) return;
  loading.set(false);
  if (state()?.account?.account_id !== account) return;
  if (page?.type === "error") notice.set(page.error.user_action);
  if (page?.type !== "historyPage") return;
  const items = page.items.filter((h) => h.account_id === account);
  history.set(more ? [...history(), ...items] : items);
  if (!more) {
    const old = detail();
    detail.set(
      old
        ? (items.find((h) =>
            old.server_id ? old.server_id === h.server_id : !!old.call_id && old.call_id === h.call_id,
          ) ?? null)
        : null,
    );
  }
  cursor.set(page.next);
}
export function filter(text: string, onlyMissed: boolean) {
  query.set(text);
  missed.set(onlyMissed);
  history.set([]);
  detail.set(null);
  cursor.set(null);
  void loadHistory();
}
export const dialing = signal(false);
export async function dial(raw: string) {
  const account = state()?.account,
    target = sanitizeDial(raw);
  if (account && ready() && target && !dialing()) {
    dialing.set(true);
    if ((await send({ type: "dial", account_id: account.account_id, target })) && raw === number())
      number.set("");
    dialing.set(false);
  }
}
export const routeName = (route: AudioRoute) =>
  typeof route === "string"
    ? { Default: "默认设备", Earpiece: "听筒", Speaker: "扬声器", Bluetooth: "蓝牙" }[route]
    : "桌面音频设备";

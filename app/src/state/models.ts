import type {
  CallHistoryItem,
  ContactEntry,
  LiveCall,
  PresenceProfile,
  PrimaryStatus,
  ProfileLabels,
  QualityReport,
  RecordingItem,
  VoicemailItem,
} from "../bridge/contracts";

export const profiles: Record<PresenceProfile, [string, string]> = {
  Available: ["可用", "#36B213"],
  Away: ["离开", "#FF9A0C"],
  Dnd: ["请勿打扰", "#E05B4A"],
  Custom1: ["自定义 1", "#2FBBB3"],
  Custom2: ["自定义 2", "#1D8FD2"],
};
export function profileLabel(key: PresenceProfile, labels?: ProfileLabels): string {
  const name = key === "Custom1" ? labels?.custom1 : key === "Custom2" ? labels?.custom2 : undefined;
  return name?.trim() || profiles[key][0];
}
export function presence(s?: PrimaryStatus, labels?: ProfileLabels) {
  if (s && s.indicator !== "Offline" && (s.readiness === "ReadyToCall" || s.readiness === "InCall")) {
    const title = profileLabel(s.indicator, labels);
    const color = profiles[s.indicator][1];
    return { title, color, subtitle: s.readiness === "InCall" ? "通话中" : "准备通话" };
  }
  return {
    title: "离线",
    color: "#808080",
    subtitle: s
      ? {
          Offline: "",
          Checking: "检查中",
          MediaUnavailable: "媒体不可用",
          CheckCertificate: "检查证书",
          Reconfigure: "重新配置",
          ReadyToCall: "",
          InCall: "",
        }[s.readiness]
      : "",
  };
}
const two = (n: number) => String(n).padStart(2, "0");
export const duration = (seconds: number) =>
  two(Math.floor(seconds / 60)) + ":" + two(Math.floor(seconds % 60));
export function dateTime(utcSeconds: number, now = new Date()) {
  const date = new Date(utcSeconds * 1000);
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const clock = two(date.getHours()) + ":" + two(date.getMinutes());
  if (date.toDateString() === now.toDateString()) return clock;
  if (date.toDateString() === yesterday.toDateString()) return "昨天 " + clock;
  const day = two(date.getMonth() + 1) + "/" + two(date.getDate());
  return date.getFullYear() === now.getFullYear() ? day : date.getFullYear() + "/" + day;
}
export const contactName = (c: ContactEntry) =>
  c.display_name?.trim() || c.extension?.trim() || c.number?.trim() || "未命名联系人";
export const contactTarget = (c: ContactEntry) =>
  c.number?.trim() || c.extension?.trim() || "";
export const voicemailName = (v: VoicemailItem) =>
  v.from_name?.trim() || v.from_number?.trim() || "未知号码";
export const recordingPeer = (r: RecordingItem) =>
  r.peer_name?.trim() || r.peer_number?.trim() || "未知号码";
export function qualityForRow(
  row: CallHistoryItem,
  reports: Record<string, QualityReport>,
): QualityReport | null {
  if (row.server_id && reports[row.server_id]) return reports[row.server_id];
  if (row.call_id && reports[row.call_id]) return reports[row.call_id];
  return null;
}
export function contactMatch(c: ContactEntry, number: string) {
  const target = number.trim();
  if (!target) return false;
  return [c.number, c.extension].some((value) => value?.trim() === target);
}
export const direction = (h: CallHistoryItem) => (h.direction === "Incoming" ? "呼入" : "呼出");
export const resultName = {
  Answered: "接通",
  Missed: "未接",
  Declined: "已拒接",
  Busy: "忙线",
  NoAnswer: "无应答",
  Cancelled: "已取消",
  Failed: "失败",
  Unknown: "未知",
};
export function historyRow(
  h: CallHistoryItem,
  now = new Date(),
  peerNames?: Record<string, string>,
) {
  const date = new Date(h.started_at_utc * 1000);
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const day = date.toDateString();
  const resolvedName =
    h.peer_name?.trim() || (!h.anonymous ? peerNames?.[h.peer_number]?.trim() : "") || "";
  return {
    title: resolvedName || (h.anonymous ? "匿名来电" : h.peer_number),
    subtitle:
      h.result === "Answered" || h.answered_at_utc !== null
        ? h.duration_sec > 0
          ? "接通 " + duration(h.duration_sec)
          : "接通"
        : direction(h),
    time:
      day === now.toDateString()
        ? two(date.getHours()) + ":" + two(date.getMinutes())
        : day === yesterday.toDateString()
          ? "昨天"
          : two(date.getMonth() + 1) + "/" + two(date.getDate()),
    redial: !h.anonymous && !!h.peer_number,
  };
}

// Match core-call's ambiguous whitespace rule before stripping separators.
export function sanitizeDial(raw: string): string | null {
  if (/[\x00-\x1f\x7f-\x9f\u2028\u2029]/.test(raw) || /\s{2,}/.test(raw.trim())) return null;
  const groups = raw
    .trim()
    .split(/[\s-]+/)
    .map((x) => x.replace(/\D/g, "").length);
  const grouped =
    (groups.length === 2 && groups[0] === 3 && groups[1] === 4) ||
    ((groups.length === 3 || (groups.length === 4 && groups[0] >= 1 && groups[0] <= 3)) &&
      groups.at(-3)! >= 1 &&
      groups.at(-3)! <= 4 &&
      [3, 4].includes(groups.at(-2)!) &&
      groups.at(-1) === 4);
  if (/\s/.test(raw.trim()) && !grouped && groups.some((n, i) => n >= 3 && groups[i + 1] >= 3))
    return null;
  const compact = raw.replace(/[\s-]/g, "").replace(/\(([0-9*#]+)\)/g, "$1");
  return /^\+?[0-9*#]+$/.test(compact) ? compact : null;
}
export function dialModel(raw: string) {
  const target = sanitizeDial(raw);
  return {
    target,
    error: raw && !target && raw !== "+" ? "请输入单个有效号码" : "",
    suggestions: [] as never[],
  };
}
export const peer = (c: LiveCall) => c.peer_name?.trim() || c.peer_number || "匿名来电";
export function incomingBanner(c: LiveCall) {
  const name = c.peer_name?.trim() || "";
  const num = c.peer_number?.trim() || "";
  const title = name || num || "匿名来电";
  const subtitle = name && num && name !== num ? `${num} · 3CX 来电` : "3CX 来电";
  const avatar = name ? name.slice(0, 1) : "☎";
  return { title, subtitle, avatar };
}
export const phase = {
  Dialing: "正在拨号",
  Ringing: "振铃中",
  EarlyMedia: "早期媒体",
  Answering: "正在接听",
  Connected: "通话中",
  Recovering: "正在恢复连接",
  Ending: "正在结束",
  Ended: "已结束",
};
export const hold = {
  Active: "通话中",
  Holding: "正在保持",
  Held: "已保持",
  Resuming: "正在恢复",
  RemoteHeld: "对端保持",
  BothHeld: "双方保持",
};
export function canComplete(original?: LiveCall, consult?: LiveCall) {
  const b = original?.summary,
    c = consult?.summary;
  return (
    !!b &&
    !!c &&
    b.account_id === c.account_id &&
    b.call_id !== c.call_id &&
    b.consult_call_id === c.call_id &&
    b.transfer_state === "Consulting" &&
    b.phase === "Connected" &&
    (b.hold === "Held" || b.hold === "BothHeld") &&
    c.phase === "Connected" &&
    c.hold === "Active"
  );
}

const contactProfiles = new Map<string, PresenceProfile>([
  ["available", "Available"], ["away", "Away"], ["dnd", "Dnd"],
  ["outofoffice", "Dnd"], ["donotdisturb", "Dnd"],
  ["custom1", "Custom1"], ["custom2", "Custom2"],
]);

export function contactPresence(contact: ContactEntry) {
  if (contact.external || !contact.extension?.trim()) return null;
  const p = contact.presence;
  const gray = "#929dac";
  if (p?.registered === false) return { title: "未注册", color: gray };
  if (p?.ringing) return { title: "响铃中", color: profiles.Away[1] };
  if (p?.busy) return { title: "通话中", color: profiles.Dnd[1] };
  if (p?.dnd) return { title: "请勿打扰", color: profiles.Dnd[1] };
  const name = p?.name.trim() || "";
  const key = (p?.profile.trim() || name).toLowerCase().replace(/\s/g, "");
  const profile = contactProfiles.get(key);
  const fallback = p?.registered ? "已注册" : "状态未知";
  const custom = profile === "Custom1" || profile === "Custom2";
  return {
    title: p?.status.trim() || (custom && name) || (profile && profiles[profile][0]) || name || fallback,
    color: p?.registered ? profiles[profile || "Available"][1] : gray,
  };
}

export function contactInitials(name: string) {
  const words = name.trim().split(/\s+/);
  return (words.length > 1
    ? Array.from(words[0])[0] + Array.from(words[words.length - 1])[0]
    : Array.from(name).slice(0, /^[\u3400-\u9fff]/.test(name) ? 2 : 1).join("")
  ).toUpperCase();
}

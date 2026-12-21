import { signal, View, Text, Image, Scroll, type JSX, windowSize } from "nsh";
import { Dialog, Input } from "nsh/base";
import { theme as t, modal, notice } from "../state/store";
export const row = { flexDirection: "row", alignItems: "center", gap: 10 } as const;

const svgIcon = (body: string) =>
  `data:image/svg+xml,${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`,
  )}`;

export const CALL_ICONS = {
  refresh: svgIcon('<path d="M21 5v6h-6M3 19v-6h6M4 8a9 9 0 0 1 16-1l1 4M20 16a9 9 0 0 1-16 1l-1-4"/>'),
  erase: svgIcon('<path d="M22 5H9l-7 7 7 7h13zM12 9l6 6M18 9l-6 6"/>'),
  clear: svgIcon('<circle cx="12" cy="12" r="9"/><path d="M9 9l6 6m0-6-6 6"/>'),
  handset: svgIcon('<path fill="#000000" d="M5 2q-4 2-2 7 3 8 12 12 5 2 7-3l-5-4-3 2q-4-2-6-6l2-3z"/>'),
  mic: svgIcon(
    '<path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/>',
  ),
  micOff: svgIcon(
    '<line x1="1" y1="1" x2="23" y2="23"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12M15 9.34V4a3 3 0 0 0-5.94-.6"/><path d="M17 16.95A7 7 0 0 1 5 12v-2m14 0v2a7 7 0 0 1-.11 1.23"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/>',
  ),
  pause: svgIcon('<rect x="6" y="4" width="4" height="16"/><rect x="14" y="4" width="4" height="16"/>'),
  play: svgIcon('<polygon points="6 4 20 12 6 20 6 4"/>'),
  grid: svgIcon(
    '<circle cx="6" cy="6" r="1.5" fill="#000000"/><circle cx="12" cy="6" r="1.5" fill="#000000"/><circle cx="18" cy="6" r="1.5" fill="#000000"/><circle cx="6" cy="12" r="1.5" fill="#000000"/><circle cx="12" cy="12" r="1.5" fill="#000000"/><circle cx="18" cy="12" r="1.5" fill="#000000"/><circle cx="6" cy="18" r="1.5" fill="#000000"/><circle cx="12" cy="18" r="1.5" fill="#000000"/><circle cx="18" cy="18" r="1.5" fill="#000000"/>',
  ),
  volume: svgIcon(
    '<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/>',
  ),
  transfer: svgIcon(
    '<polyline points="17 1 21 5 17 9"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><polyline points="7 23 3 19 7 15"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/>',
  ),
  blindTransfer: svgIcon(
    '<path d="M12 20V10"/><path d="M12 10L6 4"/><path d="M12 10L18 4"/><polyline points="6 9 6 4 11 4"/><polyline points="18 9 18 4 13 4"/>',
  ),
  consultTransfer: svgIcon(
    '<polyline points="16 3 21 3 21 8"/><line x1="4" y1="20" x2="21" y2="3"/><polyline points="21 16 21 21 16 21"/><line x1="15" y1="15" x2="21" y2="21"/><line x1="4" y1="4" x2="9" y2="9"/>',
  ),
  phone: svgIcon(
    '<path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/>',
  ),
  phoneOff: svgIcon(
    '<path d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-3.33-2.67m-2.67-3.34a19.79 19.79 0 0 1-3.07-8.63A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="23" y1="1" x2="1" y2="23"/>',
  ),
} as const;

export const NAV_ICONS = {
  team: svgIcon(
    '<path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  ),
  phone: CALL_ICONS.grid,
  recent: svgIcon(
    '<circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/>',
  ),
  voicemail: svgIcon(
    '<circle cx="6" cy="12" r="4"/><circle cx="18" cy="12" r="4"/><line x1="6" y1="16" x2="18" y2="16"/>',
  ),
  recordings: svgIcon(
    '<rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10a7 7 0 0 0 14 0"/><line x1="12" y1="17" x2="12" y2="22"/><line x1="8" y1="22" x2="16" y2="22"/>',
  ),
  settings: svgIcon(
    '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.09a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.09a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.09a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>',
  ),
  external: svgIcon(
    '<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/>',
  ),
  doc: svgIcon(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="8" y1="13" x2="16" y2="13"/><line x1="8" y1="17" x2="16" y2="17"/>',
  ),
} as const;

export function CallPrimaryPill(p: {
  icon: keyof typeof CALL_ICONS;
  label: string;
  tone: "positive" | "danger" | "primary";
  disabled?: boolean;
  action: () => void;
}) {
  return (
    <View
      role="button"
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      focusable={!p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        gap: 8,
        width: 148,
        height: 50,
        borderRadius: 25,
        backgroundColor:
          p.tone === "danger" ? "#ca3044" : p.tone === "positive" ? "#22b953" : t().accent,
        opacity: p.disabled ? 0.46 : 1,
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={CALL_ICONS[p.icon]} style={{ width: 20, height: 20, tintColor: "#ffffff" }} />
      <Text style={{ color: "white", fontSize: 16, fontWeight: "600" }}>{p.label}</Text>
    </View>
  );
}
export function Avatar(p: {
  uri?: string | null;
  fallback: string;
  size: number;
  tint?: boolean;
  neutral?: boolean;
}) {
  const failed = signal<string | null>(null);
  const src = () => {
    const u = p.uri?.trim();
    return u && failed() !== u ? u : null;
  };
  return (
    <View
      style={{
        width: p.size,
        height: p.size,
        borderRadius: Math.ceil(p.size / 2),
        overflow: "hidden",
        justifyContent: "center",
        alignItems: "center",
        backgroundColor: p.neutral ? "#929dac" : p.tint ? t().tint : t().selected,
      }}
    >
      <If
        when={src()}
        else={
          <Text style={{ color: p.neutral ? "#ffffff" : t().accent, fontSize: Math.round(p.size * (p.neutral ? 0.32 : 0.45)), fontWeight: "600" }}>
            {p.fallback}
          </Text>
        }
      >
        {(u) => (
          <Image
            src={u()}
            onError={() => failed.set(u())}
            style={{
              width: p.size,
              height: p.size,
              borderRadius: Math.ceil(p.size / 2),
              objectFit: "cover",
            }}
          />
        )}
      </If>
    </View>
  );
}
export function Label(p: { children: JSX.Element; small?: boolean; title?: boolean; danger?: boolean }) {
  return (
    <Text
      style={{
        color: p.danger ? t().danger : p.small ? t().secondary : t().ink,
        fontSize: p.title ? 21 : p.small ? 13 : 16,
        fontWeight: p.title ? "bold" : "normal",
      }}
    >
      {p.children}
    </Text>
  );
}
export function Button(p: {
  label: string;
  action: () => void;
  disabled?: boolean;
  selected?: boolean;
  tone?: "positive" | "danger" | "primary";
  grow?: boolean;
}) {
  return (
    <View
      role="button"
      accessibilityLabel={p.label}
      accessibilityState={{ selected: p.selected, disabled: p.disabled }}
      disabled={p.disabled}
      focusable={!p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        ...t().capsule,
        flexGrow: p.grow ? 1 : 0,
        minHeight: 44,
        paddingHorizontal: 14,
        justifyContent: "center",
        alignItems: "center",
        opacity: p.disabled ? 0.46 : 1,
        ...(p.tone
          ? {
              backgroundColor:
                p.tone === "danger" ? "#ca3044" : p.tone === "positive" ? "#22b953" : t().accent,
            }
          : p.selected
            ? { backgroundColor: t().selected }
            : {}),
      }}
      activeStyle={{ opacity: 0.68 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Text
        style={{
          fontWeight: "600",
          color: p.tone ? "white" : p.selected ? t().accent : t().ink,
          fontSize: 15,
        }}
      >
        {p.label}
      </Text>
    </View>
  );
}
export function Field(p: {
  value: string;
  label: string;
  change: (value: string) => void;
  submit?: () => void;
  dial?: boolean;
}) {
  const selection = signal<{ start: number; end: number } | null>(null);
  return (
    <Input
      pasteMaxSize={0}
      pasteBehavior={p.dial ? "report" : "insert"}
      onSelectionChange={(e) => selection.set(e)}
      onPaste={(e) => {
        if (!p.dial || !e.text) return;
        const range = selection();
        p.change(
          p.value.slice(0, range?.start ?? p.value.length) +
            e.text +
            p.value.slice(range?.end ?? p.value.length),
        );
      }}
      value={p.value}
      accessibilityLabel={p.label}
      placeholder={p.label}
      autoComplete="off"
      autoCorrect={false}
      keyboardType={p.dial ? "phone-pad" : "default"}
      onChange={(e) => p.change(e.value)}
      onSubmit={() => p.submit?.()}
      style={{
        backgroundColor: p.dial ? t().surface : t().tint,
        color: t().ink,
        height: p.dial ? 58 : 44,
        borderRadius: t().radius,
        paddingHorizontal: 14,
        fontSize: p.dial ? 30 : 15,
        textAlign: p.dial ? "center" : "left",
      }}
    />
  );
}
export function dismiss() {
  modal.set(null);
}
export function Sheet(p: { title: string; children: JSX.Element; close?: () => void }) {
  const close = () => (p.close ? p.close() : dismiss());
  return (
    <Dialog
      accessibilityLabel={p.title}
      animation="fade"
      onOpenChange={(e) => {
        if (!e.open) close();
      }}
      backdropStyle={{ backgroundColor: "#07102466" }}
      style={{
        ...t().panel,
        backgroundColor: t().surface,
        margin: "auto",
        borderRadius: 18,
        width: Math.min(420, windowSize().width - 32),
        maxHeight: windowSize().height * 0.85,
        padding: 20,
        gap: 14,
      }}
    >
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>{p.title}</Label>
        <Button label="关闭" action={close} />
      </View>
      <Scroll style={{ flexShrink: 1 }} contentStyle={{ gap: 14 }}>
        {p.children}
        <If when={notice()}>
          <Label danger>{notice()}</Label>
        </If>
      </Scroll>
    </Dialog>
  );
}

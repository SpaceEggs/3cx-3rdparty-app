import { View, Scroll, Text, Image, signal } from "nsh";
import {
  current,
  original,
  calls,
  orphan,
  state,
  theme as t,
  collapsed,
  keypad,
  modal,
  callStatus,
  incoming,
  send,
  routeName,
  host,
  attempt,
  phone,
  selectedCall,
  transferTarget,
} from "../state/store";
import type { AudioRoute } from "../bridge/contracts";
import { incomingBanner, peer } from "../state/models";
import { Button, Label, Sheet, dismiss, row } from "./Common";
import { Pad } from "./DialpadPanel";
import { ConsultControls, TransferSheet } from "./TransferSheet";

const svgIcon = (body: string) =>
  `data:image/svg+xml,${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`,
  )}`;

const CALL_ICONS = {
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
  phone: svgIcon(
    '<path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/>',
  ),
  phoneOff: svgIcon(
    '<path d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-3.33-2.67m-2.67-3.34a19.79 19.79 0 0 1-3.07-8.63A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="23" y1="1" x2="1" y2="23"/>',
  ),
} as const;

function CallActionTile(p: {
  icon: keyof typeof CALL_ICONS;
  label: string;
  selected?: boolean;
  disabled?: boolean;
  action: () => void;
}) {
  const fg = () => (p.selected ? t().accent : t().ink);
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
        width: 88,
        height: 74,
        borderRadius: 18,
        justifyContent: "center",
        alignItems: "center",
        gap: 7,
        opacity: p.disabled ? 0.42 : 1,
        glassEffect: p.selected ? "none" : t().capsule.glassEffect,
        backgroundColor: p.selected ? t().selected : t().apple ? "transparent" : t().tint,
      }}
      activeStyle={{ opacity: 0.68 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image
        src={CALL_ICONS[p.icon]}
        style={{ width: 22, height: 22, tintColor: fg() }}
      />
      <Text
        style={{
          color: fg(),
          fontSize: 12,
          fontWeight: "600",
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        {p.label}
      </Text>
    </View>
  );
}

function CallPrimaryPill(p: {
  icon: keyof typeof CALL_ICONS;
  label: string;
  tone: "positive" | "danger";
  disabled?: boolean;
  wide?: boolean;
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
        gap: 10,
        minWidth: p.wide ? 228 : 158,
        height: 58,
        paddingHorizontal: 26,
        borderRadius: 29,
        backgroundColor: p.tone === "danger" ? "#ca3044" : "#09864b",
        opacity: p.disabled ? 0.46 : 1,
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={CALL_ICONS[p.icon]} style={{ width: 24, height: 24, tintColor: "#ffffff" }} />
      <Text style={{ color: "white", fontSize: 17, fontWeight: "600" }}>{p.label}</Text>
    </View>
  );
}

export function AudioSheet() {
  async function choose(route: AudioRoute) {
    const c = current();
    if (!c || (await send({ type: "selectRoute", route, call_id: c.summary.call_id }))) dismiss();
  }
  return (
    <Sheet title="音频路线">
      <If when={current()}>
        <Each
          of={
            (phone
              ? ["Default", "Earpiece", "Speaker", "Bluetooth"]
              : ["Default", "Bluetooth"]) as AudioRoute[]
          }
        >
          {(r) => (
            <Button
              label={routeName(r())}
              selected={state()?.route === r()}
              action={() => choose(r())}
            />
          )}
        </Each>
      </If>
      <Button
        label="选择系统音频设备"
        action={async () => {
          const r = await attempt(() => host().chooseOutput());
          if (r) await choose(r);
        }}
      />
    </Sheet>
  );
}
export function IncomingBanner(p: { onReveal: () => void }) {
  const busy = signal(false);
  return (
    <If when={calls().find(incoming)}>
      {(c) => {
        const info = () => incomingBanner(c());
        const id = () => c().summary.call_id;
        return (
          <View
            style={{
              flex: 1,
              ...t().panel,
              borderRadius: 22,
              paddingHorizontal: 14,
              paddingVertical: 12,
              flexDirection: "row",
              alignItems: "center",
              gap: 12,
              borderWidth: 1,
              borderColor: t().apple ? "#ffffff33" : t().tint,
            }}
          >
            <View
              role="button"
              accessibilityLabel="查看来电"
              onPress={p.onReveal}
              style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 11 }}
            >
              <View
                style={{
                  width: 44,
                  height: 44,
                  borderRadius: 22,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: t().selected,
                }}
              >
                <Text style={{ color: t().accent, fontSize: 20, fontWeight: "600" }}>
                  {info().avatar}
                </Text>
              </View>
              <View style={{ flex: 1, gap: 2 }}>
                <Text
                  style={{
                    color: t().ink,
                    fontSize: 15,
                    fontWeight: "600",
                    numberOfLines: 1,
                    textOverflow: "ellipsis",
                  }}
                >
                  {info().title}
                </Text>
                <Text
                  style={{
                    color: t().secondary,
                    fontSize: 12,
                    numberOfLines: 1,
                    textOverflow: "ellipsis",
                  }}
                >
                  {info().subtitle}
                </Text>
              </View>
            </View>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
              <View
                role="button"
                accessibilityLabel="挂断"
                disabled={busy()}
                onPress={() => {
                  if (busy()) return;
                  busy.set(true);
                  void send({ type: "decline", call_id: id() }).finally(() => busy.set(false));
                }}
                style={{
                  flexDirection: "row",
                  gap: 6,
                  minWidth: 86,
                  height: 44,
                  paddingHorizontal: 16,
                  borderRadius: 22,
                  justifyContent: "center",
                  alignItems: "center",
                  backgroundColor: "#d93549",
                  opacity: busy() ? 0.55 : 1,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Image src={CALL_ICONS.phoneOff} style={{ width: 16, height: 16, tintColor: "#ffffff" }} />
                <Text style={{ color: "white", fontSize: 15, fontWeight: "600" }}>挂断</Text>
              </View>
              <View
                role="button"
                accessibilityLabel="接听"
                disabled={busy()}
                onPress={() => {
                  if (busy()) return;
                  busy.set(true);
                  p.onReveal();
                  void send({ type: "answer", call_id: id() }).finally(() => busy.set(false));
                }}
                style={{
                  flexDirection: "row",
                  gap: 6,
                  minWidth: 86,
                  height: 44,
                  paddingHorizontal: 16,
                  borderRadius: 22,
                  justifyContent: "center",
                  alignItems: "center",
                  backgroundColor: "#149c59",
                  opacity: busy() ? 0.55 : 1,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Image src={CALL_ICONS.phone} style={{ width: 16, height: 16, tintColor: "#ffffff" }} />
                <Text style={{ color: "white", fontSize: 15, fontWeight: "600" }}>接听</Text>
              </View>
            </View>
          </View>
        );
      }}
    </If>
  );
}
export function CallBar() {
  return (
    <If when={current()}>
      {(c) => (
        <View
          role="button"
          focusable
          accessibilityLabel="返回通话"
          onPress={() => collapsed.set(false)}
          style={{ ...row, backgroundColor: "#087749", padding: 14, borderRadius: t().radius }}
        >
          <Text style={{ flex: 1, color: "white" }}>{peer(c()) + " · " + callStatus(c())}</Text>
          <Text style={{ color: "white" }}>返回通话</Text>
        </View>
      )}
    </If>
  );
}
export function CallPanel() {
  const holding = signal(false);
  return (
    <If when={current()}>
      {(c) => {
        const s = () => c().summary,
          id = () => s().call_id,
          connected = () => s().phase === "Connected",
          active = () => connected() && s().hold === "Active";
        const held = () => s().hold === "Held" || s().hold === "BothHeld";
        const pending = () => s().transfer_state === "Pending" || s().transfer_state === "Completing";
        async function toggleHold() {
          if (holding()) return;
          holding.set(true);
          await send({ type: "hold", call_id: id(), held: !held() });
          holding.set(false);
        }
        return (
          <Scroll
            style={{ flex: 1 }}
            contentStyle={{ flexGrow: 1, padding: 18, gap: 18, alignItems: "center" }}
          >
            <View style={{ ...row, width: "100%", justifyContent: "space-between" }}>
              <Label small>{"分机 " + (state()?.account?.preview.extension ?? "")}</Label>
              <Button label="收起" action={() => collapsed.set(true)} />
            </View>
            <If
              when={connected() && keypad() && active()}
              else={
                <View style={{ flexGrow: 1, width: "100%", alignItems: "center", gap: 18 }}>
                  <View style={{ flexGrow: 1, alignItems: "center", justifyContent: "center", gap: 10 }}>
                    <View
                      style={{
                        width: 78,
                        height: 78,
                        borderRadius: 39,
                        alignItems: "center",
                        justifyContent: "center",
                        backgroundColor: t().selected,
                      }}
                    >
                      <Text style={{ color: t().accent, fontSize: 32 }}>
                        {c().peer_name?.slice(0, 1) || "☎"}
                      </Text>
                    </View>
                    <Label title>{peer(c())}</Label>
                    <If when={c().peer_name && c().peer_number}>
                      <Label small>{c().peer_number}</Label>
                    </If>
                    <Label>{callStatus(c())}</Label>
                    <If when={pending()}>
                      <Label>
                        {"等待转接结果" +
                          (transferTarget()?.id === id() ? " · " + transferTarget()?.target : "")}
                      </Label>
                    </If>
                  </View>
                  <If when={original() || orphan()?.id === id()}>
                    <ConsultControls />
                  </If>
                  <If when={!original() && calls().length > 1}>
                    <Each of={calls().filter((x) => x.summary.call_id !== id())}>
                      {(other) => (
                        <Button
                          label={peer(other()) + " · " + callStatus(other())}
                          disabled={incoming(c())}
                          action={() => selectedCall.set(other().summary.call_id)}
                        />
                      )}
                    </Each>
                  </If>
                  <If when={connected()}>
                    <View style={{ alignItems: "center", gap: 14 }}>
                      <View style={{ flexDirection: "row", justifyContent: "center", gap: 14 }}>
                        <CallActionTile
                          icon={s().muted ? "micOff" : "mic"}
                          selected={s().muted}
                          label={s().muted ? "已静音" : "静音"}
                          action={() => send({ type: "mute", call_id: id(), muted: !s().muted })}
                        />
                        <CallActionTile
                          icon={held() ? "play" : "pause"}
                          selected={held()}
                          label={
                            held()
                              ? "恢复"
                              : s().hold === "Holding"
                                ? "保持中"
                                : s().hold === "Resuming"
                                  ? "恢复中"
                                  : "保持"
                          }
                          disabled={
                            holding() ||
                            pending() ||
                            s().transfer_state === "Consulting" ||
                            (!active() && !held())
                          }
                          action={toggleHold}
                        />
                        <CallActionTile
                          icon="grid"
                          label="键盘"
                          selected={keypad()}
                          disabled={!active()}
                          action={() => keypad.set(true)}
                        />
                      </View>
                      <View style={{ flexDirection: "row", justifyContent: "center", gap: 14 }}>
                        <CallActionTile
                          icon="volume"
                          disabled={!active()}
                          label={
                            state()?.route && state()?.route !== "Default"
                              ? routeName(state()!.route)
                              : "音频"
                          }
                          action={() => modal.set("音频")}
                        />
                        <CallActionTile
                          icon="transfer"
                          label="转接"
                          disabled={!active() || pending() || calls().length !== 1}
                          action={() => modal.set("转接")}
                        />
                      </View>
                    </View>
                  </If>
                </View>
              }
            >
              <View style={{ flexGrow: 1, width: "100%", alignItems: "center", justifyContent: "center", gap: 16 }}>
                <View style={{ alignItems: "center", gap: 4 }}>
                  <Label title>{peer(c())}</Label>
                  <Label small>{callStatus(c())}</Label>
                </View>
                <Pad press={(digit) => send({ type: "sendDtmf", call_id: id(), digit })} />
                <Button label="返回" action={() => keypad.set(false)} />
              </View>
            </If>
            <View style={{ ...row, marginTop: 18, gap: 20, justifyContent: "center" }}>
              <If
                when={incoming(c())}
                else={
                  <CallPrimaryPill
                    icon="phoneOff"
                    label="挂断"
                    tone="danger"
                    wide
                    disabled={s().phase === "Ending"}
                    action={() => send({ type: "end", call_id: id() })}
                  />
                }
              >
                <CallPrimaryPill
                  icon="phoneOff"
                  label="拒接"
                  tone="danger"
                  action={() => send({ type: "decline", call_id: id() })}
                />
                <CallPrimaryPill
                  icon="phone"
                  label="接听"
                  tone="positive"
                  action={() => send({ type: "answer", call_id: id() })}
                />
              </If>
            </View>
            <If when={modal() === "转接"}>
              <TransferSheet />
            </If>
          </Scroll>
        );
      }}
    </If>
  );
}

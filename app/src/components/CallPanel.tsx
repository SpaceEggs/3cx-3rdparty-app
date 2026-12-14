import { View, Scroll, Text, Image, signal } from "nsh";
import { Popover } from "nsh/base";
import {
  current,
  original,
  calls,
  orphan,
  state,
  theme as t,
  collapsed,
  keypad,
  transferMode,
  modal,
  callStatus,
  incoming,
  send,
  routeName,
  host,
  attempt,
  phone,
  wide,
  selectedCall,
  transferTarget,
} from "../state/store";
import type { AudioRoute } from "../bridge/contracts";
import { incomingBanner, peer, sanitizeDial } from "../state/models";
import { Button, CALL_ICONS, CallPrimaryPill, Field, Label, dismiss, row } from "./Common";
import { Pad, padSize } from "./DialpadPanel";
import { ConsultControls } from "./TransferSheet";

function CallActionTile(p: {
  icon: keyof typeof CALL_ICONS;
  label: string;
  selected?: boolean;
  disabled?: boolean;
  action?: () => void;
}) {
  const fg = () => (p.selected ? t().accent : t().ink);
  return (
    <View
      role="button"
      accessibilityLabel={p.label}
      accessibilityState={{ selected: p.selected, disabled: p.disabled }}
      disabled={p.disabled}
      focusable={!p.disabled}
      onPress={
        p.action
          ? () => {
              if (!p.disabled) p.action?.();
            }
          : undefined
      }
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

function AudioPopoverTile(p: { disabled?: boolean; label: string }) {
  async function choose(route: AudioRoute) {
    const c = current();
    if (!c || (await send({ type: "selectRoute", route, call_id: c.summary.call_id }))) dismiss();
  }
  return (
    <Popover
      open={modal() === "音频"}
      onOpenChange={(e) => {
        if (e.open && p.disabled) return;
        modal.set(e.open ? "音频" : null);
      }}
      placement="bottom"
      align="center"
      offset={8}
      margin={12}
      popupStyle={{ borderRadius: 18 }}
      trigger={
        <CallActionTile
          icon="volume"
          selected={modal() === "音频"}
          disabled={p.disabled}
          label={p.label}
        />
      }
    >
      <View
        style={{
          ...t().panel,
          ...(t().apple ? {} : { backgroundColor: t().surface }),
          width: 228,
          padding: 8,
          gap: 4,
          borderRadius: 18,
          borderWidth: 1,
          borderColor: t().apple ? "#ffffff33" : t().tint,
        }}
      >
        <Each
          of={
            (phone
              ? ["Default", "Earpiece", "Speaker", "Bluetooth"]
              : ["Default", "Bluetooth"]) as AudioRoute[]
          }
        >
          {(r) => {
            const selected = () => state()?.route === r();
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={routeName(r())}
                accessibilityState={{ selected: selected() }}
                onPress={() => choose(r())}
                style={{
                  ...row,
                  height: 40,
                  borderRadius: 12,
                  backgroundColor: selected() ? t().selected : "transparent",
                  paddingHorizontal: 12,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Text
                  style={{
                    flex: 1,
                    color: selected() ? t().accent : t().ink,
                    fontSize: 14,
                    fontWeight: selected() ? "600" : "normal",
                  }}
                >
                  {routeName(r())}
                </Text>
                <If when={selected()}>
                  <Text style={{ color: t().accent, fontSize: 14, fontWeight: "600" }}>✓</Text>
                </If>
              </View>
            );
          }}
        </Each>
        <View style={{ height: 1, backgroundColor: t().apple ? "#ffffff22" : t().tint, marginVertical: 2 }} />
        <View
          role="button"
          focusable
          accessibilityLabel="选择系统音频设备"
          onPress={async () => {
            dismiss();
            const r = await attempt(() => host().chooseOutput());
            if (r) await choose(r);
          }}
          style={{
            ...row,
            height: 40,
            borderRadius: 12,
            paddingHorizontal: 12,
          }}
          activeStyle={{ opacity: 0.72 }}
        >
          <Text style={{ flex: 1, color: t().ink, fontSize: 14 }}>选择系统音频设备…</Text>
        </View>
      </View>
    </Popover>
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
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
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
                  minWidth: 80,
                  height: 40,
                  paddingHorizontal: 14,
                  borderRadius: 20,
                  justifyContent: "center",
                  alignItems: "center",
                  backgroundColor: "#d93549",
                  opacity: busy() ? 0.55 : 1,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Image src={CALL_ICONS.phoneOff} style={{ width: 15, height: 15, tintColor: "#ffffff" }} />
                <Text style={{ color: "white", fontSize: 14, fontWeight: "600" }}>挂断</Text>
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
                  minWidth: 80,
                  height: 40,
                  paddingHorizontal: 14,
                  borderRadius: 20,
                  justifyContent: "center",
                  alignItems: "center",
                  backgroundColor: "#149c59",
                  opacity: busy() ? 0.55 : 1,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Image src={CALL_ICONS.phone} style={{ width: 15, height: 15, tintColor: "#ffffff" }} />
                <Text style={{ color: "white", fontSize: 14, fontWeight: "600" }}>接听</Text>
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
  const transferInput = signal("");
  const transferBusy = signal(false);
  return (
    <If when={current()}>
      {(c) => {
        const s = () => c().summary,
          id = () => s().call_id,
          connected = () => s().phase === "Connected",
          active = () => connected() && s().hold === "Active";
        const held = () => s().hold === "Held" || s().hold === "BothHeld";
        const pending = () => s().transfer_state === "Pending" || s().transfer_state === "Completing";
        const canTransfer = () => active() && !pending() && calls().length === 1;
        const inTransfer = () => !!transferMode() && canTransfer();
        const inKeypad = () => !inTransfer() && connected() && keypad() && active();
        async function toggleHold() {
          if (holding()) return;
          holding.set(true);
          await send({ type: "hold", call_id: id(), held: !held() });
          holding.set(false);
        }
        function openTransfer(mode: "blind" | "consult") {
          transferInput.set("");
          keypad.set(false);
          transferMode.set(mode);
        }
        async function submitTransfer() {
          const mode = transferMode();
          const target = sanitizeDial(transferInput());
          if (!mode || !target || transferBusy()) return;
          transferBusy.set(true);
          transferTarget.set({ id: id(), target });
          const ok = await send({
            type: mode === "blind" ? "transferBlind" : "startConsult",
            call_id: id(),
            target,
          });
          if (ok) {
            transferMode.set(null);
            transferInput.set("");
          } else {
            transferTarget.set(null);
          }
          transferBusy.set(false);
        }
        const statusLine = () => {
          const parts: string[] = [];
          if (c().peer_name && c().peer_number) parts.push(c().peer_number!);
          parts.push(callStatus(c()));
          if (pending()) {
            parts.push(
              "等待转接" + (transferTarget()?.id === id() ? " " + transferTarget()?.target : ""),
            );
          }
          return parts.join(" · ");
        };
        return (
          <View style={{ flex: 1 }}>
            <Scroll
              style={{ flex: 1 }}
              contentStyle={{
                flexGrow: 1,
                alignItems: "center",
                justifyContent: "center",
                padding: 18,
                gap: 18,
              }}
            >
              {/* Slot 1: 112pt header slot aligned with DialpadPanel input slot */}
              <View
                style={{
                  width: "100%",
                  maxWidth: 340,
                  height: 112,
                  alignItems: "center",
                  justifyContent: "center",
                  gap: 6,
                }}
              >
                <If
                  when={inTransfer()}
                  else={
                    <View style={{ alignItems: "center", justifyContent: "center", gap: 4 }}>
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
                          {c().peer_name?.slice(0, 1) || "☎"}
                        </Text>
                      </View>
                      <Label title>{peer(c())}</Label>
                      <Label small>{statusLine()}</Label>
                    </View>
                  }
                >
                  <View style={{ width: "100%" }}>
                    <Field
                      dial
                      label={transferMode() === "blind" ? "输入盲转号码" : "输入咨询转号码"}
                      value={transferInput()}
                      change={transferInput.set}
                      submit={submitTransfer}
                    />
                  </View>
                  <View style={{ height: 18, justifyContent: "center" }}>
                    <If
                      when={transferInput() && !sanitizeDial(transferInput())}
                      else={
                        <Label small>
                          {(transferMode() === "blind" ? "盲转" : "咨询转") + " · " + peer(c())}
                        </Label>
                      }
                    >
                      <Label danger>请输入单个有效号码</Label>
                    </If>
                  </View>
                </If>
              </View>

              {/* Slot 2: 4*padSize + 36 middle slot aligned with DialpadPanel Pad */}
              <View
                style={{
                  width: "100%",
                  minHeight: 4 * padSize() + 36,
                  alignItems: "center",
                  justifyContent: "center",
                  gap: 16,
                }}
              >
                <If
                  when={inTransfer()}
                  else={
                    <If
                      when={inKeypad()}
                      else={
                        <View style={{ width: "100%", alignItems: "center", gap: 16 }}>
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
                                <AudioPopoverTile
                                  disabled={!active()}
                                  label={
                                    state()?.route && state()?.route !== "Default"
                                      ? routeName(state()!.route)
                                      : "音频"
                                  }
                                />
                                <CallActionTile
                                  icon="blindTransfer"
                                  label="盲转"
                                  disabled={!canTransfer()}
                                  action={() => openTransfer("blind")}
                                />
                                <CallActionTile
                                  icon="consultTransfer"
                                  label="咨询转"
                                  disabled={!canTransfer()}
                                  action={() => openTransfer("consult")}
                                />
                              </View>
                            </View>
                          </If>
                        </View>
                      }
                    >
                      <Pad press={(digit) => send({ type: "sendDtmf", call_id: id(), digit })} />
                    </If>
                  }
                >
                  <Pad
                    press={(digit) => transferInput.update((v) => v + digit)}
                    plus={() => transferInput.update((v) => v + "+")}
                  />
                </If>
              </View>

              {/* Slot 3: 52pt bottom action slot aligned with DialpadPanel dial row */}
              <View style={{ ...row, height: 52, justifyContent: "center", gap: 14 }}>
                <If
                  when={inTransfer()}
                  else={
                    <If
                      when={inKeypad()}
                      else={
                        <If
                          when={incoming(c())}
                          else={
                            <View style={{ ...row, gap: 14 }}>
                              <View style={{ width: 76 }} />
                              <CallPrimaryPill
                                icon="phoneOff"
                                label="挂断"
                                tone="danger"
                                disabled={s().phase === "Ending"}
                                action={() => send({ type: "end", call_id: id() })}
                              />
                              <View style={{ width: 76 }} />
                            </View>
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
                      }
                    >
                      <View style={{ width: 76 }} />
                      <CallPrimaryPill
                        icon="phoneOff"
                        label="挂断"
                        tone="danger"
                        disabled={s().phase === "Ending"}
                        action={() => send({ type: "end", call_id: id() })}
                      />
                      <View style={{ width: 76, alignItems: "flex-start" }}>
                        <Button label="返回" action={() => keypad.set(false)} />
                      </View>
                    </If>
                  }
                >
                  <View style={{ width: 76, alignItems: "flex-end" }}>
                    <Button
                      label="退格"
                      disabled={!transferInput()}
                      action={() => transferInput.update((v) => v.slice(0, -1))}
                    />
                  </View>
                  <CallPrimaryPill
                    icon={transferMode() === "blind" ? "blindTransfer" : "consultTransfer"}
                    label={transferMode() === "blind" ? "盲转" : "咨询转"}
                    tone="primary"
                    disabled={transferBusy() || !sanitizeDial(transferInput())}
                    action={submitTransfer}
                  />
                  <View style={{ width: 76, alignItems: "flex-start" }}>
                    <Button
                      label="返回"
                      action={() => {
                        transferMode.set(null);
                        transferInput.set("");
                      }}
                    />
                  </View>
                </If>
              </View>
            </Scroll>
            <If when={!wide()}>
              <View style={{ position: "absolute", top: 22, left: 18 }}>
                <Label small>{"分机 " + (state()?.account?.preview.extension ?? "")}</Label>
              </View>
            </If>
            <View style={{ position: "absolute", top: 14, right: 14 }}>
              <Button label="收起" action={() => collapsed.set(true)} />
            </View>
          </View>
        );
      }}
    </If>
  );
}

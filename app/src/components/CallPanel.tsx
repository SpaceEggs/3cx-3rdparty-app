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
  wide,
  selectedCall,
  transferTarget,
} from "../state/store";
import type { AudioRoute } from "../bridge/contracts";
import { incomingBanner, peer } from "../state/models";
import { Button, CALL_ICONS, CallPrimaryPill, Label, Sheet, dismiss, row } from "./Common";
import { Pad, padSize } from "./DialpadPanel";
import { ConsultControls, TransferSheet } from "./TransferSheet";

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
              <If
                when={connected() && keypad() && active()}
                else={
                  <View style={{ width: "100%", alignItems: "center", gap: 18 }}>
                    <View
                      style={{
                        width: "100%",
                        minHeight: 58 + 18 + 4 * padSize() + 36,
                        alignItems: "center",
                        justifyContent: "center",
                        gap: 24,
                      }}
                    >
                      <View style={{ alignItems: "center", justifyContent: "center", gap: 8 }}>
                        <View
                          style={{
                            width: 72,
                            height: 72,
                            borderRadius: 36,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor: t().selected,
                          }}
                        >
                          <Text style={{ color: t().accent, fontSize: 30 }}>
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
                    <View style={{ ...row, height: 52, gap: 16, justifyContent: "center" }}>
                      <If
                        when={incoming(c())}
                        else={
                          <CallPrimaryPill
                            icon="phoneOff"
                            label="挂断"
                            tone="danger"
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
                  </View>
                }
              >
                <View style={{ width: "100%", alignItems: "center", gap: 18 }}>
                  <View style={{ height: 58, alignItems: "center", justifyContent: "center", gap: 4 }}>
                    <Label title>{peer(c())}</Label>
                    <Label small>{callStatus(c())}</Label>
                  </View>
                  <Pad press={(digit) => send({ type: "sendDtmf", call_id: id(), digit })} />
                  <View style={{ ...row, height: 52, justifyContent: "center", gap: 14 }}>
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
                  </View>
                </View>
              </If>
              <If when={modal() === "转接"}>
                <TransferSheet />
              </If>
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

import { mount, View, Text, Notifications, cleanup, effect, lifecycle, safeArea, untracked, signal } from "nsh";
import { Window, Application, Menu, Tray, type WindowRef } from "nsh/desktop";
import {
  theme as t,
  state,
  tab,
  phone,
  wide,
  current,
  collapsed,
  modal,
  notice,
  refresh,
  start,
  os,
  incoming,
  host,
} from "./state/store";
import { row, Button, Label, Sheet, dismiss } from "./components/Common";
import { peer } from "./state/models";
import { PresenceControl } from "./components/PresenceControl";
import { HistoryPanel } from "./components/HistoryPanel";
import { DialpadPanel } from "./components/DialpadPanel";
import { AudioSheet, CallPanel, CallBar } from "./components/CallPanel";
import { SettingsPanel, Removal } from "./components/SettingsPanel";
import { Welcome, OnboardingModal } from "./components/OnboardingModal";
import { DiagnosticsModal } from "./components/DiagnosticsModal";

let main: WindowRef | undefined;
let explainedClose = false;
function Tabs() {
  return (
    <View
      style={{
        ...t().capsule,
        ...row,
        alignSelf: "center",
        padding: 6,
        gap: 4,
        marginBottom: phone ? 6 : 0,
      }}
    >
      <Each of={["拨号", "通话记录", "设置"] as const}>
        {(name) => <Button label={name()} selected={tab() === name()} action={() => tab.set(name())} />}
      </Each>
    </View>
  );
}
const expanded = () => !!current() && !collapsed();
function Workspace() {
  return (
    <View style={{ flex: 1, gap: 12 }}>
      <If when={!wide() && !phone}>
        <Tabs />
      </If>
      <If
        when={tab() === "设置" && !expanded()}
        else={
          <View style={{ flex: 1, flexDirection: "row", gap: 16 }}>
            <If when={wide() || tab() === "通话记录"}>
              <View style={wide() ? { width: "40%" } : { flex: 1 }}>
                <HistoryPanel />
              </View>
            </If>
            <If when={wide() || tab() !== "通话记录"}>
              <View style={{ ...t().panel, flex: 1 }}>
                <If when={expanded()} else={<DialpadPanel />}>
                  <CallPanel />
                </If>
              </View>
            </If>
          </View>
        }
      >
        <SettingsPanel />
      </If>
      <If when={phone}>
        <Tabs />
      </If>
    </View>
  );
}
function App() {
  const initialized = signal(false);
  effect(() => {
    if (lifecycle() === "active")
      untracked(() => {
        if (initialized()) void refresh();
        initialized.set(true);
      });
  });
  return (
    <View
      style={{
        ...t().canvas,
        flex: 1,
        gap: 12,
        paddingHorizontal: phone ? 12 : 18,
        paddingTop: safeArea().top + 12,
        paddingBottom: safeArea().bottom + 12,
      }}
    >
      <If when={notice()}>
        <View style={row}>
          <View style={{ flex: 1 }} accessibilityLiveRegion="polite">
            <Label small>{notice()}</Label>
          </View>
          <Button label="知道了" action={() => notice.set("")} />
        </View>
      </If>
      <If
        when={expanded() && !wide()}
        else={
          <View style={{ flex: 1, gap: 12 }}>
            <View style={row}>
              <View
                style={{
                  width: 42,
                  height: 42,
                  borderRadius: 22,
                  justifyContent: "center",
                  alignItems: "center",
                  backgroundColor: t().selected,
                }}
              >
                <Text style={{ color: t().accent, fontSize: 19 }}>
                  {state()?.account?.preview.account_name?.slice(0, 1) || "☎"}
                </Text>
              </View>
              <View style={{ flex: 1, gap: 3 }}>
                <Label>{state()?.account?.preview.account_name || "分机"}</Label>
                <Label small>{state()?.account?.preview.extension || "未登录"}</Label>
              </View>
              <PresenceControl />
              <If when={wide() && state()?.account}>
                <Button
                  label={tab() === "设置" && !expanded() ? "返回" : "设置"}
                  action={() => {
                    if (expanded()) {
                      collapsed.set(true);
                      tab.set("设置");
                    } else tab.set(tab() === "设置" ? "拨号" : "设置");
                  }}
                />
              </If>
            </View>
            <If when={current() && collapsed()}>
              <CallBar />
            </If>
            <If when={state()?.status.foreground_only}>
              <Label small>仅前台可接听来电</Label>
            </If>
            <If when={state()?.account || current()} else={<Welcome />}>
              <Workspace />
            </If>
          </View>
        }
      >
        <CallPanel />
      </If>
      <If when={modal() === "驻留"}>
        <Sheet title="关闭后仍可接听">
          <Label>
            关闭窗口后，应用会在后台运行。重新打开应用即可返回。若要彻底退出，请从应用菜单退出，退出后将无法接听来电。
          </Label>
          <Button
            label="关闭窗口并保持运行"
            tone="primary"
            action={() => {
              explainedClose = true;
              dismiss();
              main?.hide();
            }}
          />
        </Sheet>
      </If>
      <If when={modal() === "导入"}>
        <OnboardingModal />
      </If>
      <If when={modal() === "诊断"}>
        <DiagnosticsModal />
      </If>
      <If when={modal() === "移除"}>
        <Removal />
      </If>
      <If when={modal() === "音频"}>
        <AudioSheet />
      </If>
    </View>
  );
}
mount(() => {
  cleanup(start());
  if (phone) return <App />;
  const reveal = () => {
    main?.show();
    main?.focus();
  };
  cleanup(Application.on("reopen", reveal));
  try {
    cleanup(Notifications.on("press", reveal));
  } catch {
    // Non-bundle or restricted hosts may omit notification capability.
  }
  let askedPermission = false;
  effect(() => {
    if (!askedPermission && state()?.account) {
      askedPermission = true;
      const request = host().requestNotifications;
      if (request) {
        void request()
          .then((ok) => {
            if (!ok) return Notifications.requestPermission().then(() => undefined);
          })
          .catch(() => Notifications.requestPermission().catch(() => {}));
      } else {
        void Notifications.requestPermission().catch(() => {});
      }
    }
  });
  if (os === "macos") {
    Tray.set({title:[{text:"☎"}],tooltip:"Softphone",menu:[
      {label:"显示 Softphone",onSelect:reveal},
      {type:"separator"},
      {label:"退出 Softphone",onSelect:()=>Menu.perform("quit")},
    ]});
    cleanup(()=>Tray.set(null));
  }
  let ringingId: string | undefined;
  let notifiedKey: string | undefined;
  let notifyGen = 0;
  effect(() => {
    const c = current();
    const next = c && incoming(c) ? c.summary.call_id : undefined;
    if (ringingId && next !== ringingId) {
      const prev = ringingId;
      ringingId = undefined;
      notifiedKey = undefined;
      notifyGen++;
      void host().closeIncomingNotification?.(prev).catch(() => {});
      void Notifications.close(`call:${prev}`).catch(() => {});
    }
    if (!next || !c) return;
    ringingId = next;
    const name = c.peer_name?.trim() || "";
    const num = c.peer_number || "";
    const title = name || num || "匿名来电";
    const subtitle = "3CX 来电";
    const body = name && num ? num : "";
    const key = `${next}|${title}|${body}`;
    if (key === notifiedKey) return;
    const gen = ++notifyGen;
    // Coalesce same-tick Input::Incoming + caller_identity updates before posting.
    queueMicrotask(() => {
      if (gen !== notifyGen) return;
      const latest = current();
      if (!latest || !incoming(latest) || latest.summary.call_id !== next) return;
      const latestName = latest.peer_name?.trim() || "";
      const latestNum = latest.peer_number || "";
      const finalTitle = latestName || latestNum || peer(latest);
      const finalBody = latestName && latestNum ? latestNum : "";
      const finalKey = `${next}|${finalTitle}|${finalBody}`;
      if (finalKey === notifiedKey) return;
      notifiedKey = finalKey;
      const nativeNotify = host().notifyIncoming;
      const fallback = () =>
        Notifications.show({
          id: `call:${next}`,
          title: subtitle,
          body: finalBody ? `${finalTitle} (${finalBody})` : finalTitle,
        })
          .then((shown) => {
            if (!shown) reveal();
          })
          .catch(reveal);
      if (nativeNotify) {
        void nativeNotify(next, finalTitle, subtitle, finalBody)
          .then((ok) => {
            if (!ok) return fallback();
          })
          .catch(fallback);
      } else {
        void fallback();
      }
    });
  });
  let lastBadge = -1;
  effect(() => {
    const count = state()?.missed_count ?? 0;
    if (count !== lastBadge) {
      lastBadge = count;
      void Notifications.setBadge(count).catch(() => {});
    }
  });
  return (
    <Window
      id="main"
      title="3CX 分机"
      defaultSize={{ width: 1024, height: 780 }}
      titleBar={os === "macos" ? {style:"hidden",height:42} : {style:"default"}}
      backdrop={os === "windows" || os === "macos" ? "window" : "none"}
      ref={(ref) => {
        main = ref;
      }}
      closeOnPress={false}
      onClosePress={() => {
        if (os === "macos" || explainedClose || current() || modal()) main?.hide();
        else modal.set("驻留");
      }}
    >
      {App}
    </Window>
  );
});

import {
  mount,
  View,
  Image,
  Text,
  Notifications,
  cleanup,
  effect,
  lifecycle,
  safeArea,
  untracked,
  signal,
  setColorScheme,
} from "nsh";
import { Window, Application, Menu, Tray, displays, titleBar, type MenuItem, type TrayTitleRun, type WindowRef } from "nsh/desktop";
import {
  theme as t,
  trayIcon,
  appearance,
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
  send,
  os,
  incoming,
} from "./state/store";
import type { PresenceProfile } from "./bridge/contracts";
import { CALL_ICONS, row, Avatar, Button, Label, Sheet, dismiss } from "./components/Common";
import { incomingBanner, presence, profileLabel, profiles } from "./state/models";
import { PresenceControl } from "./components/PresenceControl";
import { HistoryPanel, HistoryDetails } from "./components/HistoryPanel";
import { DialpadPanel } from "./components/DialpadPanel";
import { CallPanel, CallBar, IncomingBanner } from "./components/CallPanel";
import { SettingsPanel, Removal } from "./components/SettingsPanel";
import { Welcome, OnboardingModal } from "./components/OnboardingModal";
import { DiagnosticsModal } from "./components/DiagnosticsModal";

let main: WindowRef | undefined;
let explainedClose = false;
const expanded = () => !!current() && !collapsed();
const navigation = [
  { page: "拨号", label: "拨号盘", icon: CALL_ICONS.grid },
  { page: "通话记录", label: "最近", icon: CALL_ICONS.recent },
  { page: "设置", label: "设置", icon: CALL_ICONS.settings },
] as const;

function Tabs() {
  return (
    <View
      style={wide() ? {
        width: 84, paddingVertical: 18, alignItems: "center", gap: 10,
        backgroundColor: t().dark ? "#151517" : "#f7f8fa",
        borderRightWidth: 1, borderColor: t().border,
      } : { ...row, backgroundColor: t().tint, paddingVertical: 6 }}
    >
      <Each of={navigation}>
        {(item) => {
          const selected = () => (expanded() ? "拨号" : tab()) === item().page;
          const color = () => selected() ? t().accent : t().secondary;
          return (
            <View style={wide() ? (item().page === "设置" ? { flex: 1, justifyContent: "flex-end" } : {}) : { flex: 1 }}>
              <View
                role="button"
                focusable
                accessibilityLabel={item().label}
                accessibilityState={{ selected: selected() }}
                onPress={() => {
                  if (expanded() && item().page !== "拨号") collapsed.set(true);
                  tab.set(item().page);
                }}
                activeStyle={{ opacity: 0.6 }}
                focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
                style={{
                  ...(wide() ? { width: 66, height: 70 } : { height: 52 }),
                  alignItems: "center", justifyContent: "center", gap: 5, borderRadius: 13,
                  backgroundColor: wide() && selected() ? t().selected : "transparent",
                }}
              >
                <Image src={item().icon} style={{ width: 24, height: 24, tintColor: color() }} />
                <Text style={{ color: color(), fontSize: 13 }}>{item().label}</Text>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function Workspace() {
  return (
    <View style={{ flex: 1, flexDirection: wide() ? "row" : "column-reverse" }}>
      <Tabs />
      <If
        when={tab() === "设置" && !expanded()}
        else={
          <View style={{ flex: 1, flexDirection: "row" }}>
            <If when={wide() || tab() === "通话记录"}>
              <View style={wide() ? { width: "40%", borderRightWidth: 1, borderColor: t().border } : { flex: 1 }}>
                <HistoryPanel separate={wide() && tab() === "通话记录" && !expanded()} />
              </View>
            </If>
            <If when={wide() || tab() !== "通话记录"}>
              <View style={{ ...t().panel, flex: 1 }}>
                <If when={expanded()} else={
                  <If when={tab() === "通话记录"} else={<DialpadPanel />}>
                    <HistoryDetails separate />
                  </If>
                }>
                  <CallPanel />
                </If>
              </View>
            </If>
          </View>
        }
      >
        <SettingsPanel />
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
        paddingTop: os === "macos" ? 0 : safeArea().top,
        paddingBottom: safeArea().bottom,
      }}
    >
      <If when={os === "macos"}>
        <View
          desktop={{ windowDrag: true }}
          style={{
            height: titleBar().height || 36,
            flexShrink: 0,

          }}
        />
      </If>
      <If when={notice()}>
        <View style={{ ...row, paddingHorizontal: 16 }}>
          <View style={{ flex: 1 }} accessibilityLiveRegion="polite">
            <Label small>{notice()}</Label>
          </View>
          <Button label="知道了" action={() => notice.set("")} />
        </View>
      </If>
      <If
        when={expanded() && !wide()}
        else={
          <View style={{ flex: 1 }}>
            <View style={{ ...row, paddingHorizontal: wide() ? 24 : 14, paddingBottom: 12, paddingTop: 6, borderBottomWidth: 1, borderColor: t().border }}>
              <If when={wide()}>
                <View style={{ ...row, flex: 1 }}>
                  <View style={{ width: 36, height: 36, borderRadius: 10, backgroundColor: t().accent, alignItems: "center", justifyContent: "center" }}>
                    <Image src={CALL_ICONS.handset} style={{ width: 21, height: 21, tintColor: "#ffffff" }} />
                  </View>
                  <Text style={{ fontSize: 22, fontWeight: "600", color: t().ink }}>Softphone</Text>
                </View>
              </If>
              <Avatar
                uri={state()?.avatar}
                fallback={state()?.account?.preview.account_name?.slice(0, 1) || "☎"}
                size={36}
              />
              <View style={wide() ? { maxWidth: 180, gap: 2 } : { flex: 1, gap: 2 }}>
                <Label>{state()?.account?.preview.account_name || "分机"}</Label>
                <Label small>{state()?.account?.preview.extension || "未登录"}</Label>
              </View>
              <PresenceControl />
              <If when={wide()}>
                <View role="button" focusable accessibilityLabel={t().dark ? "浅色模式" : "深色模式"}
                  onPress={() => appearance.set(t().dark ? "浅色" : "深色")}
                  style={{ width: 42, height: 42, alignItems: "center", justifyContent: "center" }}>
                  <Text style={{ fontSize: 24, color: t().ink }}>{t().dark ? "☀︎" : "☾"}</Text>
                </View>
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
    </View>
  );
}
mount(() => {
  cleanup(start());
  effect(() => {
    const mode = appearance();
    setColorScheme(mode === "浅色" ? "light" : mode === "深色" ? "dark" : "system");
  });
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
      void Notifications.requestPermission().catch(() => {});
    }
  });
  if (os === "macos") {
    effect(() => {
      const s = state();
      const info = presence(s?.status, s?.profile_labels);
      const missed = s?.missed_count ?? 0;
      const acct = s?.account?.preview;
      const title: TrayTitleRun[] = [{ text: "●", color: info.color }];
      if (missed > 0) title.push({ text: ` ${missed}` });
      const tooltip = acct
        ? `${acct.account_name || acct.extension} (${acct.extension}) · ${info.title}${info.subtitle ? ` (${info.subtitle})` : ""}`
        : "Softphone";
      const menu: MenuItem[] = [{ label: "显示 Softphone", onSelect: reveal }];
      if (acct) {
        menu.push(
          { type: "separator" },
          {
            label: `${acct.account_name || acct.extension} · ${info.title}${info.subtitle ? ` (${info.subtitle})` : ""}`,
            disabled: true,
          },
          ...(Object.keys(profiles) as PresenceProfile[]).map((p) => ({
            label: profileLabel(p, s?.profile_labels),
            checked: s?.profile === p,
            onSelect: () => {
              void send({ type: "setPresence", profile: p });
            },
          })),
        );
      }
      menu.push(
        { type: "separator" },
        { label: "退出 Softphone", onSelect: () => Menu.perform("quit") },
      );
      Tray.set({ icon: trayIcon(), title, tooltip, menu });
    });
    cleanup(() => Tray.set(null));
  }
  let ringingId: string | undefined;
  let notifiedKey: string | undefined;
  let notifyTimer: ReturnType<typeof setTimeout> | undefined;
  let bannerWin: WindowRef | undefined;
  const closeBanner = () => {
    if (bannerWin) {
      const w = bannerWin;
      bannerWin = undefined;
      try {
        w.close();
      } catch {
        // Ignore already-closed panel.
      }
    }
  };
  cleanup(() => {
    if (notifyTimer) clearTimeout(notifyTimer);
    closeBanner();
  });
  effect(() => {
    const c = current();
    const next = c && incoming(c) ? c.summary.call_id : undefined;
    if (ringingId && next !== ringingId) {
      const prev = ringingId;
      ringingId = undefined;
      notifiedKey = undefined;
      if (notifyTimer) {
        clearTimeout(notifyTimer);
        notifyTimer = undefined;
      }
      closeBanner();
      void Notifications.close(`call:${prev}`).catch(() => {});
    }
    if (!next || !c) return;
    ringingId = next;
    if (!bannerWin) {
      const width = 412;
      const height = 86;
      const vb = untracked(() => displays()[0]?.visibleBounds);
      const defaultPosition = vb
        ? {
            x: Math.round(vb.origin.x + (vb.size.width - width) / 2),
            y: Math.round(vb.origin.y + 14),
          }
        : ("center" as const);
      try {
        const opened = Window.open(() => <IncomingBanner onReveal={reveal} />, {
          id: "incoming-call",
          kind: "panel",
          title: "3CX 来电",
          frame: "none",
          transparent: os === "macos",
          backdrop: os === "macos" ? "none" : "popover",
          level: "aboveDock",
          workspaces: "all",
          activate: false,
          resizable: false,
          movable: false,
          minimizable: false,
          maximizable: false,
          closable: false,
          closeOnPress: false,
          closeOnEscape: false,
          closeOnBlur: false,
          shadow: true,
          defaultSize: { width, height },
          defaultPosition,
        });
        bannerWin = opened;
        opened.on("close", () => {
          if (bannerWin === opened) bannerWin = undefined;
        });
      } catch {
        bannerWin = undefined;
      }
    }
    const banner = incomingBanner(c);
    const key = `${next}|${banner.title}|${banner.subtitle}`;
    if (key === notifiedKey) return;
    if (notifyTimer) clearTimeout(notifyTimer);
    // Defer past synchronous poll batching so Input::Incoming + caller_identity coalesce.
    notifyTimer = setTimeout(() => {
      notifyTimer = undefined;
      const latest = untracked(() => current());
      if (!latest || !incoming(latest) || latest.summary.call_id !== next) return;
      const finalBanner = incomingBanner(latest);
      const finalKey = `${next}|${finalBanner.title}|${finalBanner.subtitle}`;
      if (finalKey === notifiedKey) return;
      notifiedKey = finalKey;
      void Notifications.show({
        id: `call:${next}`,
        title: finalBanner.title,
        body: finalBanner.subtitle,
      })
        .then((shown) => {
          if (!shown && !bannerWin) reveal();
        })
        .catch(() => {
          if (!bannerWin) reveal();
        });
    }, 0);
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
      titleBar={os === "macos" ? { style: "hidden", height: 36 } : { style: "default" }}
      backdrop="none"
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

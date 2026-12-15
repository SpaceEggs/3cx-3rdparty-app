import {
  mount,
  View,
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
import { row, Avatar, Button, Label, Sheet, dismiss } from "./components/Common";
import { incomingBanner, presence, profileLabel, profiles } from "./state/models";
import { PresenceControl } from "./components/PresenceControl";
import { HistoryPanel } from "./components/HistoryPanel";
import { DialpadPanel } from "./components/DialpadPanel";
import { CallPanel, CallBar, IncomingBanner } from "./components/CallPanel";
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
        gap: os === "macos" ? 6 : 12,
        paddingHorizontal: phone ? 12 : 18,
        paddingTop: os === "macos" ? 0 : safeArea().top + 12,
        paddingBottom: safeArea().bottom + 12,
      }}
    >
      <If when={os === "macos"}>
        <View
          desktop={{ windowDrag: true }}
          style={{
            height: titleBar().height || 36,
            flexShrink: 0,
            marginHorizontal: -18,
          }}
        />
      </If>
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
              <Avatar
                uri={state()?.avatar}
                fallback={state()?.account?.preview.account_name?.slice(0, 1) || "☎"}
                size={42}
              />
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
      const title: TrayTitleRun[] = [
        { text: "☎ " },
        { text: "●", color: info.color },
      ];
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
      Tray.set({ title, tooltip, menu });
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

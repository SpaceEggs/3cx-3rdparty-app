import { View, Text, Image, Scroll, signal, windowSize, cleanup, keymap } from "nsh";
import {
  theme as t,
  state,
  tab,
  modal,
  accountMenu,
  addAccount,
  accounts,
  unreadVoicemails,
  recordingsPermitted,
  send,
  current,
  phone,
  type Tab,
} from "../state/store";
import { Avatar, Button, Label, NAV_ICONS, row } from "./Common";
import type { AccountSummary } from "../bridge/contracts";

const sidebarWidth = () => (phone ? 68 : 88);
const compact = () => phone || windowSize().height < 630;

function NavButton(p: {
  name: Tab;
  icon: keyof typeof NAV_ICONS;
  label: string;
  badge?: number;
  pending?: boolean;
}) {
  const selected = () => !accountMenu() && tab() === p.name;
  const fg = () => (selected() ? t().accent : t().secondary);
  return (
    <View
      role="button"
      focusable={!p.pending}
      disabled={p.pending}
      tooltip={p.pending ? "正在确认录音权限" : undefined}
      accessibilityLabel={p.label}
      accessibilityState={{ selected: selected(), disabled: p.pending }}
      onPress={() => {
        accountMenu.set(false);
        tab.set(p.name);
      }}
      style={{
        width: phone ? 58 : 70,
        minHeight: compact() ? 52 : 68,
        borderRadius: 13,
        alignItems: "center",
        justifyContent: "center",
        gap: 6,
        paddingVertical: compact() ? 4 : 8,
        backgroundColor: selected() ? t().selected : "transparent",
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <View style={{ width: 26, height: 26, alignItems: "center", justifyContent: "center" }}>
        <Image
          src={NAV_ICONS[p.icon]}
          style={{ width: 24, height: 24, tintColor: fg() }}
        />
        <If when={(p.badge ?? 0) > 0}>
          <View
            style={{
              position: "absolute",
              top: -6,
              right: -12,
              minWidth: 19,
              height: 19,
              paddingHorizontal: 5,
              borderRadius: 10,
              backgroundColor: "#e5484d",
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "bold" }}>
              {Math.min(p.badge ?? 0, 99) + (Math.round(p.badge ?? 0) > 99 ? "+" : "")}
            </Text>
          </View>
        </If>
      </View>
      <Text
        style={{
          color: fg(),
          fontSize: phone ? 11 : 13,
          fontWeight: selected() ? "600" : "500",
          numberOfLines: 1,
        }}
      >
        {p.label}
      </Text>
    </View>
  );
}

function AccountRow(p: { item: () => AccountSummary }) {
  const switching = signal("");
  const a = () => p.item();
  const active = () => a().account_id === state()?.account?.account_id;
  const name = () => a().preview.account_name?.trim() || a().preview.extension || "分机";
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={name() + " " + a().preview.extension}
      accessibilityState={{ selected: active() }}
      disabled={!!current()}
      onPress={async () => {
        if (active() || switching() || current()) return;
        switching.set(a().account_id);
        const result = await send({ type: "switchAccount", account_id: a().account_id });
        switching.set("");
        if (result) accountMenu.set(false);
      }}
      style={{
        ...row,
        minHeight: 58,
        paddingHorizontal: 10,
        borderRadius: 14,
        gap: 10,
        opacity: !!current() && !active() ? 0.45 : 1,
        backgroundColor: active() ? t().selected : "transparent",
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Avatar
        uri={a().account_id === state()?.account?.account_id ? state()?.avatar : undefined}
        fallback={name().slice(0, 1)}
        size={36}
      />
      <View style={{ flex: 1, gap: 2 }}>
        <Text
          style={{
            color: active() ? t().accent : t().ink,
            fontSize: 14,
            fontWeight: active() ? "600" : "500",
            numberOfLines: 1,
            textOverflow: "ellipsis",
          }}
        >
          {name()}
        </Text>
        <Text style={{ color: t().secondary, fontSize: 11, numberOfLines: 1, textOverflow: "ellipsis" }}>
          {a().preview.extension + " · " + a().preview.pbx_host}
        </Text>
      </View>
      <If when={active()}>
        <Text style={{ color: t().accent, fontSize: 14, fontWeight: "600" }}>✓</Text>
      </If>
    </View>
  );
}

export function AccountDrawer() {
  const close = () => accountMenu.set(false);
  if (!phone) cleanup(keymap.bind("escape", close, { when: "notEditing" }));
  return (
    <View style={{ flex: 1, padding: 20, gap: 16, maxWidth: 570 }}>
      <View style={row}>
        <View style={{ flex: 1, gap: 4 }}>
          <Label title>切换账号</Label>
          <Label small>{accounts().length + " 个账号"}</Label>
        </View>
        <Button label="返回" action={close} />
      </View>
      <Scroll style={{ flexShrink: 1 }} contentStyle={{ gap: 6 }}>
        <Each of={accounts()}>
          {(item) => <AccountRow item={item} />}
        </Each>
        <If when={!accounts().length}>
          <Label small>暂无账号</Label>
        </If>
      </Scroll>
      <If when={!!current()}>
        <Label small>通话中无法切换账号</Label>
      </If>
      <View style={{ height: 1, backgroundColor: t().border, marginVertical: 2 }} />
      <Button
        label="＋ 添加账号"
        action={() => {
          accountMenu.set(false);
          addAccount.set(true);
          modal.set("导入");
        }}
      />
    </View>
  );
}

export function Sidebar() {
  return (
    <View
      style={{
        backgroundColor: t().dark ? "#151517" : "#f7f8fa",
        borderRightWidth: 1,
        borderColor: t().border,
        width: sidebarWidth(),
        flexShrink: 0,
        alignItems: "center",
        paddingVertical: 10,
        paddingHorizontal: 6,
        gap: 4,
      }}
    >
      <View
        role="button"
        focusable
        accessibilityLabel="切换账号"
        tooltip="切换账号"
        onPress={() => accountMenu.set(!accountMenu())}
        accessibilityState={{ expanded: accountMenu() }}
        style={{
          width: phone ? 54 : 72,
          height: phone ? 66 : 74,
          alignItems: "center",
          justifyContent: "center",
          gap: 3,
          borderRadius: 18,
          backgroundColor: accountMenu() ? t().selected : "transparent",
        }}
        activeStyle={{ opacity: 0.72 }}
      >
        <Avatar
          uri={state()?.avatar}
          fallback={state()?.account?.preview.account_name?.slice(0, 1) || "☎"}
          size={phone ? 38 : 44}
        />
        <Text style={{ color: t().secondary, fontSize: 11, fontWeight: "600" }}>
          {(state()?.account?.preview.extension || "未登录") + (accountMenu() ? " ⌃" : " ⌄")}
        </Text>
      </View>

      <View style={{ height: 1, width: 46, backgroundColor: t().border, marginVertical: 6 }} />
      <NavButton name="团队" icon="team" label="团队" />
      <NavButton name="按键" icon="phone" label="拨号盘" />
      <NavButton name="通话" icon="recent" label="最近" />
      <NavButton name="语音邮箱" icon="voicemail" label="语音邮箱" badge={unreadVoicemails()} />
      <If when={recordingsPermitted() || state()?.recordings_hint}>
        <NavButton name="录音" icon="recordings" label="录音" pending={!recordingsPermitted()} />
      </If>
      <View style={{ flex: 1 }} />
      <NavButton name="设置" icon="settings" label="设置" />
    </View>
  );
}

import { View, Text, Image, Scroll, signal } from "nsh";
import { Popover } from "nsh/base";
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

const sidebarWidth = () => (phone ? 74 : 104);
const selectedInk = (dark: boolean) => (dark ? "#09203a" : "#ffffff");

function NavButton(p: {
  name: Tab;
  icon: keyof typeof NAV_ICONS;
  label: string;
  badge?: number;
  pending?: boolean;
}) {
  const selected = () => tab() === p.name;
  const fg = () => (selected() ? selectedInk(t().dark) : t().secondary);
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
        width: phone ? 58 : 88,
        minHeight: phone ? 58 : 74,
        borderRadius: phone ? 14 : 18,
        alignItems: "center",
        justifyContent: "center",
        gap: 6,
        paddingVertical: 8,
        backgroundColor: selected() ? t().accent : "transparent",
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <View style={{ width: 26, height: 26, alignItems: "center", justifyContent: "center" }}>
        <Image
          src={NAV_ICONS[p.icon]}
          style={{ width: 23, height: 23, tintColor: selected() ? selectedInk(t().dark) : t().ink }}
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
          fontSize: phone ? 11 : 12,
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

function AccountDrawer() {
  return (
    <View style={{ gap: 8 }}>
      <View style={{ ...row, justifyContent: "space-between", paddingHorizontal: 4 }}>
        <Label title>账号</Label>
        <Label small>{accounts().length + " 个"}</Label>
      </View>
      <Scroll style={{ maxHeight: 360 }} contentStyle={{ gap: 4 }}>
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
        grow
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
        ...t().panel,
        width: sidebarWidth(),
        flexShrink: 0,
        alignItems: "center",
        paddingVertical: 10,
        paddingHorizontal: 6,
        gap: 4,
      }}
    >
      <Popover
        open={accountMenu()}
        onOpenChange={(e) => accountMenu.set(e.open)}
        placement="right"
        align="start"
        offset={12}
        margin={12}
        popupStyle={{ ...t().popover, width: 300, minHeight: 420, padding: 14, gap: 10 }}
        trigger={
          <View
            role="button"
            focusable
            accessibilityLabel="切换账号"
            accessibilityState={{ expanded: accountMenu() }}
            style={{
              width: phone ? 54 : 66,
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
              {state()?.account?.preview.extension || "未登录"}
            </Text>
          </View>
        }
      >
        <AccountDrawer />
      </Popover>

      <View style={{ height: 4 }} />
      <NavButton name="团队" icon="team" label="团队" />
      <NavButton name="按键" icon="phone" label="电话" />
      <NavButton name="通话" icon="recent" label="记录" />
      <NavButton name="语音邮箱" icon="voicemail" label="语音邮箱" badge={unreadVoicemails()} />
      <If when={recordingsPermitted() || state()?.recordings_hint}>
        <NavButton name="录音" icon="recordings" label="录音" pending={!recordingsPermitted()} />
      </If>
      <View style={{ flex: 1 }} />
      <NavButton name="设置" icon="settings" label="设置" />
    </View>
  );
}

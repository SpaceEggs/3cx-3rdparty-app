import { View, Scroll, Text, Image, signal } from "nsh";
import { Popover } from "nsh/base";
import {
  theme as t,
  state,
  teamContacts,
  teamGroups,
  teamQuery,
  teamGroup,
  tab,
  number,
  ready,
  current,
  dial,
} from "../state/store";
import { contactName, contactTarget } from "../state/models";
import type { ContactEntry } from "../bridge/contracts";
import { Avatar, Button, CALL_ICONS, Field, Label, row } from "./Common";

function FilterOption(p: { label: string; selected: boolean; action: () => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ selected: p.selected }}
      onPress={p.action}
      style={{
        ...row,
        minHeight: 40,
        paddingHorizontal: 12,
        borderRadius: 10,
        backgroundColor: p.selected ? t().selected : "transparent",
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Text
        style={{
          flex: 1,
          color: p.selected ? t().accent : t().ink,
          fontSize: 14,
          fontWeight: p.selected ? "600" : "normal",
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        {p.label}
      </Text>
      <If when={p.selected}>
        <Text style={{ color: t().accent, fontSize: 14, fontWeight: "600" }}>✓</Text>
      </If>
    </View>
  );
}

function GroupNames(p: { contact: ContactEntry }) {
  const names = () =>
    teamGroups()
      .filter(
        (g) =>
          p.contact.group_ids?.includes(g.id) &&
          !g.name.trim().toUpperCase().startsWith("___FAVORITES___"),
      )
      .map((g) => g.name)
      .join(" · ");
  return (
    <If
      when={p.contact.external}
      else={
        <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1, textOverflow: "ellipsis" }}>
          {p.contact.extension ? "分机 " + p.contact.extension : ""}
          {p.contact.extension && names() ? " · " : ""}
          {names()}
        </Text>
      }
    >
      <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1 }}>外部联系人</Text>
    </If>
  );
}

export function TeamPanel() {
  const open = signal(false);
  const favoriteIds = () =>
    teamGroups()
      .filter((g) => g.name.trim().toUpperCase().startsWith("___FAVORITES___"))
      .map((g) => g.id);
  const departmentGroups = () =>
    teamGroups().filter((g) => !g.name.trim().toUpperCase().startsWith("___FAVORITES___"));
  const groupLabel = () => {
    const key = teamGroup();
    if (key === "all") return "全部部门";
    if (key === "external") return "外部联系人";
    if (key === "favorites") return "收藏";
    return departmentGroups().find((g) => g.id === key)?.name || "全部部门";
  };
  const filtered = () => {
    const query = teamQuery().trim().toLowerCase();
    const group = teamGroup();
    const favorites = favoriteIds();
    return teamContacts().filter((c) => {
      if (group === "external" && !c.external) return false;
      if (group === "favorites" && !c.group_ids?.some((id) => favorites.includes(id))) return false;
      if (group !== "all" && group !== "external" && group !== "favorites") {
        if (c.external || !c.group_ids?.includes(group)) return false;
      }
      if (!query) return true;
      return [c.display_name, c.extension, c.number]
        .filter(Boolean)
        .some((value) => value!.toLowerCase().includes(query));
    });
  };
  const canDial = (c: ContactEntry) => !!contactTarget(c) && ready() && !current();
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <View style={{ gap: 2 }}>
          <Label title>团队</Label>
          <Label small>{filtered().length + " 位联系人"}</Label>
        </View>
        <Label small>
          {state()?.account?.preview.extension ? "分机 " + state()!.account!.preview.extension : ""}
        </Label>
      </View>
      <View style={{ ...row, gap: 8 }}>
        <View style={{ flex: 1 }}>
          <Field label="搜索姓名、分机或号码" value={teamQuery()} change={teamQuery.set} />
        </View>
        <Popover
          open={open()}
          onOpenChange={(e) => open.set(e.open)}
          placement="bottom"
          align="end"
          offset={6}
          margin={12}
          popupStyle={{ ...t().popover, width: 264, maxHeight: 420, padding: 8, gap: 2 }}
          trigger={
            <View
              role="button"
              focusable
              accessibilityLabel={"筛选部门 " + groupLabel()}
              accessibilityState={{ expanded: open() }}
              style={{
                ...t().capsule,
                ...row,
                height: 44,
                minWidth: 118,
                maxWidth: 170,
                paddingHorizontal: 12,
                gap: 6,
              }}
              activeStyle={{ opacity: 0.72 }}
              focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
            >
              <Text style={{ flex: 1, color: t().ink, fontSize: 13, fontWeight: "600", numberOfLines: 1, textOverflow: "ellipsis" }}>
                {groupLabel()}
              </Text>
              <Text style={{ color: t().secondary, fontSize: 12 }}>▾</Text>
            </View>
          }
        >
          <Scroll style={{ maxHeight: 404 }} contentStyle={{ gap: 2 }}>
            <FilterOption
              label="全部部门"
              selected={teamGroup() === "all"}
              action={() => {
                teamGroup.set("all");
                open.set(false);
              }}
            />
            <FilterOption
              label="收藏"
              selected={teamGroup() === "favorites"}
              action={() => {
                teamGroup.set("favorites");
                open.set(false);
              }}
            />
            <Each of={departmentGroups()}>
              {(group) => (
                <FilterOption
                  label={group().name}
                  selected={teamGroup() === group().id}
                  action={() => {
                    teamGroup.set(group().id);
                    open.set(false);
                  }}
                />
              )}
            </Each>
            <View style={{ height: 1, backgroundColor: t().border, marginVertical: 4 }} />
            <FilterOption
              label="外部联系人"
              selected={teamGroup() === "external"}
              action={() => {
                teamGroup.set("external");
                open.set(false);
              }}
            />
          </Scroll>
        </Popover>
      </View>
      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
        <Each of={filtered()}>
          {(contact) => {
            const target = () => contactTarget(contact());
            const name = () => contactName(contact());
            return (
              <View style={{ ...row, minHeight: 66, borderRadius: t().radius, paddingRight: 10, gap: 10 }}>
                <View
                  role="button"
                  focusable
                  accessibilityLabel={name()}
                  onPress={() => {
                    if (!target()) return;
                    number.set(target());
                    tab.set("按键");
                  }}
                  style={{ ...row, flex: 1, minHeight: 66, gap: 10 }}
                  activeStyle={{ opacity: 0.72 }}
                >
                  <Avatar
                    uri={
                      contact().avatar ||
                      (contact().extension
                        ? state()?.peer_avatars?.[contact().extension!]
                        : undefined) ||
                      (contact().number ? state()?.peer_avatars?.[contact().number!] : undefined)
                    }
                    fallback={name().slice(0, 1) || (contact().external ? "外" : "☎")}
                    size={40}
                    tint
                  />
                  <View style={{ flex: 1, gap: 3 }}>
                    <Text
                      style={{
                        color: t().ink,
                        fontSize: 15,
                        fontWeight: "600",
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {name()}
                    </Text>
                    <GroupNames contact={contact()} />
                  </View>
                </View>
                <View
                  role="button"
                  focusable
                  accessibilityLabel={"拨打 " + name()}
                  accessibilityState={{ disabled: !canDial(contact()) }}
                  disabled={!canDial(contact())}
                  onPress={() => {
                    if (canDial(contact())) void dial(target());
                  }}
                  style={{
                    ...t().capsule,
                    width: 48,
                    height: 44,
                    borderRadius: 22,
                    alignItems: "center",
                    justifyContent: "center",
                    opacity: canDial(contact()) ? 1 : 0.4,
                  }}
                  activeStyle={{ opacity: 0.68 }}
                >
                  <Image src={CALL_ICONS.phone} style={{ width: 18, height: 18, tintColor: t().accent }} />
                </View>
              </View>
            );
          }}
        </Each>
        <If when={!filtered().length}>
          <View style={{ alignItems: "center", gap: 10, paddingVertical: 30 }}>
            <Label small>{teamContacts().length ? "没有匹配的联系人" : "暂无联系人"}</Label>
            <If when={teamQuery() || teamGroup() !== "all"}>
              <Button
                label="清除筛选"
                action={() => {
                  teamQuery.set("");
                  teamGroup.set("all");
                }}
              />
            </If>
          </View>
        </If>
      </Scroll>
    </View>
  );
}

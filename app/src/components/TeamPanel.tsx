import { View, Scroll, Text } from "nsh";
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
import { Avatar, Button, Field, Label, row, CALL_ICONS } from "./Common";
import { Image } from "nsh";

function Chip(p: { label: string; selected: boolean; action: () => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ selected: p.selected }}
      onPress={p.action}
      style={{
        minHeight: 34,
        paddingHorizontal: 13,
        borderRadius: 17,
        justifyContent: "center",
        alignItems: "center",
        backgroundColor: p.selected ? t().accent : t().tint,
      }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Text
        style={{
          color: p.selected ? (t().dark ? "#09203a" : "#ffffff") : t().ink,
          fontSize: 13,
          fontWeight: p.selected ? "600" : "normal",
          numberOfLines: 1,
        }}
      >
        {p.label}
      </Text>
    </View>
  );
}

function GroupNames(p: { contact: ContactEntry }) {
  const names = () =>
    teamGroups()
      .filter((g) => p.contact.group_ids?.includes(g.id))
      .map((g) => g.name)
      .join(" · ");
  return (
    <If when={p.contact.external} else={<Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1, textOverflow: "ellipsis" }}>{p.contact.extension ? "分机 " + p.contact.extension : ""}{p.contact.extension && names() ? " · " : ""}{names()}</Text>}>
      <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1 }}>外部联系人</Text>
    </If>
  );
}

export function TeamPanel() {
  const filtered = () => {
    const query = teamQuery().trim().toLowerCase();
    const group = teamGroup();
    return teamContacts().filter((c) => {
      if (group === "external" && !c.external) return false;
      if (group !== "all" && group !== "external") {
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
        <View style={{ ...row, gap: 6 }}>
          <Label small>{state()?.account?.preview.extension ? "分机 " + state()!.account!.preview.extension : ""}</Label>
        </View>
      </View>
      <Field label="搜索姓名、分机或号码" value={teamQuery()} change={teamQuery.set} />
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
        <Chip label="全部" selected={teamGroup() === "all"} action={() => teamGroup.set("all")} />
        <Each of={teamGroups()}>
          {(group) => (
            <Chip
              label={group().name}
              selected={teamGroup() === group().id}
              action={() => teamGroup.set(group().id)}
            />
          )}
        </Each>
        <Chip
          label="外部联系人"
          selected={teamGroup() === "external"}
          action={() => teamGroup.set("external")}
        />
      </View>
      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
        <Each of={filtered()}>
          {(contact) => {
            const target = () => contactTarget(contact());
            const name = () => contactName(contact());
            return (
              <View
                style={{
                  ...row,
                  minHeight: 66,
                  borderRadius: t().radius,
                  paddingRight: 10,
                  gap: 10,
                }}
              >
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
                    uri={contact().avatar}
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
                    width: 52,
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

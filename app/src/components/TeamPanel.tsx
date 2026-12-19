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
import { contactInitials, contactName, contactPresence, contactTarget } from "../state/models";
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

function ContactCard(p: { contact: ContactEntry; width: number }) {
  const target = () => contactTarget(p.contact);
  const name = () => contactName(p.contact);
  const title = () => target() && name() !== target() ? name() + " " + target() : name();
  const status = () => contactPresence(p.contact);
  const canDial = () => !!target() && ready() && !current();
  const subtitle = () => status()?.title || "外部联系人";
  return (
    <View
      style={{
        width: p.width, paddingHorizontal: 10, paddingVertical: 15, gap: 8,
        alignItems: "center", borderWidth: 1, borderColor: t().border,
        borderRadius: 7, backgroundColor: t().surface,
      }}
      hoverStyle={{ backgroundColor: t().tint }}
    >
      <View
        role="button"
        focusable
        accessibilityLabel={title() + "，" + subtitle() + "，填入拨号盘"}
        tooltip={title() + " · " + subtitle()}
        onPress={() => {
          if (!target()) return;
          number.set(target());
          tab.set("按键");
        }}
        style={{ alignSelf: "stretch", alignItems: "center", gap: 6 }}
        activeStyle={{ opacity: 0.72 }}
        focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
      >
        <View>
          <Avatar
            uri={p.contact.avatar || state()?.peer_avatars?.[p.contact.extension || target()]}
            fallback={contactInitials(name())}
            size={48}
            neutral
          />
          <If when={status()}>
            <View style={{
              position: "absolute", bottom: -1, right: -1, width: 13, height: 13,
              borderWidth: 2, borderColor: t().surface, borderRadius: 7,
              backgroundColor: status()?.color,
            }} />
          </If>
        </View>
        <Text style={{
          width: "100%", textAlign: "center", color: t().ink, fontSize: 14,
          fontWeight: "600", numberOfLines: 1, textOverflow: "ellipsis",
        }}>{title()}</Text>
        <Text style={{
          width: "100%", textAlign: "center", color: t().secondary, fontSize: 12,
          numberOfLines: 1, textOverflow: "ellipsis",
        }}>{subtitle()}</Text>
      </View>
      <View
        role="button"
        focusable
        accessibilityLabel={"拨打 " + title()}
        accessibilityState={{ disabled: !canDial() }}
        disabled={!canDial()}
        onPress={() => { if (canDial()) void dial(target()); }}
        style={{
          width: 38, height: 32, borderWidth: 1, borderColor: t().border, borderRadius: 6,
          alignItems: "center", justifyContent: "center", opacity: canDial() ? 1 : 0.4,
        }}
        hoverStyle={{ backgroundColor: t().selected }}
        activeStyle={{ opacity: 0.68 }}
        focusVisibleStyle={{ borderColor: t().accent }}
      >
        <Image src={CALL_ICONS.phone} style={{ width: 16, height: 16, tintColor: t().ink }} />
      </View>
    </View>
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
  const gridWidth = signal(0);
  const gap = 14;
  const cardWidth = () => {
    const columns = Math.max(1, Math.floor((gridWidth() + gap) / (180 + gap)));
    return Math.floor((gridWidth() + gap) / columns) - gap;
  };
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
      <View style={{ height: 1, backgroundColor: t().border }} />
      <Scroll style={{ flex: 1 }}>
        <View
          onLayout={(e) => gridWidth.set(e.bounds.size.width)}
          style={{ alignSelf: "stretch", minHeight: 1, flexDirection: "row", flexWrap: "wrap", gap }}
        >
          <If when={gridWidth() > 0}>
            <Each of={filtered()}>
              {(contact) => <ContactCard contact={contact()} width={cardWidth()} />}
            </Each>
          </If>
        </View>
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

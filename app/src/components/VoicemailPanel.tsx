import { MediaPlayer } from "./MediaPlayer";
import { View, Scroll, Text, Image, computed, signal, windowSize } from "nsh";
import {
  theme as t, voicemails, unreadVoicemails, voicemailOpen, send, phone,
  teamContacts, state, ready, dial,
} from "../state/store";
import {
  contactInitials, contactPresence, duration, sanitizeDial, voicemailName,
} from "../state/models";
import type { ContactEntry, VoicemailItem } from "../bridge/contracts";
import { Avatar, Button, CALL_ICONS, Field, Label, NAV_ICONS, row } from "./Common";

function receivedAt(seconds: number) {
  const d = new Date(seconds * 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}/${two(d.getMonth() + 1)}/${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

function message(v: VoicemailItem, contact?: ContactEntry) {
  const number = v.from_number.trim();
  const name = v.from_name?.trim() || contact?.display_name.trim() || voicemailName(v);
  return {
    v, number, name,
    title: number && name !== number ? name + " " + number : name,
    avatar: contact?.avatar || state()?.peer_avatars?.[number],
    status: contact && contactPresence(contact),
    target: sanitizeDial(number),
  };
}
type Message = ReturnType<typeof message>;

function CallerAvatar(p: { item: Message; size: number }) {
  return (
    <View>
      <Avatar uri={p.item.avatar} fallback={contactInitials(p.item.name)} size={p.size} neutral />
      <If when={p.item.status}>
        <View style={{
          position: "absolute", bottom: -1, right: -1, width: 13, height: 13,
          borderRadius: 7, borderWidth: 2, borderColor: t().surface,
          backgroundColor: p.item.status?.color,
        }} />
      </If>
    </View>
  );
}

function Callback(p: { item: Message; compact?: boolean }) {
  const enabled = () => !!p.item.target && ready();
  return (
    <View
      role="button"
      focusable={enabled()}
      accessibilityLabel={"回拨 " + p.item.title}
      accessibilityState={{ disabled: !enabled() }}
      disabled={!enabled()}
      onPress={() => { if (enabled()) void dial(p.item.number); }}
      style={{
        ...row, justifyContent: "center", height: 38, width: p.compact ? 36 : 98,
        borderRadius: 7, borderWidth: p.compact ? 0 : 1, borderColor: t().border,
        opacity: enabled() ? 1 : 0.4,
      }}
      hoverStyle={{ backgroundColor: t().tint }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
      activeStyle={{ opacity: 0.65 }}
    >
      <Image src={CALL_ICONS.phone} style={{ width: 16, height: 16, tintColor: t().ink }} />
      <If when={!p.compact}>
        <Text style={{ color: t().ink, fontSize: 14 }}>回拨</Text>
      </If>
    </View>
  );
}

function MessageRow(p: { item: Message }) {
  const v = () => p.item.v;
  const selected = () => voicemailOpen() === v().id;
  return (
    <View style={{
      ...row, gap: 4, paddingHorizontal: 8, borderRadius: 8,
      backgroundColor: selected() ? t().selected : "transparent",
    }}>
      <View
        role="button"
        focusable
        accessibilityLabel={[p.item.title, v().unread ? "未读" : "已读", receivedAt(v().received_at_utc)].join(" ")}
        accessibilityState={{ selected: selected() }}
        onPress={() => {
          voicemailOpen.set(v().id);
          if (v().unread) void send({ type: "markVoicemailRead", voicemail_id: v().id });
        }}
        style={{ ...row, flex: 1, minHeight: 68, borderRadius: 8 }}
        activeStyle={{ opacity: 0.72 }}
        focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
      >
        <CallerAvatar item={p.item} size={40} />
        <View style={{ flex: 1, gap: 5 }}>
          <View style={{ ...row, gap: 6 }}>
            <Text style={{
              flexShrink: 1, color: t().ink, fontSize: 14, fontWeight: "600",
              numberOfLines: 1, textOverflow: "ellipsis",
            }}>{p.item.title}</Text>
            <If when={v().unread}>
              <View style={{ backgroundColor: "#0079bc", borderRadius: 4, paddingHorizontal: 4, paddingVertical: 2 }}>
                <Text style={{ color: "#ffffff", fontSize: 11 }}>未读</Text>
              </View>
            </If>
          </View>
          <View style={{ ...row, gap: 5 }}>
            <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1 }}>
              {receivedAt(v().received_at_utc) + " · " + duration(v().duration_sec)}
            </Text>
            <If when={v().transcript?.trim()}>
              <Image src={NAV_ICONS.doc} style={{ width: 13, height: 13, tintColor: t().secondary }} />
            </If>
          </View>
        </View>
      </View>
      <If when={p.item.target}><Callback item={p.item} compact /></If>
    </View>
  );
}

function MessageDetail(p: { item: Message; narrow: boolean }) {
  return (
    <Scroll style={{ flex: 1 }} contentStyle={{ padding: 18, gap: 18 }}>
      <View style={{ ...row, alignItems: "flex-start" }}>
        <CallerAvatar item={p.item} size={48} />
        <View style={{ flex: 1, gap: 4 }}>
          <Text style={{ color: t().ink, fontSize: 18, fontWeight: "600" }}>{p.item.name}</Text>
          <If when={p.item.number && (p.item.status || p.item.name !== p.item.number)}>
            <Label small>{(p.item.status ? "分机 " : "") + p.item.number}</Label>
          </If>
          <If when={p.item.status}>
            <Label small>{p.item.status?.title}</Label>
          </If>
        </View>
        <Button label={p.narrow ? "返回" : "关闭"} action={() => voicemailOpen.set("")} />
      </View>
      <If when={p.item.target}><Callback item={p.item} /></If>
      <View style={{ height: 1, backgroundColor: t().border }} />
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Text style={{ fontSize: 16, fontWeight: "600", color: t().ink }}>语音留言</Text>
        <Label small>{receivedAt(p.item.v.received_at_utc)}</Label>
      </View>
      <MediaPlayer item={p.item.v.id} seconds={p.item.v.duration_sec} />
      <View style={{ gap: 8 }}>
        <Label>语音转写</Label>
        <View style={{ padding: 14, minHeight: 80, borderRadius: 8, backgroundColor: t().tint }}>
          <Text style={{ color: t().ink, fontSize: 14, lineHeight: 21 }}>
            {p.item.v.transcript?.trim() || "暂无转写内容"}
          </Text>
        </View>
      </View>
    </Scroll>
  );
}

export function VoicemailPanel() {
  const query = signal("");
  const unreadOnly = signal(false);
  const split = () => !phone && windowSize().width >= 900;
  const messages = computed(() => {
    const contacts = new Map<string, ContactEntry>();
    for (const c of teamContacts()) {
      if (c.number?.trim()) contacts.set(c.number.trim(), c);
      if (c.extension?.trim()) contacts.set(c.extension.trim(), c);
    }
    return [...voicemails()]
      .sort((a, b) => b.received_at_utc - a.received_at_utc)
      .map((v) => message(v, contacts.get(v.from_number.trim())));
  });
  const selected = computed(() => messages().find((m) => m.v.id === voicemailOpen()));
  const items = computed(() => {
    const q = query().trim().toLowerCase();
    // Keep an opened message visible when its read receipt arrives.
    return messages().filter((m) =>
      (!unreadOnly() || m.v.unread || m.v.id === voicemailOpen()) &&
      (!q || [m.title, m.v.from_name, m.v.transcript].some((s) => s?.toLowerCase().includes(q)))
    );
  });
  function filter(text: string, unread: boolean) {
    voicemailOpen.set("");
    query.set(text);
    unreadOnly.set(unread);
  }
  return (
    <View style={{ ...t().panel, flex: 1, overflow: "hidden" }}>
      <View style={{ padding: 16, gap: 10, borderBottomWidth: 1, borderColor: t().border }}>
        <View style={{ ...row, justifyContent: "space-between" }}>
          <Text style={{ color: t().ink, fontSize: 24, fontWeight: "bold" }}>语音邮箱</Text>
          <Label small>{voicemails().length + " 条留言"}</Label>
        </View>
        <View style={{ ...row, gap: 8 }}>
          <View style={{ flex: 1 }}>
            <Field label="搜索姓名、号码或转写" value={query()} change={(text) => filter(text, unreadOnly())} />
          </View>
          <Button label="全部" selected={!unreadOnly()} action={() => filter(query(), false)} />
          <Button label={"未读 " + unreadVoicemails()} selected={unreadOnly()} action={() => filter(query(), true)} />
        </View>
      </View>
      <View style={{ flex: 1, flexDirection: "row" }}>
        <If when={split() || !selected()}>
          <View style={split() ? { width: "40%", minWidth: 310, borderRightWidth: 1, borderColor: t().border } : { flex: 1 }}>
            <Scroll style={{ flex: 1 }} contentStyle={{ padding: 8, gap: 2 }}>
              <Each of={items()}>{(item) => <MessageRow item={item()} />}</Each>
              <If when={!items().length}>
                <View style={{ alignItems: "center", paddingVertical: 30 }}>
                  <Label small>{query().trim() ? "没有匹配的留言" : unreadOnly() ? "没有未读留言" : "暂无语音留言"}</Label>
                </View>
              </If>
            </Scroll>
          </View>
        </If>
        <If when={selected()} else={
          <If when={split() && items().length > 0}>
            <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 12 }}>
              <Image src={NAV_ICONS.voicemail} style={{ width: 36, height: 36, tintColor: t().secondary }} />
              <Label small>选择一条留言查看详情</Label>
            </View>
          </If>
        }>
          {(item) => <MessageDetail item={item()} narrow={!split()} />}
        </If>
      </View>
    </View>
  );
}

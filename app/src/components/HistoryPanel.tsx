import { View, Scroll, Text, Image, windowSize } from "nsh";
import {
  history,
  query,
  missed,
  filter,
  loadHistory,
  cursor,
  loading,
  detail,
  tab,
  dial,
  ready,
  state,
  theme as t,
  teamContacts,
  teamGroups,
  qualityReports,
  current,
  phone,
} from "../state/store";
import {
  historyRow,
  resultName,
  direction,
  duration,
  dateTime,
  contactName,
  contactMatch,
  qualityForRow,
} from "../state/models";
import type { CallHistoryItem, QualityReport } from "../bridge/contracts";
import { Avatar, Button, CALL_ICONS, Field, Label, NAV_ICONS, row } from "./Common";

const two = (n: number) => String(n).padStart(2, "0");
const clockTime = (utcSeconds: number) => {
  const d = new Date(utcSeconds * 1000);
  return two(d.getHours()) + ":" + two(d.getMinutes());
};
const sameRow = (a: CallHistoryItem | null | undefined, b: CallHistoryItem) =>
  !!a &&
  a.started_at_utc === b.started_at_utc &&
  a.peer_number === b.peer_number &&
  a.direction === b.direction &&
  a.result === b.result &&
  a.server_id === b.server_id &&
  a.call_id === b.call_id;

const weekday = ["星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六"];
function dayLabel(utcSeconds: number, now = new Date()) {
  const date = new Date(utcSeconds * 1000);
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const day = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
  const diff = Math.round((today - day) / 86400000);
  if (diff === 0) return "今天";
  if (diff === 1) return "昨天";
  if (diff > 1 && diff < 7) return weekday[date.getDay()];
  const md = two(date.getMonth() + 1) + "/" + two(date.getDate());
  return date.getFullYear() === now.getFullYear() ? md : date.getFullYear() + "/" + md;
}
function groupHistory(items: CallHistoryItem[], now = new Date()) {
  const sorted = [...items].sort((a, b) => b.started_at_utc - a.started_at_utc);
  const sections: { label: string; items: CallHistoryItem[] }[] = [];
  const seen = new Map<string, { label: string; items: CallHistoryItem[] }>();
  for (const item of sorted) {
    const label = dayLabel(item.started_at_utc, now);
    const key = label + "|" + (label === "今天" || label === "昨天" || label.startsWith("星期") ? "" : label);
    let section = seen.get(key);
    if (!section) {
      section = { label, items: [] };
      seen.set(key, section);
      sections.push(section);
    }
    section.items.push(item);
  }
  return sections;
}

function resultLabel(item: CallHistoryItem) {
  if (item.result === "Answered") {
    return item.duration_sec > 0 ? "接通 " + duration(item.duration_sec) : "已接通";
  }
  if (item.result === "NoAnswer") {
    return item.direction === "Outgoing" ? "呼出未接" : "未接来电";
  }
  if (item.result === "Missed") return "未接来电";
  return resultName[item.result] || direction(item);
}
function historyEntryLabel(item: CallHistoryItem) {
  if (item.result === "Answered") {
    return (item.direction === "Incoming" ? "呼入通话" : "呼出通话") +
      (item.duration_sec > 0 ? "  " + duration(item.duration_sec) : "");
  }
  if (item.result === "Missed" || item.result === "NoAnswer") {
    return item.direction === "Outgoing" ? "呼出未接" : "未接来电";
  }
  return resultLabel(item);
}

const metric = (value: number | null | undefined, digits: number, suffix = "") =>
  value === null || value === undefined ? "—" : value.toFixed(digits) + suffix;

function InfoLine(p: { name: string; value: string }) {
  return (
    <View style={{ ...row, justifyContent: "space-between", minHeight: 32, gap: 12 }}>
      <Label small>{p.name}</Label>
      <Text
        style={{
          color: t().ink,
          fontSize: 14,
          numberOfLines: 1,
          textOverflow: "ellipsis",
          textAlign: "right",
          flexShrink: 1,
        }}
      >
        {p.value}
      </Text>
    </View>
  );
}

function QualityCard(p: { report: QualityReport }) {
  const r = () => p.report;
  const grade = () => r().grade?.trim() || "";
  return (
    <View style={{ backgroundColor: t().tint, borderRadius: t().radius, padding: 14, gap: 4 }}>
      <View style={{ ...row, justifyContent: "space-between", marginBottom: 4 }}>
        <Label>质量报告</Label>
        <If when={!!grade()}>
          <View style={{ paddingHorizontal: 10, paddingVertical: 3, borderRadius: 12, backgroundColor: t().selected }}>
            <Text style={{ color: t().accent, fontSize: 12, fontWeight: "600" }}>{grade()}</Text>
          </View>
        </If>
      </View>
      <InfoLine name="MOS" value={metric(r().mos, 1)} />
      <InfoLine name="抖动" value={metric(r().jitter_ms, 1, " ms")} />
      <InfoLine name="丢包率" value={metric(r().packet_loss_pct, 1, "%")} />
      <InfoLine name="网络延迟" value={metric(r().latency_ms, 0, " ms")} />
      <If when={!!r().codec}>
        <InfoLine name="编解码" value={r().codec || "—"} />
      </If>
    </View>
  );
}

function CircleIconButton(p: {
  icon: string;
  label: string;
  disabled?: boolean;
  action: () => void;
}) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        width: 36,
        height: 36,
        borderRadius: 18,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: t().tint,
        opacity: p.disabled ? 0.38 : 1,
      }}
      activeStyle={{ opacity: 0.62 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={p.icon} style={{ width: 17, height: 17, tintColor: t().accent }} />
    </View>
  );
}

function CallActionButton(p: { label: string; disabled?: boolean; action: () => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        ...row,
        height: 44,
        paddingHorizontal: 16,
        gap: 8,
        borderRadius: 10,
        borderWidth: 1,
        borderColor: t().border,
        backgroundColor: t().surface,
        opacity: p.disabled ? 0.45 : 1,
      }}
      activeStyle={{ opacity: 0.68 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={CALL_ICONS.phone} style={{ width: 17, height: 17, tintColor: t().accent }} />
      <Text style={{ color: t().ink, fontSize: 14, fontWeight: "600" }}>{p.label}</Text>
    </View>
  );
}

function CallList(p: { narrow?: boolean; overview?: boolean }) {
  const viewDetail = (item: CallHistoryItem) => {
    detail.set(item);
    if (p.overview) tab.set("通话");
  };
  return (
    <Scroll
      style={{ flex: 1 }}
      contentStyle={{ paddingVertical: 6 }}
      onScroll={(e) => {
        if (cursor() && !loading() && e.offset.y + e.size.height >= e.contentSize.height - 100)
          void loadHistory(true);
      }}
    >
      <Each of={history()}>
        {(item) => {
          const h = () => historyRow(item(), undefined, state()?.peer_names);
          const active = () => sameRow(detail(), item());
          const number = () => (item().anonymous ? "" : item().peer_number);
          const canCall = () => ready() && !current() && !!number();
          return (
            <View
              style={{
                ...row,
                minHeight: 72,
                borderBottomWidth: 1, borderColor: t().border,
                paddingHorizontal: 12,
                paddingVertical: 8,
                gap: 10,
                backgroundColor: active() ? t().selected : "transparent",
              }}
            >
              <View
                role="button"
                focusable
                accessibilityLabel={[h().title, resultLabel(item()), h().time].join(" ")}
                accessibilityState={{ selected: active() }}
                onPress={() => viewDetail(item())}
                style={{ ...row, flex: 1, gap: 10, minHeight: 58 }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Avatar
                  uri={item().anonymous ? null : state()?.peer_avatars?.[item().peer_number]}
                  fallback={
                    (h().title || "").slice(0, 1) ||
                    (item().direction === "Incoming" ? "↙" : "↗")
                  }
                  size={42}
                  tint
                />
                <View style={{ flex: 1, gap: 4 }}>
                  <View style={{ ...row, gap: 6 }}>
                    <Text
                      style={{
                        color: item().result === "Missed" ? t().danger : t().ink,
                        fontSize: 15,
                        fontWeight: "600",
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                        flexShrink: 1,
                      }}
                    >
                      {h().title}
                    </Text>
                    <If when={!!number() && number() !== h().title}>
                      <Text style={{ color: t().secondary, fontSize: 12 }}>{number()}</Text>
                    </If>
                  </View>
                  <Text
                    style={{
                      color:
                        item().result === "Missed" || item().result === "NoAnswer"
                          ? t().danger
                          : t().secondary,
                      fontSize: 12,
                      numberOfLines: 1,
                    }}
                  >
                    {h().time + " · " + resultLabel(item())}
                  </Text>
                </View>
              </View>
              <CircleIconButton
                icon={CALL_ICONS.phone}
                label={"拨打 " + h().title}
                disabled={!canCall()}
                action={() => canCall() && void dial(number())}
              />
              <View
                role="button"
                focusable
                accessibilityLabel="查看详情"
                onPress={() => viewDetail(item())}
                style={{ width: 28, height: 36, alignItems: "center", justifyContent: "center" }}
                activeStyle={{ opacity: 0.62 }}
              >
                <Text style={{ color: t().secondary, fontSize: 20, fontWeight: "600" }}>⋯</Text>
              </View>
            </View>
          );
        }}
      </Each>
      <If when={!loading() && !history().length}>
        <View style={{ alignItems: "center", gap: 10, paddingVertical: 28 }}>
          <Label small>暂无通话记录</Label>
          <Button label="前往拨号" action={() => tab.set("按键")} />
        </View>
      </If>
      <If when={loading()}>
        <View style={{ alignItems: "center", paddingVertical: 14 }}>
          <Label small>加载中…</Label>
        </View>
      </If>
      <If when={!!cursor()}>
        <View style={{ alignItems: "center", paddingVertical: 10 }}>
          <Button label="加载更多" disabled={loading()} action={() => loadHistory(true)} />
        </View>
      </If>
    </Scroll>
  );
}

function DetailPane(p: { item: CallHistoryItem; narrow?: boolean }) {
  const h = () => p.item;
  const rowModel = () => historyRow(h(), undefined, state()?.peer_names);
  const contact = () =>
    h().anonymous ? undefined : teamContacts().find((c) => contactMatch(c, h().peer_number));
  const groups = () =>
    teamGroups()
      .filter((g) => contact()?.group_ids?.includes(g.id))
      .map((g) => g.name)
      .join(" · ");
  const report = () => qualityForRow(h(), qualityReports());
  const displayName = () => (contact() ? contactName(contact()!) : rowModel().title);
  const canRedial = () => ready() && !current() && rowModel().redial;
  const contactRows = () => {
    if (h().anonymous) return [h()];
    const matched = history().filter(
      (x) => !x.anonymous && x.peer_number === h().peer_number,
    );
    if (!matched.some((x) => sameRow(x, h()))) matched.push(h());
    return matched;
  };
  const sections = () => groupHistory(contactRows());
  return (
    <Scroll style={{ flex: 1 }} contentStyle={{ padding: 18, gap: 14, paddingBottom: 24 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <If when={!!p.narrow} else={<View />}>
          <Button label="‹ 返回" action={() => detail.set(null)} />
        </If>
        <View
          role="button"
          focusable
          accessibilityLabel="关闭详情"
          onPress={() => detail.set(null)}
          style={{ width: 32, height: 32, borderRadius: 16, alignItems: "center", justifyContent: "center" }}
          activeStyle={{ opacity: 0.62 }}
        >
          <Text style={{ color: t().secondary, fontSize: 18 }}>✕</Text>
        </View>
      </View>
      <View style={{ ...row, alignItems: "flex-start", gap: 14 }}>
        <Avatar
          uri={
            contact()?.avatar ||
            (h().anonymous ? null : state()?.peer_avatars?.[h().peer_number])
          }
          fallback={displayName().slice(0, 1) || "☎"}
          size={64}
        />
        <View style={{ flex: 1, gap: 4 }}>
          <Text
            style={{
              color: t().ink,
              fontSize: 20,
              fontWeight: "bold",
              numberOfLines: 2,
            }}
          >
            {displayName()}
          </Text>
          <If when={!h().anonymous && !!h().peer_number}>
            <Text style={{ color: t().secondary, fontSize: 13 }}>
              {contact()?.extension ? "分机 " + contact()!.extension : "号码 " + h().peer_number}
            </Text>
          </If>
          <If when={!!contact()}>
            <View style={{ ...row, gap: 8, marginTop: 2 }}>
              <View style={{ paddingHorizontal: 8, paddingVertical: 2, borderRadius: 6, backgroundColor: t().tint }}>
                <Text style={{ color: t().secondary, fontSize: 11, fontWeight: "600" }}>
                  {contact()?.external ? "外部联系人" : "内部联系人"}
                </Text>
              </View>
              <If when={!!groups()}>
                <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1, textOverflow: "ellipsis" }}>
                  {groups()}
                </Text>
              </If>
            </View>
          </If>
        </View>
      </View>
      <View style={{ ...row, gap: 10 }}>
        <CallActionButton
          label="拨打"
          disabled={!canRedial()}
          action={() => {
            if (canRedial()) void dial(h().peer_number);
          }}
        />
      </View>
      <If when={!!report()}>
        <QualityCard report={report()!} />
      </If>
      <View style={{ height: 1, backgroundColor: t().border, marginVertical: 2 }} />
      <View style={{ gap: 10 }}>
        <View style={{ ...row, gap: 8 }}>
          <Image src={NAV_ICONS.recent} style={{ width: 18, height: 18, tintColor: t().ink }} />
          <Text style={{ color: t().ink, fontSize: 16, fontWeight: "600" }}>通话记录</Text>
        </View>
        <Each of={sections()}>
          {(section) => (
            <View style={{ gap: 6 }}>
              <Text style={{ color: t().secondary, fontSize: 12, fontWeight: "600" }}>
                {section().label}
              </Text>
              <View
                style={{
                  borderWidth: 1,
                  borderColor: t().border,
                  borderRadius: 10,
                  overflow: "hidden",
                  backgroundColor: t().surface,
                }}
              >
                <Each of={section().items}>
                  {(entry) => {
                    const item = entry();
                    const active = sameRow(item, h());
                    return (
                      <View
                        style={{
                          ...row,
                          minHeight: 44,
                          paddingHorizontal: 12,
                          gap: 10,
                          borderBottomWidth: 1,
                          borderColor: t().border,
                          backgroundColor: active ? t().selected : "transparent",
                        }}
                      >
                        <Image
                          src={CALL_ICONS.phone}
                          style={{
                            width: 16,
                            height: 16,
                            tintColor:
                              item.result === "Missed" || item.result === "NoAnswer"
                                ? t().danger
                                : t().accent,
                          }}
                        />
                        <Text style={{ flex: 1, color: t().ink, fontSize: 14, numberOfLines: 1 }}>
                          {historyEntryLabel(item)}
                        </Text>
                        <Text style={{ color: t().secondary, fontSize: 12 }}>
                          {clockTime(item.started_at_utc)}
                        </Text>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </View>
          )}
        </Each>
      </View>
    </Scroll>
  );
}

function DetailPlaceholder() {
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 8, padding: 24 }}>
      <Label small>选择一条通话查看联系人详情</Label>
    </View>
  );
}

export function RecentCalls() {
  return (
    <View style={{ width: "40%", minWidth: 306, maxWidth: 470, borderRightWidth: 1, borderColor: t().border }}>
      <View style={{ padding: 16, gap: 12 }}>
        <View style={{ ...row, justifyContent: "space-between" }}>
          <Label title>最近通话</Label>
          <View role="button" focusable accessibilityLabel="刷新" disabled={loading()}
            onPress={() => loadHistory()} activeStyle={{ opacity: 0.6 }}
            style={{ width: 36, height: 36, alignItems: "center", justifyContent: "center" }}>
            <Image src={CALL_ICONS.refresh} style={{ width: 20, height: 20, tintColor: t().accent }} />
          </View>
        </View>
        <View style={{ ...row, gap: 0, borderRadius: 10, padding: 3, backgroundColor: t().tint }}>
          <Each of={[false, true]}>
            {(onlyMissed) => {
              const active = () => missed() === onlyMissed();
              const title = () => onlyMissed() ? "未接 " + (state()?.missed_count || "") : "全部";
              return (
                <View role="button" focusable accessibilityLabel={title()}
                  accessibilityState={{ selected: active() }}
                  onPress={() => filter(query(), onlyMissed())}
                  style={{ flex: 1, height: 34, borderRadius: 8,
                    alignItems: "center", justifyContent: "center",
                    backgroundColor: active() ? t().surface : "transparent" }}>
                  <Text style={{ color: active() ? t().accent : t().secondary, fontSize: 14, fontWeight: "600" }}>
                    {title()}
                  </Text>
                </View>
              );
            }}
          </Each>
        </View>
        <Field label="搜索姓名或号码" value={query()} change={(text) => filter(text, missed())} />
      </View>
      <CallList overview />
    </View>
  );
}

export function HistoryPanel() {
  const wideCalls = () => !phone && windowSize().width >= 900;
  return (
    <View style={{ ...t().panel, flex: 1, overflow: "hidden" }}>
      <View style={{ padding: 16, gap: 10, borderBottomWidth: 1, borderColor: t().border }}>
        <Text style={{ color: t().ink, fontSize: 24, fontWeight: "bold" }}>通话</Text>
        <View style={{ ...row, gap: 8 }}>
          <View style={{ flex: 1 }}>
            <Field label="搜索..." value={query()} change={(text) => filter(text, missed())} />
          </View>
          <Button label="全部" selected={!missed()} action={() => filter(query(), false)} />
          <Button
            label={"未接" + (state()?.missed_count ? " " + state()!.missed_count : "")}
            selected={missed()}
            action={() => filter(query(), true)}
          />
        </View>
        <If when={!!state()?.account && state()?.account?.capabilities.history !== "Verified"}>
          <Label small>
            {state()?.account?.capabilities.history === "Pending" ? "记录同步待验证" : "同步不可用"}
          </Label>
        </If>
      </View>
      <If when={wideCalls()} else={
        <If when={detail()} else={<CallList narrow />}>
          {(item) => <DetailPane item={item()} narrow />}
        </If>
      }>
        <View style={{ flex: 1, flexDirection: "row" }}>
          <View
            style={{
              width: 360,
              flexShrink: 0,
              borderRightWidth: 1,
              borderColor: t().border,
            }}
          >
            <CallList />
          </View>
          <View style={{ flex: 1 }}>
            <If when={detail()} else={<DetailPlaceholder />}>
              {(item) => <DetailPane item={item()} />}
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

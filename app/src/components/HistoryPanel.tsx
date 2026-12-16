import { View, Scroll, Text } from "nsh";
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
import { Avatar, Button, Field, Label, row } from "./Common";

function InfoLine(p: { name: string; value: string }) {
  return (
    <View style={{ ...row, justifyContent: "space-between", minHeight: 36, gap: 12 }}>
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

const metric = (value: number | null | undefined, digits: number, suffix = "") =>
  value === null || value === undefined ? "—" : value.toFixed(digits) + suffix;

function QualityCard(p: { report: QualityReport }) {
  const r = () => p.report;
  const grade = () => r().grade?.trim() || "";
  return (
    <View style={{ backgroundColor: t().tint, borderRadius: t().radius, padding: 16, gap: 8 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label>质量报告</Label>
        <If when={!!grade()}>
          <View
            style={{
              paddingHorizontal: 10,
              paddingVertical: 4,
              borderRadius: 12,
              backgroundColor: t().selected,
            }}
          >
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

function DetailPage(p: { item: CallHistoryItem }) {
  const h = () => p.item;
  const rowModel = () => historyRow(h(), undefined, state()?.peer_names);
  const contact = () =>
    teamContacts().find((c) => contactMatch(c, h().peer_number)) || null;
  const groups = () =>
    teamGroups()
      .filter((g) => contact()?.group_ids?.includes(g.id))
      .map((g) => g.name)
      .join(" · ");
  const report = () => qualityForRow(h(), qualityReports());
  const displayName = () => contact() ? contactName(contact()!) : rowModel().title;
  const canRedial = () => ready() && !current() && rowModel().redial;
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Button label="‹ 返回列表" action={() => detail.set(null)} />
        <Label title>通话详情</Label>
      </View>
      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 14, paddingBottom: 12 }}>
        <View style={{ alignItems: "center", gap: 8, paddingVertical: 8 }}>
          <Avatar
            uri={
              contact()?.avatar ||
              (h().peer_number ? state()?.peer_avatars?.[h().peer_number] : undefined)
            }
            fallback={displayName().slice(0, 1) || "☎"}
            size={64}
          />
          <Text
            style={{
              color: t().ink,
              fontSize: 20,
              fontWeight: "bold",
              numberOfLines: 2,
              textAlign: "center",
            }}
          >
            {displayName()}
          </Text>
          <If when={!h().anonymous && !!h().peer_number}>
            <Text style={{ color: t().secondary, fontSize: 14 }}>{h().peer_number}</Text>
          </If>
          <If when={!!contact()}>
            <Text style={{ color: t().secondary, fontSize: 12 }}>
              {(contact()?.extension ? "分机 " + contact()!.extension : "") +
                (contact()?.extension && groups() ? " · " : "") +
                groups()}
            </Text>
          </If>
        </View>
        <View style={{ flexDirection: "row", gap: 10, justifyContent: "center" }}>
          <Button
            label="回拨"
            tone="positive"
            disabled={!canRedial()}
            action={() => canRedial() && void dial(h().peer_number)}
          />
        </View>
        <View style={{ backgroundColor: t().tint, borderRadius: t().radius, padding: 14, gap: 2 }}>
          <Label>通话信息</Label>
          <InfoLine name="方向" value={direction(h())} />
          <InfoLine name="结果" value={resultName[h().result]} />
          <InfoLine name="时长" value={duration(h().duration_sec)} />
          <InfoLine name="时间" value={dateTime(h().started_at_utc)} />
          <If when={!!h().peer_name && !h().anonymous}>
            <InfoLine name="联系人名称" value={h().peer_name!} />
          </If>
        </View>
        <If when={!!report()}>
          <QualityCard report={report()!} />
        </If>
      </Scroll>
    </View>
  );
}

export function HistoryPanel() {
  return (
    <If when={detail()} else={<HistoryList />}>
      {(item) => <DetailPage item={item()} />}
    </If>
  );
}

function HistoryList() {
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>最近</Label>
        <Button label="刷新" disabled={loading()} action={() => loadHistory()} />
      </View>
      <View style={row}>
        <Button grow label="全部" selected={!missed()} action={() => filter(query(), false)} />
        <Button
          grow
          label={"未接 " + (state()?.missed_count || "")}
          selected={missed()}
          action={() => filter(query(), true)}
        />
      </View>
      <Field label="搜索姓名或号码" value={query()} change={(text) => filter(text, missed())} />
      <If when={state()?.account?.capabilities.history !== "Verified"}>
        <Label small>
          {state()?.account?.capabilities.history === "Pending" ? "记录同步待验证" : "同步不可用"}
        </Label>
      </If>
      <Scroll
        style={{ flex: 1 }}
        contentStyle={{ gap: 4 }}
        onScroll={(e) => {
          if (cursor() && !loading() && e.offset.y + e.size.height >= e.contentSize.height - 100)
            void loadHistory(true);
        }}
      >
        <Each of={history()}>
          {(item) => {
            const h = () => historyRow(item(), undefined, state()?.peer_names),
              active = () => detail() === item(),
              displayName = () =>
                item().peer_name?.trim() ||
                (!item().anonymous ? state()?.peer_names?.[item().peer_number]?.trim() : "") ||
                "";
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={[h().title, h().subtitle, h().time].join(" ")}
                accessibilityState={{ selected: active() }}
                onPress={() => detail.set(item())}
                style={{
                  ...row,
                  borderRadius: t().radius,
                  minHeight: 68,
                  paddingRight: 12,
                  backgroundColor: active() ? t().selected : "transparent",
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <View
                  style={{
                    width: 3,
                    height: 30,
                    borderRadius: 2,
                    backgroundColor: t().windows && active() ? t().accent : "transparent",
                  }}
                />
                <Avatar
                  uri={item().anonymous ? null : state()?.peer_avatars?.[item().peer_number]}
                  fallback={
                    displayName().slice(0, 1) ||
                    (item().direction === "Incoming" ? "↙" : "↗")
                  }
                  size={38}
                  tint
                />
                <View style={{ flex: 1, gap: 4 }}>
                  <Label danger={item().result === "Missed"}>{h().title}</Label>
                  <Label small>{h().subtitle}</Label>
                </View>
                <Label small>{h().time}</Label>
              </View>
            );
          }}
        </Each>
        <If when={!loading() && !history().length}>
          <View style={{ alignItems: "center", gap: 10, paddingVertical: 24 }}>
            <Label small>暂无通话记录</Label>
            <Button label="前往按键" action={() => tab.set("按键")} />
          </View>
        </If>
        <If when={cursor()}>
          <Button label="加载更多" disabled={loading()} action={() => loadHistory(true)} />
        </If>
      </Scroll>
    </View>
  );
}

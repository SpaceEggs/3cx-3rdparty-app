import { View, Scroll, Text, Image } from "nsh";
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
} from "../state/store";
import { historyRow, resultName, direction, duration } from "../state/models";
import { Avatar, Button, CALL_ICONS, Field, Label, row } from "./Common";
export function HistoryPanel(p: { separate: boolean }) {
  return (
    <View style={{ ...t().panel, flex: 1, padding: 20, gap: 14 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>最近通话</Label>
        <View
          role="button"
          accessibilityLabel="刷新"
          accessibilityState={{ disabled: loading() }}
          disabled={loading()}
          focusable={!loading()}
          onPress={() => loadHistory()}
          style={{ width: 44, height: 44, alignItems: "center", justifyContent: "center" }}
          activeStyle={{ opacity: 0.6 }}
        >
          <Image src={CALL_ICONS.refresh} style={{ width: 20, height: 20, tintColor: t().accent }} />
        </View>
      </View>
      <View style={{ ...row, gap: 0, borderRadius: 10, padding: 3, backgroundColor: t().tint }}>
        <Each of={[false, true]}>
          {(onlyMissed) => {
            const active = () => missed() === onlyMissed();
            const title = () => onlyMissed() ? "未接 " + (state()?.missed_count || "") : "全部";
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={title()}
                accessibilityState={{ selected: active() }}
                onPress={() => filter(query(), onlyMissed())}
                style={{
                  flex: 1, height: 34, borderRadius: 8,
                  alignItems: "center", justifyContent: "center",
                  backgroundColor: active() ? t().surface : "transparent",
                }}
              >
                <Text style={{ color: active() ? t().accent : t().secondary, fontSize: 14, fontWeight: "600" }}>
                  {title()}
                </Text>
              </View>
            );
          }}
        </Each>
      </View>
      <Field label="搜索姓名或号码" value={query()} change={(text) => filter(text, missed())} />
      <If when={state()?.account?.capabilities.history !== "Verified"}>
        <Label small>
          {state()?.account?.capabilities.history === "Pending" ? "记录同步待验证" : "同步不可用"}
        </Label>
      </If>
      <Scroll
        style={{ flex: 1 }}
        contentStyle={{ gap: 0 }}
        onScroll={(e) => {
          if (cursor() && !loading() && e.offset.y + e.size.height >= e.contentSize.height - 100)
            void loadHistory(true);
        }}
      >
        <Each of={history()}>
          {(item) => {
            const h = () => historyRow(item(), undefined, state()?.peer_names),
              active = () => (detail() ?? (p.separate ? history()[0] : null)) === item(),
              displayName = () =>
                item().peer_name?.trim() ||
                (!item().anonymous ? state()?.peer_names?.[item().peer_number]?.trim() : "") ||
                "";
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={[h().title, item().result === "Missed" ? "未接" : h().subtitle, h().time].join(" ")}
                accessibilityState={{ selected: active() }}
                onPress={() => detail.set(item())}
                style={{
                  ...row,
                  borderBottomWidth: 1,
                  borderColor: t().border,
                  minHeight: 68,
                  paddingRight: 6,
                  backgroundColor: active() ? t().selected : "transparent",
                }}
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
                  size={42}
                  tint
                />
                <View style={{ flex: 1, gap: 4 }}>
                  <Label danger={item().result === "Missed"}>{h().title}</Label>
                  <Label small danger={item().result === "Missed"}>{(item().direction === "Incoming" ? "↙  " : "↗  ") + (item().result === "Missed" ? "未接" : h().subtitle)}</Label>
                </View>
                <Label small>{h().time}</Label>
              </View>
            );
          }}
        </Each>
        <If when={!loading() && !history().length}>
          <Label small>暂无通话记录</Label>
          <Button label="前往拨号" action={() => tab.set("拨号")} />
        </If>
        <If when={cursor()}>
          <Button label="加载更多" disabled={loading()} action={() => loadHistory(true)} />
        </If>
      </Scroll>
      <If when={!p.separate}>
        <HistoryDetails />
      </If>
    </View>
  );
}

export function HistoryDetails(p: { separate?: boolean }) {
  const item = () => detail() ?? (p.separate ? history()[0] : null);
  return (
    <View style={p.separate ? { flex: 1, alignItems: "center", justifyContent: "center" } : {}}>
      <If when={item()} else={
        <If when={p.separate}>
          <Label small>{loading() ? "正在加载" : "暂无通话记录"}</Label>
        </If>
      }>
        {(h) => (
          <View style={p.separate ? { alignItems: "center", gap: 14, padding: 18 } : { gap: 8 }}>
            <If when={p.separate}>
              <Avatar
                uri={h().anonymous ? null : state()?.peer_avatars?.[h().peer_number]}
                fallback={historyRow(h(), undefined, state()?.peer_names).title.slice(0, 1)}
                size={80}
              />
              <Label title>{historyRow(h(), undefined, state()?.peer_names).title}</Label>
            </If>
            <If when={!p.separate || (!h().anonymous && historyRow(h(), undefined, state()?.peer_names).title !== h().peer_number)}>
              <Label>{h().anonymous ? "匿名来电" : h().peer_number}</Label>
            </If>
            <Label small>
              {direction(h()) + " · " + resultName[h().result] + " · " + duration(h().duration_sec)}
            </Label>
            <Label small>{new Date(h().started_at_utc * 1000).toLocaleString()}</Label>
            <Button
              label="回拨"
              tone="positive"
              disabled={!ready() || !historyRow(h()).redial}
              action={() => dial(h().peer_number)}
            />
          </View>
        )}
      </If>
    </View>
  );
}

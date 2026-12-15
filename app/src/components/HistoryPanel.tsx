import { View, Scroll } from "nsh";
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
import { Avatar, Button, Field, Label, row } from "./Common";
export function HistoryPanel() {
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>通话记录</Label>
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
          <Label small>暂无通话记录</Label>
          <Button label="前往拨号" action={() => tab.set("拨号")} />
        </If>
        <If when={cursor()}>
          <Button label="加载更多" disabled={loading()} action={() => loadHistory(true)} />
        </If>
      </Scroll>
      <If when={detail()}>
        {(h) => (
          <View style={{ gap: 8 }}>
            <Label>{h().anonymous ? "匿名来电" : h().peer_number}</Label>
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

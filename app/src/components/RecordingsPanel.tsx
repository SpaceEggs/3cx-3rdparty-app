import { View, Scroll, Text, Image } from "nsh";
import { theme as t, recordings, recordingsPermitted } from "../state/store";
import { dateTime, duration, recordingPeer } from "../state/models";
import { Avatar, Label, NAV_ICONS, row } from "./Common";

export function RecordingsPanel() {
  if (!recordingsPermitted()) {
    return (
      <View style={{ ...t().panel, flex: 1, alignItems: "center", justifyContent: "center", padding: 24 }}>
        <Label small>当前分机没有录音权限</Label>
      </View>
    );
  }
  const items = () =>
    [...recordings()].sort((a, b) => b.started_at_utc - a.started_at_utc);
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>录音</Label>
        <Label small>{items().length + " 条录音"}</Label>
      </View>
      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
        <Each of={items()}>
          {(item) => {
            const r = item();
            const name = recordingPeer(r);
            return (
              <View style={{ ...row, minHeight: 68, paddingHorizontal: 8, gap: 10 }}>
                <View
                  style={{
                    width: 40,
                    height: 40,
                    borderRadius: 20,
                    backgroundColor: t().tint,
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                >
                  <Image src={NAV_ICONS.recordings} style={{ width: 20, height: 20, tintColor: t().accent }} />
                </View>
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
                    {name}
                  </Text>
                  <Text style={{ color: t().secondary, fontSize: 12, numberOfLines: 1 }}>
                    {(r.direction === "Incoming" ? "呼入" : "呼出") + " · " + duration(r.duration_sec)}
                  </Text>
                </View>
                <View style={{ alignItems: "flex-end", gap: 2 }}>
                  <Text style={{ color: t().ink, fontSize: 12 }}>{dateTime(r.started_at_utc)}</Text>
                  <Text style={{ color: t().secondary, fontSize: 11 }}>{r.peer_number}</Text>
                </View>
              </View>
            );
          }}
        </Each>
        <If when={!items().length}>
          <View style={{ alignItems: "center", paddingVertical: 30 }}>
            <Label small>暂无录音</Label>
          </View>
        </If>
      </Scroll>
    </View>
  );
}

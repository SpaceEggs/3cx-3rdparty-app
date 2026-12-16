import { View, Scroll, Text } from "nsh";
import { theme as t, voicemails, unreadVoicemails, voicemailOpen, send } from "../state/store";
import { dateTime, duration, voicemailName } from "../state/models";
import { Avatar, Label, row } from "./Common";

export function VoicemailPanel() {
  const items = () =>
    [...voicemails()].sort((a, b) => b.received_at_utc - a.received_at_utc);
  return (
    <View style={{ ...t().panel, flex: 1, padding: 16, gap: 12 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>语音邮箱</Label>
        <Label small>
          {unreadVoicemails() ? unreadVoicemails() + " 条未读 · " : ""}
          {items().length + " 条"}
        </Label>
      </View>
      <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
        <Each of={items()}>
          {(item) => {
            const v = item();
            const unread = v.unread;
            const name = voicemailName(v);
            const open = () => voicemailOpen() === v.id;
            return (
              <View style={{ gap: 4 }}>
                <View
                  role="button"
                  focusable
                  accessibilityLabel={[name, unread ? "未读" : "已读", dateTime(v.received_at_utc)].join(" ")}
                  accessibilityState={{ expanded: open() }}
                  onPress={() => {
                    voicemailOpen.set(open() ? "" : v.id);
                    if (unread) void send({ type: "markVoicemailRead", voicemail_id: v.id });
                  }}
                  style={{
                    ...row,
                    minHeight: 68,
                    paddingHorizontal: 8,
                    borderRadius: t().radius,
                    gap: 10,
                    backgroundColor: open() ? t().selected : "transparent",
                  }}
                  activeStyle={{ opacity: 0.72 }}
                >
                  <View style={{ position: "relative" }}>
                    <Avatar uri={undefined} fallback={name.slice(0, 1)} size={40} tint />
                    <If when={unread}>
                      <View
                        style={{
                          position: "absolute",
                          top: -1,
                          right: -1,
                          width: 11,
                          height: 11,
                          borderRadius: 6,
                          backgroundColor: t().accent,
                          borderWidth: 2,
                          borderColor: t().surface,
                        }}
                      />
                    </If>
                  </View>
                  <View style={{ flex: 1, gap: 3 }}>
                    <Text
                      style={{
                        color: t().ink,
                        fontSize: 15,
                        fontWeight: unread ? "bold" : "normal",
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {name}
                    </Text>
                    <Text
                      style={{
                        color: t().secondary,
                        fontSize: 12,
                        fontWeight: unread ? "600" : "normal",
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {v.from_number + " · " + duration(v.duration_sec)}
                    </Text>
                  </View>
                  <Text
                    style={{
                      color: unread ? t().ink : t().secondary,
                      fontSize: 12,
                      fontWeight: unread ? "bold" : "normal",
                    }}
                  >
                    {dateTime(v.received_at_utc)}
                  </Text>
                </View>
                <If when={open()}>
                  <View
                    style={{
                      marginLeft: 58,
                      marginRight: 8,
                      marginBottom: 8,
                      padding: 12,
                      borderRadius: 12,
                      backgroundColor: t().tint,
                      gap: 4,
                    }}
                  >
                    <Label small>语音转写</Label>
                    <Text style={{ color: t().ink, fontSize: 14, lineHeight: 20 }}>
                      {v.transcript?.trim() || "暂无转写内容"}
                    </Text>
                  </View>
                </If>
              </View>
            );
          }}
        </Each>
        <If when={!items().length}>
          <View style={{ alignItems: "center", paddingVertical: 30 }}>
            <Label small>暂无语音邮箱</Label>
          </View>
        </If>
      </Scroll>
    </View>
  );
}

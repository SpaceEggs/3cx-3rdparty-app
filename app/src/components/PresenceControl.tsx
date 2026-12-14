import { View, Text } from "nsh";
import { Popover } from "nsh/base";
import { theme as t, state, modal, send } from "../state/store";
import { profiles, presence } from "../state/models";
import type { PresenceProfile } from "../bridge/contracts";
import { row, dismiss } from "./Common";
function Dot(p: { color: string }) {
  return <View style={{ width: 10, height: 10, borderRadius: 5, backgroundColor: p.color }} />;
}
export function PresenceControl() {
  const info = () => presence(state()?.status);
  return (
    <Popover
      open={modal() === "状态"}
      onOpenChange={(e) => modal.set(e.open ? "状态" : null)}
      placement="bottom"
      align="end"
      offset={8}
      margin={12}
      popupStyle={{ borderRadius: 18 }}
      trigger={
        <View
          role="button"
          focusable
          accessibilityLabel={"切换状态 " + info().title + " " + info().subtitle}
          style={{ ...t().capsule, ...row, paddingHorizontal: 16, minHeight: 48, minWidth: 120 }}
          activeStyle={{ opacity: 0.72 }}
        >
          <Dot color={info().color} />
          <View style={{ gap: 2 }}>
            <Text style={{ color: t().ink, fontWeight: "600" }}>{info().title}</Text>
            <If when={info().subtitle}>
              <Text style={{ color: t().secondary, fontSize: 12 }}>{info().subtitle}</Text>
            </If>
          </View>
        </View>
      }
    >
      <View
        style={{
          ...t().panel,
          ...(t().apple ? {} : { backgroundColor: t().surface }),
          width: 216,
          padding: 8,
          gap: 4,
          borderRadius: 18,
          borderWidth: 1,
          borderColor: t().apple ? "#ffffff33" : t().tint,
        }}
      >
        <Each of={Object.keys(profiles) as PresenceProfile[]}>
          {(key) => {
            const active = () => state()?.profile === key();
            return (
              <View
                role="button"
                focusable
                disabled={!state()?.account}
                accessibilityLabel={profiles[key()][0]}
                accessibilityState={{ selected: active() }}
                onPress={async () => {
                  if (await send({ type: "setPresence", profile: key() })) dismiss();
                }}
                style={{
                  ...row,
                  height: 44,
                  borderRadius: 12,
                  backgroundColor: active() ? t().selected : "transparent",
                  paddingHorizontal: 12,
                  opacity: state()?.account ? 1 : 0.46,
                }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Dot color={profiles[key()][1]} />
                <Text
                  style={{
                    flex: 1,
                    color: active() ? t().accent : t().ink,
                    fontSize: 15,
                    fontWeight: active() ? "600" : "normal",
                  }}
                >
                  {profiles[key()][0]}
                </Text>
                <If when={active()}>
                  <Text style={{ color: t().accent, fontSize: 14, fontWeight: "600" }}>✓</Text>
                </If>
              </View>
            );
          }}
        </Each>
      </View>
    </Popover>
  );
}

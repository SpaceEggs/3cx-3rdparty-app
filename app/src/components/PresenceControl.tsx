import { View, Text } from "nsh";
import { theme as t, state, modal, send } from "../state/store";
import { profiles, presence } from "../state/models";
import type { PresenceProfile } from "../bridge/contracts";
import { Sheet, row, dismiss } from "./Common";
function Dot(p: { color: string }) {
  return <View style={{ width: 11, height: 11, borderRadius: 6, backgroundColor: p.color }} />;
}
export function PresenceControl() {
  const info = () => presence(state()?.status);
  return (
    <View>
      <View
        role="button"
        focusable
        accessibilityLabel={"切换状态 " + info().title + " " + info().subtitle}
        onPress={() => modal.set("状态")}
        style={{ ...t().capsule, ...row, paddingHorizontal: 16, minHeight: 48, minWidth: 120 }}
      >
        <Dot color={info().color} />
        <View style={{ gap: 2 }}>
          <Text style={{ color: t().ink, fontWeight: "600" }}>{info().title}</Text>
          <If when={info().subtitle}>
            <Text style={{ color: t().secondary, fontSize: 12 }}>{info().subtitle}</Text>
          </If>
        </View>
      </View>
      <If when={modal() === "状态"}>
        <Sheet title="切换分机状态">
          <Each of={Object.keys(profiles) as PresenceProfile[]}>
            {(key) => (
              <View
                role="button"
                focusable
                disabled={!state()?.account}
                accessibilityLabel={profiles[key()][0]}
                accessibilityState={{ selected: state()?.profile === key() }}
                onPress={async () => {
                  if (await send({ type: "setPresence", profile: key() })) dismiss();
                }}
                style={{
                  ...row,
                  height: 54,
                  borderRadius: t().radius,
                  backgroundColor: state()?.profile === key() ? t().selected : t().tint,
                  paddingHorizontal: 18,
                }}
              >
                <Dot color={profiles[key()][1]} />
                <Text style={{ color: t().ink, fontSize: 17 }}>{profiles[key()][0]}</Text>
              </View>
            )}
          </Each>
        </Sheet>
      </If>
    </View>
  );
}

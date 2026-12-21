import { View, Text } from "nsh";
import { Popover } from "nsh/base";
import { theme as t, state, modal, send } from "../state/store";
import { profiles, presence, profileLabel } from "../state/models";
import type { PresenceProfile } from "../bridge/contracts";
import { row, dismiss } from "./Common";
function Dot(p: { color: string }) {
  return <View style={{ width: 14, height: 14, borderRadius: 4, backgroundColor: p.color }} />;
}
export function PresenceControl() {
  const info = () => presence(state()?.status, state()?.profile_labels);
  return (
    <Popover
      open={modal() === "状态"}
      onOpenChange={(e) => modal.set(e.open ? "状态" : null)}
      placement="bottom"
      align="end"
      offset={8}
      margin={12}
      popupStyle={{ ...t().popover, width: 232, padding: 8, gap: 4 }}
      trigger={
        <View
          role="button"
          focusable
          accessibilityLabel={"切换状态 " + info().title + " " + info().subtitle}
          style={{ ...row, paddingHorizontal: 8, minHeight: 44 }}
          activeStyle={{ opacity: 0.72 }}
        >
          <Dot color={info().color} />
          <View style={{ maxWidth: 152, gap: 2 }}>
            <Text style={{ numberOfLines: 1, textOverflow: "ellipsis", color: t().ink, fontWeight: "600" }}>{info().title}</Text>
            <If when={info().subtitle}>
              <Text style={{ color: t().secondary, fontSize: 12 }}>{info().subtitle}</Text>
            </If>
          </View>
          <Text style={{ color: t().secondary, fontSize: 13 }}>⌄</Text>
        </View>
      }
    >
      <Each of={Object.keys(profiles) as PresenceProfile[]}>
        {(key) => {
          const label = () => profileLabel(key(), state()?.profile_labels);
          const active = () => state()?.profile === key();
          return (
            <View
              role="button"
              focusable
              disabled={!state()?.account}
              accessibilityLabel={label()}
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
                  numberOfLines: 1,
                  textOverflow: "ellipsis",
                  color: active() ? t().accent : t().ink,
                  fontSize: 15,
                  fontWeight: active() ? "600" : "normal",
                }}
              >
                {label()}
              </Text>
              <If when={active()}>
                <Text style={{ color: t().accent, fontSize: 14, fontWeight: "600" }}>✓</Text>
              </If>
            </View>
          );
        }}
      </Each>
    </Popover>
  );
}

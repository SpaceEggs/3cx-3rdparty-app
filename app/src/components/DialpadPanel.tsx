import { View, Text, Scroll, windowSize } from "nsh";
import { theme as t, number, ready, dial, dialing } from "../state/store";
import { dialModel } from "../state/models";
import { Field, Button, CallPrimaryPill, Label, row } from "./Common";
import type { Digit } from "../bridge/contracts";

export const padSize = () =>
  Math.min(66, Math.max(48, (windowSize().height - 390) / 4), windowSize().width / 5);

export function Pad(p: { press: (digit: Digit) => void; plus?: () => void }) {
  const size = padSize;
  return (
    <View style={{ gap: 12, alignItems: "center" }}>
      <Each of={["123", "456", "789", "*0#"]}>
        {(line) => (
          <View style={{ ...row, gap: 20 }}>
            <Each of={line().split("") as Digit[]}>
              {(key) => (
                <View
                  role="button"
                  focusable
                  accessibilityLabel={key() === "0" && p.plus ? "0，长按输入加号" : key()}
                  onPress={() => p.press(key())}
                  onLongPress={key() === "0" ? p.plus : undefined}
                  activeStyle={{ opacity: 0.6 }}
                  style={{
                    ...t().capsule,
                    width: size(),
                    height: size(),
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                >
                  <Text style={{ fontSize: 25, color: t().ink }}>{key()}</Text>
                  <Text style={{ fontSize: 10, letterSpacing: 1.2, color: t().secondary }}>
                    {[p.plus ? "+" : "", "", "ABC", "DEF", "GHI", "JKL", "MNO", "PQRS", "TUV", "WXYZ"][
                      Number(key())
                    ] ?? ""}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        )}
      </Each>
    </View>
  );
}
export function DialpadPanel() {
  const model = () => dialModel(number());
  const submit = () => {
    if (model().target) void dial(number());
  };
  return (
    <Scroll
      style={{ flex: 1 }}
      contentStyle={{
        flexGrow: 1,
        alignItems: "center",
        justifyContent: "center",
        padding: 18,
        gap: 18,
      }}
    >
      <View
        style={{
          width: "100%",
          maxWidth: 340,
          height: 112,
          alignItems: "center",
          justifyContent: "center",
          gap: 6,
        }}
      >
        <View style={{ width: "100%" }}>
          <Field dial label="输入号码" value={number()} change={number.set} submit={submit} />
        </View>
        <View style={{ height: 18, justifyContent: "center" }}>
          <If when={model().error}>
            <Label danger>{model().error}</Label>
          </If>
        </View>
      </View>
      <View
        style={{
          height: 4 * padSize() + 36,
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <Pad press={(key) => number.update((n) => n + key)} plus={() => number.update((n) => n + "+")} />
      </View>
      <View style={{ ...row, height: 52, justifyContent: "center", gap: 14 }}>
        <View style={{ width: 76, alignItems: "flex-end" }}>
          <Button label="清空" disabled={!number()} action={() => number.set("")} />
        </View>
        <CallPrimaryPill
          icon="phone"
          label="拨打"
          tone="positive"
          disabled={dialing() || !ready() || !model().target}
          action={submit}
        />
        <View style={{ width: 76, alignItems: "flex-start" }}>
          <Button label="退格" disabled={!number()} action={() => number.update((n) => n.slice(0, -1))} />
        </View>
      </View>
    </Scroll>
  );
}

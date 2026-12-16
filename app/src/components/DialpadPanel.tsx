import { View, Text, Scroll, windowSize, cleanup, effect, signal, keymap, Keyboard } from "nsh";
import { theme as t, number, ready, dial, dialing, modal, phone } from "../state/store";
import { dialModel } from "../state/models";
import { Field, Button, CallPrimaryPill, Label, row } from "./Common";
import type { Digit } from "../bridge/contracts";

export const padSize = () =>
  Math.min(
    66,
    Math.max(48, (windowSize().height - 390) / 4),
    phone ? Math.max(40, (windowSize().width - 96) / 5) : windowSize().width / 5,
  );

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
  const edit = (value: string) => {
    // Clicking a macOS button can otherwise leave the history search field focused.
    if (!phone) Keyboard.dismiss();
    number.set(value);
  };
  const append = (key: string) => edit(number() + key);
  const backspace = () => edit(number().slice(0, -1));
  const clear = () => edit("");
  const model = () => dialModel(number());
  const canDial = () => !dialing() && ready() && !!model().target;
  const submit = () => {
    if (!modal() && canDial()) void dial(number());
  };
  const editingNumber = signal(false);
  if (!phone) {
    // Bind only while the dial pad is mounted. Native text fields edit themselves.
    const keys: Record<string, () => void> = {};
    for (const digit of "0123456789") {
      keys[digit] = () => { if (!modal()) append(digit); };
    }
    keys.backspace = () => { if (!modal()) backspace(); };
    cleanup(keymap.bind(keys, { when: "notEditing", repeat: true }));
    effect(() => {
      if (modal() || !number()) return;
      // The focused number input already submits on Return. Other fields keep their keys.
      cleanup(keymap.bind("enter", submit, { when: "notEditing", overFocused: "pointer" }));
      cleanup(keymap.bind("escape", clear, { when: editingNumber() ? "always" : "notEditing" }));
    });
  }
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
        <View style={{ width: "100%" }} onFocusIn={() => editingNumber.set(true)} onFocusOut={() => editingNumber.set(false)}>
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
        <Pad press={append} plus={() => append("+")} />
      </View>
      <View style={{ ...row, height: 52, justifyContent: "center", gap: 14 }}>
        <View style={{ width: 76, alignItems: "flex-end" }}>
          <Button label="清空" disabled={!number()} action={clear} />
        </View>
        <CallPrimaryPill
          icon="phone"
          label="拨打"
          tone="positive"
          disabled={!canDial()}
          action={submit}
        />
        <View style={{ width: 76, alignItems: "flex-start" }}>
          <Button label="退格" disabled={!number()} action={backspace} />
        </View>
      </View>
    </Scroll>
  );
}

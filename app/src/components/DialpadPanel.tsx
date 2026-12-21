import { View, Text, Image, Scroll, windowSize, cleanup, effect, signal, keymap, Keyboard } from "nsh";
import { theme as t, number, ready, dial, dialing, modal, phone, state, accountMenu } from "../state/store";
import { dialModel } from "../state/models";
import { Field, CALL_ICONS, Label, row } from "./Common";
import type { Digit } from "../bridge/contracts";

export const padSize = () =>
  Math.min(78, Math.max(50, (windowSize().height - 374) / 4), Math.max(40, (windowSize().width - 100) / 5));

const columnGap = () => Math.min(32, Math.max(12, (windowSize().width - 100 - 3 * (padSize() + 12) - 24) / 2));

export function Pad(p: { press: (digit: Digit) => void; plus?: () => void }) {
  const size = padSize;
  return (
    <View style={{ gap: 12, alignItems: "center" }}>
      <Each of={["123", "456", "789", "*0#"]}>
        {(line) => (
          <View style={{ ...row, gap: p.plus ? columnGap() : 20 }}>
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
                    width: size() + (p.plus ? 12 : 0),
                    height: size(),
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                >
                  <Text style={{ fontSize: size() > 60 ? 37 : size() < 50 ? 24 : 30, fontWeight: "300", color: t().ink }}>{key() === "*" ? "∗" : key()}</Text>
                  <Text style={{ fontSize: 12, letterSpacing: 1, color: t().ink }}>
                    {[p.plus ? "+" : "\u00a0", "\u00a0", "ABC", "DEF", "GHI", "JKL", "MNO", "PQRS", "TUV", "WXYZ"][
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
  const blocked = () => !!modal() || accountMenu();
  const submit = () => {
    if (!blocked() && canDial()) void dial(number());
  };
  const editingNumber = signal(false);
  if (!phone) {
    // Bind only while the dial pad is mounted. Native text fields edit themselves.
    const keys: Record<string, () => void> = {};
    for (const digit of "0123456789") {
      keys[digit] = () => { if (!blocked()) append(digit); };
    }
    keys.backspace = () => { if (!blocked()) backspace(); };
    cleanup(keymap.bind(keys, { when: "notEditing", repeat: true }));
    effect(() => {
      if (blocked() || !number()) return;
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
        padding: 12,
        gap: 14,
      }}
    >
      <View
        style={{
          width: "100%",
          maxWidth: 340,
          height: 98,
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
          <If when={!model().error && state()?.account}>
            <Text style={{ fontSize: 15, color: t().accent }}>
              {"呼叫使用：分机 " + state()?.account?.preview.extension}
            </Text>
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
      <View style={{ ...row, height: 76, justifyContent: "center", gap: columnGap() + padSize() - 56 }}>
        <DialAction icon="clear" label="清空" disabled={!number()} action={clear} />
        <DialAction icon="handset" label="拨打" disabled={!canDial()} action={submit} />
        <DialAction icon="erase" label="退格" disabled={!number()} action={backspace} />
      </View>
    </Scroll>
  );
}

function DialAction(p: {
  icon: "clear" | "handset" | "erase";
  label: string;
  disabled: boolean;
  action: () => void;
}) {
  const call = p.icon === "handset";
  return (
    <View
      role="button"
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      focusable={!p.disabled}
      onPress={() => { if (!p.disabled) p.action(); }}
      style={{
        width: 68, height: 68, borderRadius: 34,
        alignItems: "center", justifyContent: "center",
        backgroundColor: call ? "#37cd5a" : "transparent",
        opacity: p.disabled && !call ? 0.45 : 1,
      }}
      activeStyle={{ opacity: 0.6 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={CALL_ICONS[p.icon]} style={{
        width: call ? 32 : 28, height: call ? 32 : 28,
        tintColor: call ? "#ffffff" : t().ink,
      }} />
    </View>
  );
}

import { signal, View, Text, Scroll, type JSX, windowSize } from "nsh";
import { Dialog, Input } from "nsh/base";
import { theme as t, modal, notice } from "../state/store";
export const row = { flexDirection: "row", alignItems: "center", gap: 10 } as const;
export function Label(p: { children: JSX.Element; small?: boolean; title?: boolean; danger?: boolean }) {
  return (
    <Text
      style={{
        color: p.danger ? t().danger : p.small ? t().secondary : t().ink,
        fontSize: p.title ? 21 : p.small ? 13 : 16,
        fontWeight: p.title ? "bold" : "normal",
      }}
    >
      {p.children}
    </Text>
  );
}
export function Button(p: {
  label: string;
  action: () => void;
  disabled?: boolean;
  selected?: boolean;
  tone?: "positive" | "danger" | "primary";
  grow?: boolean;
}) {
  return (
    <View
      role="button"
      accessibilityLabel={p.label}
      accessibilityState={{ selected: p.selected, disabled: p.disabled }}
      disabled={p.disabled}
      focusable={!p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        ...t().capsule,
        flexGrow: p.grow ? 1 : 0,
        minHeight: 44,
        paddingHorizontal: 14,
        justifyContent: "center",
        alignItems: "center",
        opacity: p.disabled ? 0.46 : 1,
        ...(p.tone
          ? {
              glassEffect: "none",
              backgroundColor:
                p.tone === "danger" ? "#ca3044" : p.tone === "positive" ? "#09864b" : "#1668d8",
            }
          : p.selected
            ? { glassEffect: "none", backgroundColor: t().selected }
            : {}),
      }}
      activeStyle={{ opacity: 0.68 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Text
        style={{
          fontWeight: "600",
          color: p.tone ? "white" : p.selected ? t().accent : t().ink,
          fontSize: 15,
        }}
      >
        {p.label}
      </Text>
    </View>
  );
}
export function Field(p: {
  value: string;
  label: string;
  change: (value: string) => void;
  submit?: () => void;
  dial?: boolean;
}) {
  const selection = signal<{ start: number; end: number } | null>(null);
  return (
    <Input
      pasteMaxSize={0}
      pasteBehavior={p.dial ? "report" : "insert"}
      onSelectionChange={(e) => selection.set(e)}
      onPaste={(e) => {
        if (!p.dial || !e.text) return;
        const range = selection();
        p.change(
          p.value.slice(0, range?.start ?? p.value.length) +
            e.text +
            p.value.slice(range?.end ?? p.value.length),
        );
      }}
      value={p.value}
      accessibilityLabel={p.label}
      placeholder={p.label}
      autoComplete="off"
      autoCorrect={false}
      keyboardType={p.dial ? "phone-pad" : "default"}
      onChange={(e) => p.change(e.value)}
      onSubmit={() => p.submit?.()}
      style={{
        backgroundColor: t().tint,
        color: t().ink,
        height: p.dial ? 58 : 44,
        borderRadius: t().radius,
        paddingHorizontal: 14,
        fontSize: p.dial ? 25 : 16,
        textAlign: p.dial ? "center" : "left",
      }}
    />
  );
}
export function dismiss() {
  modal.set(null);
}
export function Sheet(p: { title: string; children: JSX.Element; close?: () => void }) {
  const close = () => (p.close ? p.close() : dismiss());
  return (
    <Dialog
      accessibilityLabel={p.title}
      animation="fade"
      onOpenChange={(e) => {
        if (!e.open) close();
      }}
      backdropStyle={{ backgroundColor: "#07102466" }}
      style={{
        ...t().panel,
        backgroundColor: t().surface,
        margin: "auto",
        width: Math.min(420, windowSize().width - 32),
        maxHeight: windowSize().height * 0.85,
        padding: 20,
        gap: 14,
      }}
    >
      <View style={{ ...row, justifyContent: "space-between" }}>
        <Label title>{p.title}</Label>
        <Button label="关闭" action={close} />
      </View>
      <Scroll style={{ flexShrink: 1 }} contentStyle={{ gap: 14 }}>
        {p.children}
        <If when={notice()}>
          <Label danger>{notice()}</Label>
        </If>
      </Scroll>
    </Dialog>
  );
}

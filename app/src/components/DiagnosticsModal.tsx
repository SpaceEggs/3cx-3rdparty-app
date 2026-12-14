import { signal, View } from "nsh";
import { send, scope, attempt, host, notice } from "../state/store";
import { Button, Label, Sheet, dismiss } from "./Common";
export function DiagnosticsModal() {
  const busy = signal(false);
  async function save() {
    if (busy() || !scope()) return;
    busy.set(true);
    const r = await send({ type: "exportDiagnostics" });
    if (r?.type === "diagnostics" && (await attempt(() => host().saveDiagnostics(r.json))))
      notice.set("已保存脱敏报告");
    scope.set(null);
    dismiss();
  }
  return (
    <Sheet title="导出脱敏报告">
      <If when={scope()}>
        {(s) => (
          <View style={{ gap: 14 }}>
            <Label>包含的诊断信息</Label>
            <Label small>{s().included.join("、")}</Label>
            <Label>已排除</Label>
            <Label small>{s().excluded.join("、")}</Label>
            <Label small>仅保存到您选择的位置，不会自动上传。</Label>
            <Button label="确认导出" tone="primary" disabled={busy()} action={save} />
          </View>
        )}
      </If>
    </Sheet>
  );
}

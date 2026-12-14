import { signal, View } from "nsh";
import { current, original, consult, orphan, send, theme, transferTarget } from "../state/store";
import { canComplete, peer, sanitizeDial, hold, phase } from "../state/models";
import { Button, Field, Label, Sheet, dismiss, row } from "./Common";

export function TransferSheet() {
  const input = signal(""),
    blind = signal(false),
    pending = signal(false);
  async function submit(type: "transferBlind" | "startConsult") {
    const target = sanitizeDial(input()),
      call = current();
    if (!call || !target || pending()) return;
    pending.set(true);
    transferTarget.set({ id: call.summary.call_id, target });
    if (await send({ type, call_id: call.summary.call_id, target })) dismiss();
    else transferTarget.set(null);
    pending.set(false);
  }
  return (
    <Sheet title="转接通话">
      <If
        when={blind()}
        else={
          <View style={{ gap: 14 }}>
            <Field dial label="转接目标" value={input()} change={input.set} />
            <If when={input() && !sanitizeDial(input())}>
              <Label danger>请输入单个有效号码</Label>
            </If>
            <Button
              label="先咨询再转接"
              tone="primary"
              disabled={pending() || !sanitizeDial(input())}
              action={() => submit("startConsult")}
            />
            <Button
              label="盲转"
              disabled={pending() || !sanitizeDial(input())}
              action={() => blind.set(true)}
            />
          </View>
        }
      >
        <Label>{"确认直接转接至 " + sanitizeDial(input()) + "？"}</Label>
        <Button
          label="确认盲转"
          disabled={pending()}
          tone="primary"
          action={() => submit("transferBlind")}
        />
        <Button label="返回" action={() => blind.set(false)} />
      </If>
    </Sheet>
  );
}
export function ConsultControls() {
  const busy = signal(false);
  async function act(type: "completeTransfer" | "cancelConsult") {
    const b = original(),
      c = consult();
    if (
      busy() ||
      !b ||
      !c ||
      b.summary.transfer_state !== "Consulting" ||
      (type === "completeTransfer" && !canComplete(b, c))
    )
      return;
    busy.set(true);
    await send({ type, orig_call_id: b.summary.call_id, consult_call_id: c.summary.call_id });
    busy.set(false);
  }
  return (
    <View style={{ backgroundColor: theme().tint, padding: 14, borderRadius: theme().radius, gap: 12 }}>
      <If when={orphan()}>{(o) => <Label danger>{o().name + " 已挂断，无法完成转接"}</Label>}</If>
      <If when={original()}>
        {(b) => (
          <View style={{ gap: 5 }}>
            <If when={consult()}>
              {(c) => (
                <Label>
                  {c().summary.phase === "Connected"
                    ? "正在与 " + peer(c()) + " 通话"
                    : "咨询 " + peer(c()) + " · " + phase[c().summary.phase]}
                </Label>
              )}
            </If>
            <Label small>{peer(b()) + " · " + hold[b().summary.hold]}</Label>
          </View>
        )}
      </If>
      <View style={row}>
        <Button
          grow
          label={original()?.summary.transfer_state === "Completing" ? "等待转接结果" : "完成转接"}
          tone="primary"
          disabled={busy() || !canComplete(original(), consult())}
          action={() => act("completeTransfer")}
        />
        <If when={original()?.summary.transfer_state === "Consulting"}>
          <Button label="取消咨询" disabled={busy() || !consult()} action={() => act("cancelConsult")} />
        </If>
      </View>
    </View>
  );
}

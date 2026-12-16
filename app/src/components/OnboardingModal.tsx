import { signal, View } from "nsh";
import { Application } from "nsh/desktop";
import {
  attempt,
  host,
  phone,
  state,
  send,
  notice,
  hideMainWindow,
  showMainWindow,
  current,
  tab,
  modal,
  refresh,
  addAccount,
  type Host,
} from "../state/store";
import { Button, Label, Sheet, dismiss } from "./Common";

export function Welcome() {
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 18, padding: 24 }}>
      <Label title>添加分机</Label>
      <Label small>扫描二维码或选择配置文件，确认分机信息后注册。</Label>
      <Button
        tone="primary"
        label={state()?.preview ? "查看分机预览" : "添加分机"}
        disabled={!state()}
        action={() => {
          addAccount.set(false);
          modal.set("导入");
        }}
      />
      <If when={!state()}>
        <Button label="重试连接" action={refresh} />
      </If>
    </View>
  );
}
export function OnboardingModal() {
  const confirmed = signal<string | null>(null),
    busy = signal(false),
    screenPermission = signal(false);
  async function pick(method: Parameters<Host["pickSource"]>[0]) {
    if (busy()) return;
    busy.set(true);
    confirmed.set(null);
    let handle: string | null | undefined;
    if (method === "screen") {
      screenPermission.set(false);
      notice.set("正在检查屏幕录制权限…");
      const allowed = await attempt(() => host().prepareScreenQr());
      if (!allowed) {
        screenPermission.set(true);
        notice.set("需要屏幕录制权限：请在“系统设置 → 隐私与安全性 → 屏幕录制”中允许 Softphone，然后点击“重启应用”再重新扫码。");
        busy.set(false);
        return;
      }
      notice.set("正在识别屏幕上的二维码…");
      hideMainWindow();
      await new Promise((resolve) => setTimeout(resolve, 450));
      try {
        handle = await attempt(() => host().pickSource(method));
      } finally {
        showMainWindow();
      }
      if (handle) notice.set("");
      else notice.set("未在屏幕中找到二维码，请确认二维码当前正在屏幕上显示后重试。");
    } else {
      screenPermission.set(false);
      notice.set("");
      handle = await attempt(() => host().pickSource(method));
    }
    if (handle) await send({ type: "previewImport", source_handle: handle });
    busy.set(false);
  }
  async function cancel() {
    const preview = state()?.preview;
    if (preview) await send({ type: "cancelPreview", preview_id: preview.preview_id });
    addAccount.set(false);
    dismiss();
  }
  async function commit() {
    const preview = state()?.preview;
    if (
      !preview ||
      busy() ||
      current() ||
      (preview.preview.requires_identity_confirmation && confirmed() !== preview.preview_id)
    )
      return;
    busy.set(true);
    const adding = addAccount();
    const result = await send({
      type: "commitImport",
      preview_id: preview.preview_id,
      options: {
        confirm_extension_identity: confirmed() === preview.preview_id,
        replace: adding ? null : (state()?.account?.account_id ?? null),
        add_account: adding,
      },
    });
    busy.set(false);
    if (result?.type === "accountState") {
      dismiss();
      addAccount.set(false);
      if (adding) {
        tab.set("按键");
        notice.set("账号已添加并切换。");
      } else {
        tab.set("设置");
        notice.set("请测试麦克风和拨号，再锁屏并从另一分机试呼。");
      }
    } else await refresh();
  }
  return (
    <Sheet title="添加分机" close={cancel}>
      <If
        when={state()?.preview}
        else={
          <View style={{ gap: 12 }}>
            <Label small>配置仅由本机处理，不会经由浏览器或剪贴板外传。</Label>
            <If when={screenPermission()}>
              <View style={{ gap: 8 }}>
                <Label small>开启屏幕录制权限后，macOS 需要重启应用才能生效。</Label>
                <Button
                  label="打开屏幕录制设置"
                  disabled={busy()}
                  action={() => attempt(() => host().openScreenSettings())}
                />
                <Button label="重启应用" tone="primary" disabled={busy()} action={() => Application.restart()} />
              </View>
            </If>
            <Button label="选择配置文件" tone="primary" disabled={busy()} action={() => pick("file")} />
            <If
              when={phone}
              else={
                <View style={{ gap: 12 }}>
                  <Button label="识别屏幕上的二维码" disabled={busy()} action={() => pick("screen")} />
                  <Button label="粘贴配置链接" disabled={busy()} action={() => pick("link")} />
                </View>
              }
            >
              <View style={{ gap: 12 }}>
                <Button label="扫描二维码" disabled={busy()} action={() => pick("camera")} />
                <Button label="从系统分享导入" disabled={busy()} action={() => pick("share")} />
              </View>
            </If>
            <Button label="打开系统设置" action={() => attempt(() => host().openSettings())} />
          </View>
        }
      >
        {(p) => (
          <View style={{ gap: 14 }}>
            <Label>{"服务器  " + p().preview.pbx_host}</Label>
            <Label>{"分机  " + p().preview.extension}</Label>
            <Label>{"显示名  " + (p().preview.account_name || "未提供")}</Label>
            <If when={p().preview.requires_identity_confirmation}>
              <Button
                label={confirmed() === p().preview_id ? "已核对分机身份" : "确认这是我的分机"}
                selected={confirmed() === p().preview_id}
                action={() => confirmed.set(confirmed() === p().preview_id ? null : p().preview_id)}
              />
            </If>
            <Button
              label={state()?.account ? "确认替换当前分机" : "确认并注册"}
              tone="primary"
              disabled={
                busy() ||
                !!current() ||
                (p().preview.requires_identity_confirmation && confirmed() !== p().preview_id)
              }
              action={commit}
            />
            <Button label="取消导入" disabled={busy()} action={cancel} />
          </View>
        )}
      </If>
    </Sheet>
  );
}

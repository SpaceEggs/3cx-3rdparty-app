import { cleanup, signal, View } from "nsh";
import {
  attempt,
  configureLogin,
  host,
  phone,
  state,
  send,
  notice,
  current,
  tab,
  modal,
  refresh,
  addAccount,
  type Host,
} from "../state/store";
import { Button, Label, Sheet, dismiss } from "./Common";

function hostErrorText(error: unknown) {
  const code = error instanceof Error ? error.message : "";
  if (code === "login.unavailable") return "登录窗口无法启动或已中断，请重新打开。";
  if (code === "link.invalid_url")
    return "配置链接格式无效，请粘贴 https:// 开头、路径包含 /provisioning/ 或 /p/ 的 3CX 配置链接。";
  if (code === "link.network") return "无法连接配置服务器，请检查网络连接后重试。";
  if (code.startsWith("link.http."))
    return "配置服务器返回 HTTP " + code.slice("link.http.".length) + "，该链接可能已失效或过期。";
  if (code === "link.invalid_payload") return "配置服务器没有返回有效的 3CX 配置。";
  if (code === "link.redirect") return "配置链接跳转异常，仅支持同域名跳转。";
  if (code === "link.invalid_config") return "下载的配置内容无效，请重新生成配置链接。";
  if (code === "link.host_mismatch") return "配置中的服务器地址与链接域名不一致，已拒绝导入。";
  if (code === "link.stage") return "无法暂存配置，请稍后重试。";
  if (code === "link.dialog_failed") return "无法打开链接输入框，请重试。";
  if (code === "image.no_qr") return "未在所选图片中找到二维码，请确认截图完整清晰后重试。";
  return "本机服务不可用，请重试";
}

export function Welcome() {
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 18, padding: 24 }}>
      <Label title>添加分机</Label>
      <Label small>使用服务器地址、用户名和密码登录，或导入分机配置。</Label>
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
    busy = signal(false);
  const login = host().login;
  const signingIn = signal(false);
  const configuring = signal(false);
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function stopLogin() {
    if (timer !== undefined) clearTimeout(timer);
    if (signingIn()) void login?.("cancel").catch(() => {});
    signingIn.set(false);
  }
  cleanup(() => {
    disposed = true;
    stopLogin();
  });
  async function authenticate(action: "start" | "poll") {
    if (!login || disposed) return;
    if (action === "start") {
      if (busy() || current()) return;
      busy.set(true);
      signingIn.set(true);
      confirmed.set(null);
      notice.set("");
    }
    try {
      const result = await login(action);
      if (disposed || !signingIn()) return;
      if (action === "start" || (result && typeof result !== "string")) {
        timer = setTimeout(() => void authenticate("poll"), 400);
        return;
      }
      if (typeof result === "string") {
        configuring.set(true);
        await configureLogin(result, () => !disposed && signingIn());
        configuring.set(false);
      }
      signingIn.set(false);
    } catch (error) {
      if (disposed || !signingIn()) return;
      stopLogin();
      configuring.set(false);
      notice.set(hostErrorText(error));
    }
    busy.set(false);
  }
  async function pick(method: Parameters<Host["pickSource"]>[0]) {
    if (busy()) return;
    busy.set(true);
    confirmed.set(null);
    notice.set("");
    let handle: string | null | undefined;
    try {
      handle = await host().pickSource(method);
    } catch (error) {
      notice.set(hostErrorText(error));
    }
    if (handle) {
      notice.set("");
      await send({ type: "previewImport", source_handle: handle });
    }
    busy.set(false);
  }
  async function cancel() {
    if (configuring()) return;
    stopLogin();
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
        when={!signingIn() ? state()?.preview : null}
        else={
          <View style={{ gap: 12 }}>
            <If when={!!login}>
              <Button
                label={configuring() ? "正在自动配置并注册分机…" : signingIn() ? "正在等待登录…" : "用户名和密码登录"}
                tone="primary"
                disabled={busy() || !!current()}
                action={() => authenticate("start")}
              />
              <Label small>{state()?.account && !addAccount() ? "登录成功后将替换当前分机。" : "登录后自动配置分机。启用两步验证的账号会提示输入验证码。"}</Label>
              <Label small>其他导入方式</Label>
            </If>
            <Button label="选择配置文件" tone={login ? undefined : "primary"} disabled={busy()} action={() => pick("file")} />
            <If
              when={phone}
              else={
                <View style={{ gap: 12 }}>
                  <Button label="从图片识别二维码" disabled={busy()} action={() => pick("image")} />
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
              label={addAccount() ? "确认添加并切换" : state()?.account ? "确认替换当前分机" : "确认并注册"}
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

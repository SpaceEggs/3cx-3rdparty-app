import { cleanup, signal, View, Text, Scroll, keymap } from "nsh";
import { Input } from "nsh/base";
import {
  configureLogin,
  host,
  state,
  send,
  notice,
  current,
  tab,
  refresh,
  accountPage,
  accountMenu,
  phone,
  theme as t,

} from "../state/store";
import { Button, Label } from "./Common";

function hostErrorText(error: unknown) {
  const code = error instanceof Error ? error.message : "";
  if (code === "login.unavailable") return "登录服务无法启动或已中断，请重新打开。";
  if (code === "login.invalid_request") return "登录请求无效，请检查输入后重试。";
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
  // The headless login helper reports localized messages directly.
  if (code && !/^[a-z][a-z0-9_.]*$/.test(code)) return code;
  return "本机服务不可用，请重试";
}

function LoginField(p: {
  label: string;
  value: string;
  change: (value: string) => void;
  placeholder: string;
  masked?: boolean;
  locked: boolean;
  otp?: boolean;
  submit?: () => void;
}) {
  return (
    <View style={{ gap: 7 }}>
      <Text style={{ color: t().secondary, fontSize: 13, fontWeight: "600" }}>{p.label}</Text>
      <Input
        value={p.value}
        placeholder={p.placeholder}
        masked={p.masked}
        readonly={p.locked}
        pasteMaxSize={0}
        autoFocus={p.otp}
        maxLength={p.otp ? 32 : p.masked ? 1024 : 512}
        autoComplete="off"
        autoCorrect={false}
        autoCapitalize="none"
        accessibilityLabel={p.label}
        onChange={(e) => p.change(e.value)}
        onSubmit={() => p.submit?.()}
        style={{
          backgroundColor: t().tint,
          color: t().ink,
          height: 54,
          borderRadius: t().radius,
          borderWidth: 1,
          borderColor: t().border,
          paddingHorizontal: 16,
          fontSize: 16,
        }}
      />
    </View>
  );
}

function OnboardingForm() {
  const creds = host().loginCredentials;
  const server = signal(""), username = signal(""), password = signal(""), code = signal("");
  const challenge = signal(false), busy = signal(false), configuring = signal(false);
  const confirmed = signal<string | null>(null);
  let disposed = false;
  let session = false;
  let timeout: ReturnType<typeof setTimeout> | undefined;

  function resetSession() {
    if (timeout !== undefined) clearTimeout(timeout);
    if (session) void creds?.({action: "cancel"}).catch(() => {});
    session = false;
    code.set("");
    challenge.set(false);
  }
  function edit(set: (s: string) => void, value: string, resetPassword = false) {
    if (busy()) return;
    if (challenge()) resetSession();
    if (resetPassword) password.set("");
    set(value);
    notice.set("");
  }
  function leave() {
    if (accountMenu() || !state()?.account) return;
    notice.set("");
    accountPage.set(null);
  }
  if (!phone) cleanup(keymap.bind("escape", leave, { when: "always" }));
  cleanup(() => {
    disposed = true;
    resetSession();
    password.set("");
    const preview = state()?.preview;
    if (preview) void send({type: "cancelPreview", preview_id: preview.preview_id});
  });

  async function authenticate() {
    if (disposed || busy() || current() || !creds) return;
    if (!server().trim() || !username().trim() || !password()) {
      notice.set("请填写服务器地址、用户名和密码。");
      return;
    }
    if (challenge() && !code().trim()) {
      notice.set("请输入验证码。");
      return;
    }
    busy.set(true);
    notice.set("");
    if (timeout !== undefined) clearTimeout(timeout);
    session = true;
    try {
      const result = await creds(challenge()
        ? { action: "verify", code: code().trim() }
        : { action: "start", server: server().trim(), username: username().trim(), password: password() });
      if (disposed) return;
      code.set("");
      if (typeof result === "string") {
        resetSession();
        password.set("");
        configuring.set(true);
        await configureLogin(result, () => !disposed);
      } else if (result?.challenge) {
        challenge.set(true);
        if (result.invalid) notice.set("验证码无效或已过期，请重新输入。");
        timeout = setTimeout(() => {
          resetSession();
          password.set("");
          notice.set("验证已超时，请重新登录。");
        }, 180000);
      }
    } catch (error) {
      if (!disposed) {
        resetSession();
        password.set("");
        notice.set(hostErrorText(error));
      }
    } finally {
      if (!disposed) {
        busy.set(false);
        configuring.set(false);
      }
    }
  }

  async function pick(method: "file" | "image") {
    if (busy() || current()) return;
    resetSession();
    password.set("");
    busy.set(true);
    confirmed.set(null);
    notice.set("");
    try {
      const handle = await host().pickSource(method);
      if (handle && !disposed) {
        const result = await send({ type: "previewImport", source_handle: handle });
        if (disposed && result?.type === "accountPreview" && state()?.preview?.preview_id === result.import.preview_id)
          await send({ type: "cancelPreview", preview_id: result.import.preview_id });
      }
    } catch (error) {
      if (!disposed) notice.set(hostErrorText(error));
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  async function cancel() {
    const preview = state()?.preview;
    if (busy() || !preview) return;
    busy.set(true);
    await send({ type: "cancelPreview", preview_id: preview.preview_id });
    if (!disposed) busy.set(false);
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
    const adding = accountPage() === "add";
    const result = await send({
      type: "commitImport",
      preview_id: preview.preview_id,
      options: {
        confirm_extension_identity: confirmed() === preview.preview_id,
        replace: adding ? null : (state()?.account?.account_id ?? null),
        add_account: adding,
      },
    });
    if (!disposed) busy.set(false);
    if (result?.type === "accountState") {
      accountPage.set(null);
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
    <View style={{ gap: 16, width: "100%", maxWidth: 380 }}>
      <If
        when={configuring() ? null : state()?.preview}
        else={
          <View style={{ gap: 14 }}>
            <LoginField
              label="服务器地址"
              value={server()}
              locked={busy()}
              change={(value) => edit(server.set, value, true)}
              placeholder="例如 pbx.example.com"
            />
            <LoginField
              label="用户名"
              value={username()}
              locked={busy()}
              change={(value) => edit(username.set, value, true)}
              placeholder="分机号或邮箱"
            />
            <LoginField
              label="密码"
              value={password()}
              locked={busy()}
              change={(value) => edit(password.set, value)}
              placeholder="密码"
              masked
              submit={authenticate}
            />
            <If when={challenge()}>
              <LoginField
                label="验证码"
                value={code()}
                locked={busy()}
                otp
                change={code.set}
                placeholder="输入验证码"
                submit={authenticate}
              />
            </If>
            <Button
              label={configuring() ? "正在配置分机…" : busy() ? "处理中…" : challenge() ? "验证并登录" : accountPage() === "replace" ? "登录并替换当前分机" : "登录"}
              tone="primary"
              disabled={busy() || !!current() || !creds}
              action={authenticate}
            />
            <View style={{ height: 1, backgroundColor: t().border, marginVertical: 6 }} />
            <View style={{ flexDirection: "row", gap: 10 }}>
              <Button label="选择配置文件" grow disabled={busy()} action={() => pick("file")} />
              <Button label="上传二维码图片" grow disabled={busy()} action={() => pick("image")} />
            </View>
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
              label={accountPage() === "add" ? "确认添加并切换" : state()?.account ? "确认替换当前分机" : "确认并注册"}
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
    </View>
  );
}

export function Onboarding() {
  return (
    <Scroll style={{ flex: 1 }} contentStyle={{
      flexGrow: 1, alignItems: "center", justifyContent: "center", padding: 24,
    }}>
      <View style={{ width: "100%", maxWidth: 380, gap: 22 }}>
        <Text style={{ color: t().ink, textAlign: "center", fontSize: 24, fontWeight: "600" }}>
          {accountPage() === "replace" ? "更换分机" : state()?.account ? "添加账号" : "登录 3CX"}
        </Text>
        <OnboardingForm />
        <If when={notice()}>
          <View accessibilityLiveRegion="polite"><Label danger>{notice()}</Label></View>
        </If>
      </View>
    </Scroll>
  );
}

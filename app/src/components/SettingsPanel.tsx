import { View, Scroll, signal, type JSX } from "nsh";
import {
  theme as t,
  wide,
  state,
  appearance,
  modal,
  send,
  host,
  attempt,
  current,
  routeName,
  phone,
  notice,
  accountPage,
} from "../state/store";
import { Button, Label, row, Sheet, dismiss } from "./Common";
const capability = { Verified: "已验证", Pending: "待验证", Unsupported: "不支持", Failed: "验证失败" };
const healthNames = {
  Offline: "离线",
  Wifi: "无线网络",
  Ethernet: "以太网",
  Cellular: "移动网络",
  Other: "其他网络",
  Disabled: "未启用",
  Connecting: "连接中",
  Connected: "已连接",
  Failed: "失败",
  Disconnected: "已断开",
  Unregistered: "未注册",
  Registering: "注册中",
  Registered: "已注册",
  Expired: "已过期",
  Rejected: "被拒绝",
  CertificateInvalid: "证书无效",
  Unknown: "未知",
  Ready: "就绪",
  Active: "使用中",
  Unavailable: "不可用",
  Pending: "待验证",
  Reachable: "可达",
  ForegroundOnly: "仅前台可达",
  Unsupported: "不支持",
};
function Card(p: { title: string; children: JSX.Element }) {
  return (
    <View style={{ ...t().panel, borderRadius: 14, padding: 20, gap: 10 }}>
      <Label title>{p.title}</Label>
      {p.children}
    </View>
  );
}
function Line(p: { name: string; value: string }) {
  return (
    <View style={{ ...row, minHeight: 50, justifyContent: "space-between" }}>
      <Label>{p.name}</Label>
      <Label small>{p.value}</Label>
    </View>
  );
}
export function SettingsPanel() {
  const mic = signal(""),
    output = signal("");
  async function test() {
    const ok = await attempt(() => host().testMicrophone());
    mic.set(ok ? "麦克风测试通过" : "请检查麦克风权限和设备");
  }
  return (
    <Scroll
      style={{ flex: 1, backgroundColor: t().tint }}
      contentStyle={{
        flexDirection: wide() ? "row" : "column",
        gap: 16,
        padding: 16,
        alignItems: "stretch",
      }}
    >
      <View style={{ gap: 16, ...(wide() ? { flex: 1 } : {}) }}>
        <Card title="当前分机">
          <If when={state()?.account}>
            {(a) => (
              <View style={{ gap: 6 }}>
                <Label>{(a().preview.account_name || "分机") + "  ·  " + a().preview.extension}</Label>
                <Label small>{a().preview.pbx_host}</Label>
                <Line name="拨号" value={capability[a().capabilities.dial]} />
                <Line name="后台来电" value={capability[a().capabilities.push]} />
                <Line name="记录同步" value={capability[a().capabilities.history]} />
                <Button
                  label="更换分机"
                  disabled={!!current()}
                  action={() => {
                    notice.set("");
                    accountPage.set("replace");
                  }}
                />
              </View>
            )}
          </If>
        </Card>
        <Card title="连接状态">
          <If when={state()?.health}>
            {(h) => (
              <View>
                <Line name="网络" value={healthNames[h().network]} />
                <Line name="隧道" value={healthNames[h().tunnel]} />
                <Line name="注册" value={healthNames[h().registration]} />
                <Line name="媒体" value={healthNames[h().media]} />
                <Line name="推送" value={healthNames[h().push]} />
              </View>
            )}
          </If>
        </Card>
      </View>
      <View style={{ gap: 16, ...(wide() ? { flex: 1 } : {}) }}>
        <Card title="音频与偏好">
          <Button label="测试麦克风" disabled={!!current()} action={test} />
          <If when={mic()}>
            <Label small>{mic()}</Label>
          </If>
          <Button label="打开系统设置" action={() => attempt(() => host().openSettings())} />
          <Button
            label={"扬声器 · " + (output() || routeName(state()?.route ?? "Default"))}
            action={async () => {
              const r = await attempt(() => host().chooseOutput());
              if (!r) return;
              output.set(routeName(r));
              const c = current();
              if (c) await send({ type: "selectRoute", route: r, call_id: c.summary.call_id });
            }}
          />
          <Line name="外观" value={appearance()} />
          <View style={row}>
            <Each of={["系统", "浅色", "深色"] as const}>
              {(mode) => (
                <Button
                  grow
                  label={mode()}
                  selected={appearance() === mode()}
                  action={() => appearance.set(mode())}
                />
              )}
            </Each>
          </View>
          <If when={!phone}>
            <Label small>关闭窗口后仍可接听。使用应用菜单退出后将无法接听。</Label>
          </If>
        </Card>
        <Card title="诊断与账户">
          <Label small>导出前可查看报告范围。报告仅包含脱敏信息。</Label>
          <Button
            label="预览诊断范围"
            action={() => {
              notice.set("");
              void send({ type: "previewDiagnostics" });
            }}
          />
          <Button label="移除账户" disabled={!!current()} action={() => modal.set("移除")} />
        </Card>
      </View>
    </Scroll>
  );
}
export function Removal() {
  return (
    <Sheet title="移除账户">
      <Label>将移除此设备上的分机。您保留的原始配置文件不会被删除。</Label>
      <Button
        tone="danger"
        label="确认移除"
        disabled={!!current()}
        action={async () => {
          const a = state()?.account;
          if (a && (await send({ type: "removeAccount", account_id: a.account_id }))) dismiss();
        }}
      />
    </Sheet>
  );
}

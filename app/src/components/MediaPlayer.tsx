import { View, Image, Text, cleanup, computed, effect, signal } from "nsh";
import { current, host, state, theme as t, type MediaStatus } from "../state/store";
import { duration } from "../state/models";
import { CALL_ICONS, row } from "./Common";

let nextSession = 0;

export function MediaPlayer(p: { item: string; seconds: number }) {
  const status = signal<MediaStatus | null>(null);
  const error = signal("");
  const loading = () => status()?.state === "loading";
  const playing = () => status()?.state === "playing";
  const seconds = () => status()?.duration || p.seconds;
  const position = () => status()?.position || 0;
  const account = () => state()?.account?.account_id;
  const busy = () => !!current();
  let active = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function stop() {
    clearTimeout(timer);
    if (active) void host().media?.({ session: active, action: "stop" }).catch(() => {});
    active = 0;
    status.set(null);
  }

  // Ignore unrelated snapshot changes, including late transcript updates.
  const source = computed(() => JSON.stringify([p.item, account(), busy()]));
  effect(() => {
    source();
    error.set("");
    cleanup(stop);
  });

  async function request(action: "start" | "pause" | "resume" | "status") {
    const session = active;
    try {
      const result = await host().media?.({ session, action, account: account(), item: p.item });
      if (session !== active) return;
      if (!result) throw new Error();
      if (result.state === "ended") {
        stop();
        return;
      }
      status.set(result);
      clearTimeout(timer);
      if (result.state !== "paused" || action === "resume")
        timer = setTimeout(() => void request("status"), 250);
    } catch {
      if (session !== active) return;
      stop();
      error.set("无法播放，请检查连接和音频访问权限后重试");
    }
  }

  function toggle() {
    if (busy()) return;
    if (loading()) return stop();
    if (active) return void request(playing() ? "pause" : "resume");
    error.set("");
    active = ++nextSession;
    status.set({ state: "loading" });
    void request("start");
  }

  return (
    <View style={{ gap: 6 }}>
      <View style={{ ...row, padding: 12, borderRadius: 10, backgroundColor: t().tint }}>
        <View
          role="button"
          focusable={!busy()}
          accessibilityLabel={loading() ? "取消加载" : playing() ? "暂停" : status()?.state === "paused" ? "继续播放" : "播放"}
          accessibilityState={{ disabled: busy() }}
          disabled={busy()}
          onPress={toggle}
          style={{
            width: 36, height: 36, borderRadius: 8, alignItems: "center",
            justifyContent: "center", backgroundColor: "#0079bc", opacity: busy() ? 0.4 : 1,
          }}
          focusVisibleStyle={{ borderWidth: 2, borderColor: t().ink }}
          activeStyle={{ opacity: 0.68 }}
        >
          <If when={loading()} else={
            <Image src={playing() ? CALL_ICONS.pause : CALL_ICONS.play}
              style={{ width: 17, height: 17, tintColor: "#ffffff" }} />
          }>
            <Text style={{ color: "#ffffff", fontSize: 17 }}>×</Text>
          </If>
        </View>
        <Text style={{ color: t().ink, fontSize: 13 }}>
          {loading() ? "加载中…" : duration(Math.floor(position()))}
        </Text>
        <View style={{ flex: 1, height: 5, borderRadius: 3, backgroundColor: t().border }}>
          <View style={{
            height: 5, borderRadius: 3, backgroundColor: t().accent,
            width: `${Math.min(100, 100 * position() / (seconds() || 1))}%`,
          }} />
        </View>
        <Text style={{ color: t().secondary, fontSize: 13 }}>{duration(Math.round(seconds()))}</Text>
      </View>
      <If when={busy() || error()}>
        <Text style={{ color: t().secondary, fontSize: 13 }}>{busy() ? "通话期间无法播放" : error()}</Text>
      </If>
    </View>
  );
}

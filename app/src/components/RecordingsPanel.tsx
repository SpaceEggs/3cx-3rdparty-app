import { View, Scroll, Text, Image, windowSize } from "nsh";
import {
  theme as t,
  state,
  recordings,
  recordingsPermitted,
  recordingSelected,
  recordingQuery,
  recordingOnlyTranscribed,
  recordingTranscriptLoading,
  teamContacts,
  ready,
  current,
  dial,
  send,
  phone,
} from "../state/store";
import { contactMatch, dateTime, duration } from "../state/models";
import type { RecordingItem } from "../bridge/contracts";
import { Avatar, Button, CALL_ICONS, Field, Label, NAV_ICONS, row } from "./Common";

const peerName = (r: RecordingItem) => r.peer_name?.trim() || r.peer_number?.trim() || "未知号码";
const peerNumber = (r: RecordingItem) => r.peer_number?.trim() || "";
const hasNotes = (r: RecordingItem) =>
  !!r.summary?.trim() || !!r.transcript?.trim() || !!r.has_transcription;
const sameRecording = (a: string, b: RecordingItem) => a === b.id;
const contactFor = (r: RecordingItem) => teamContacts().find((c) => contactMatch(c, r.peer_number));

function evictLoading(id: string) {
  recordingTranscriptLoading.set(id);
  setTimeout(() => {
    if (recordingTranscriptLoading() === id) recordingTranscriptLoading.set("");
  }, 8000);
}

function selectRecording(r: RecordingItem) {
  recordingSelected.set(r.id);
  if (r.has_transcription && !r.transcript?.trim()) {
    evictLoading(r.id);
    void send({ type: "getRecordingTranscript", recording_id: r.id });
  } else {
    recordingTranscriptLoading.set("");
  }
}

function CircleButton(p: { icon: string; label: string; disabled?: boolean; action: () => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        width: 34,
        height: 34,
        borderRadius: 17,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: t().tint,
        opacity: p.disabled ? 0.38 : 1,
      }}
      activeStyle={{ opacity: 0.62 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={p.icon} style={{ width: 16, height: 16, tintColor: t().accent }} />
    </View>
  );
}

function CallActionButton(p: { label: string; disabled?: boolean; action: () => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={p.label}
      accessibilityState={{ disabled: p.disabled }}
      disabled={p.disabled}
      onPress={() => {
        if (!p.disabled) p.action();
      }}
      style={{
        ...row,
        height: 44,
        paddingHorizontal: 16,
        gap: 8,
        borderRadius: 10,
        borderWidth: 1,
        borderColor: t().border,
        backgroundColor: t().surface,
        opacity: p.disabled ? 0.45 : 1,
      }}
      activeStyle={{ opacity: 0.68 }}
      focusVisibleStyle={{ borderWidth: 2, borderColor: t().accent }}
    >
      <Image src={CALL_ICONS.phone} style={{ width: 17, height: 17, tintColor: t().accent }} />
      <Text style={{ color: t().ink, fontSize: 14, fontWeight: "600" }}>{p.label}</Text>
    </View>
  );
}

const filteredRecordings = () => {
  const query = recordingQuery().trim().toLowerCase();
  const onlyTranscribed = recordingOnlyTranscribed();
  return [...recordings()]
    .filter((r) => {
      if (onlyTranscribed && !hasNotes(r)) return false;
      if (!query) return true;
      return [r.peer_name, r.peer_number, r.summary, r.transcript]
        .filter(Boolean)
        .some((v) => v!.toLowerCase().includes(query));
    })
    .sort((a, b) => b.started_at_utc - a.started_at_utc);
};

function RecordingList(p: { narrow?: boolean }) {
  const items = filteredRecordings();
  return (
    <Scroll style={{ flex: 1 }} contentStyle={{ paddingVertical: 6 }}>
      <Each of={items}>
        {(item) => {
          const r = () => item();
          const name = () => peerName(r());
          const number = () => peerNumber(r());
          const active = () => sameRecording(recordingSelected(), r());
          const canCall = () => ready() && !current() && !!number();
          return (
            <View
              style={{
                ...row,
                minHeight: 76,
                paddingHorizontal: 12,
                paddingVertical: 8,
                gap: 10,
                backgroundColor: active() ? t().selected : "transparent",
              }}
            >
              <View
                role="button"
                focusable
                accessibilityLabel={name()}
                accessibilityState={{ selected: active() }}
                onPress={() => selectRecording(r())}
                style={{ ...row, flex: 1, gap: 10, minHeight: 58 }}
                activeStyle={{ opacity: 0.72 }}
              >
                <Avatar
                  uri={contactFor(r())?.avatar || state()?.peer_avatars?.[r().peer_number]}
                  fallback={name().slice(0, 1) || "☎"}
                  size={42}
                  tint
                />
                <View style={{ flex: 1, gap: 4 }}>
                  <View style={{ ...row, gap: 6 }}>
                    <Text
                      style={{
                        color: t().ink,
                        fontSize: 15,
                        fontWeight: "600",
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                        flexShrink: 1,
                      }}
                    >
                      {name()}
                    </Text>
                    <If when={!!number() && number() !== name()}>
                      <Text style={{ color: t().secondary, fontSize: 12 }}>{number()}</Text>
                    </If>
                  </View>
                  <View style={{ ...row, gap: 5 }}>
                    <Text
                      style={{
                        color: t().secondary,
                        fontSize: 12,
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {dateTime(r().started_at_utc)}
                    </Text>
                    <If when={hasNotes(r())}>
                      <Image
                        src={NAV_ICONS.doc}
                        style={{ width: 13, height: 13, tintColor: t().secondary }}
                      />
                    </If>
                  </View>
                </View>
              </View>
              <CircleButton
                icon={CALL_ICONS.phone}
                label={"拨打 " + name()}
                disabled={!canCall()}
                action={() => canCall() && void dial(number())}
              />
              <View
                role="button"
                focusable
                accessibilityLabel="查看录音详情"
                onPress={() => selectRecording(r())}
                style={{ width: 26, height: 34, alignItems: "center", justifyContent: "center" }}
                activeStyle={{ opacity: 0.62 }}
              >
                <Text style={{ color: t().secondary, fontSize: 20, fontWeight: "600" }}>⋯</Text>
              </View>
            </View>
          );
        }}
      </Each>
      <If when={!items.length}>
        <View style={{ alignItems: "center", paddingVertical: 30 }}>
          <Label small>{recordings().length ? "没有匹配的录音" : "暂无录音"}</Label>
        </View>
      </If>
    </Scroll>
  );
}

function Waveform() {
  const bars = Array.from({ length: 72 }, (_, i) => 7 + ((i * 37 + 13) % 23));
  return (
    <View
      style={{
        ...row,
        height: 56,
        paddingHorizontal: 14,
        gap: 2,
        borderRadius: 10,
        backgroundColor: t().tint,
        overflow: "hidden",
      }}
    >
      <View
        style={{
          width: 32,
          height: 32,
          borderRadius: 8,
          marginRight: 10,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: "#2684d9",
        }}
      >
        <Image src={CALL_ICONS.play} style={{ width: 14, height: 14, tintColor: "#ffffff" }} />
      </View>
      <View style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 2, overflow: "hidden" }}>
        <Each of={bars}>
          {(height) => (
            <View
              style={{
                width: 3,
                height: height(),
                borderRadius: 2,
                backgroundColor: t().secondary,
                opacity: 0.55,
              }}
            />
          )}
        </Each>
      </View>
    </View>
  );
}

function NoteBlock(p: { title: string; text: string }) {
  return (
    <View style={{ gap: 8 }}>
      <Text style={{ color: t().ink, fontSize: 15, fontWeight: "600" }}>{p.title}</Text>
      <View style={{ padding: 14, borderRadius: 10, backgroundColor: t().tint }}>
        <Text style={{ color: t().ink, fontSize: 14, lineHeight: 21 }}>
          {p.text}
        </Text>
      </View>
    </View>
  );
}

function RecordingDetail(p: { item: RecordingItem; narrow?: boolean }) {
  const r = () => p.item;
  const name = () => peerName(r());
  const number = () => peerNumber(r());
  const summary = () => r().summary?.trim() || "";
  const transcript = () => r().transcript?.trim() || "";
  const loading = () =>
    !!r().has_transcription &&
    !transcript() &&
    recordingTranscriptLoading() === r().id;
  const canCall = () => ready() && !current() && !!number();
  return (
    <Scroll style={{ flex: 1 }} contentStyle={{ padding: 18, gap: 14, paddingBottom: 24 }}>
      <View style={{ ...row, justifyContent: "space-between" }}>
        <If when={!!p.narrow} else={<View />}>
          <Button label="‹ 返回" action={() => recordingSelected.set("")} />
        </If>
        <View
          role="button"
          focusable
          accessibilityLabel="关闭详情"
          onPress={() => recordingSelected.set("")}
          style={{ width: 32, height: 32, borderRadius: 16, alignItems: "center", justifyContent: "center" }}
          activeStyle={{ opacity: 0.62 }}
        >
          <Text style={{ color: t().secondary, fontSize: 18 }}>✕</Text>
        </View>
      </View>
      <View style={{ ...row, alignItems: "flex-start", gap: 14 }}>
        <Avatar
          uri={contactFor(r())?.avatar || state()?.peer_avatars?.[r().peer_number]}
          fallback={name().slice(0, 1) || "☎"}
          size={64}
        />
        <View style={{ flex: 1, gap: 4 }}>
          <Text style={{ color: t().ink, fontSize: 20, fontWeight: "bold", numberOfLines: 2 }}>
            {name()}
          </Text>
          <If when={!!number()}>
            <Text style={{ color: t().secondary, fontSize: 13 }}>
              {contactFor(r())?.extension ? "分机 " + contactFor(r())!.extension : "号码 " + number()}
            </Text>
          </If>
        </View>
      </View>
      <View style={{ ...row, gap: 10 }}>
        <CallActionButton
          label="拨打"
          disabled={!canCall()}
          action={() => {
            if (canCall()) void dial(number());
          }}
        />
      </View>
      <View style={{ height: 1, backgroundColor: t().border, marginVertical: 2 }} />
      <View style={{ gap: 8 }}>
        <View style={{ ...row, justifyContent: "space-between" }}>
          <Text style={{ color: t().ink, fontSize: 17, fontWeight: "600" }}>录音</Text>
          <Text style={{ color: t().secondary, fontSize: 12 }}>
            {dateTime(r().started_at_utc) + (r().duration_sec ? " · " + duration(r().duration_sec) : "")}
          </Text>
        </View>
        <Waveform />
      </View>
      <If when={!!summary()}>
        <NoteBlock title="总结" text={summary()} />
      </If>
      <If when={!!transcript()}>
        <NoteBlock title="转写" text={transcript()} />
      </If>
      <If when={!summary() && !transcript()}>
        <View style={{ padding: 14, borderRadius: 10, backgroundColor: t().tint }}>
          <Text style={{ color: t().secondary, fontSize: 13 }}>
            {loading()
              ? "正在加载转写…"
              : r().has_transcription
                ? "暂无转写内容"
                : "该录音暂无转写和总结"}
          </Text>
        </View>
      </If>
    </Scroll>
  );
}

function DetailPlaceholder() {
  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", padding: 24, gap: 8 }}>
      <Label small>选择一条录音查看总结与转写</Label>
    </View>
  );
}

export function RecordingsPanel() {
  if (!recordingsPermitted()) {
    return (
      <View style={{ ...t().panel, flex: 1, alignItems: "center", justifyContent: "center", padding: 24 }}>
        <Label small>当前分机没有录音权限</Label>
      </View>
    );
  }
  const wide = () => !phone && windowSize().width >= 900;
  const selected = () => recordings().find((r) => sameRecording(recordingSelected(), r));
  const filterLabel = () => (recordingOnlyTranscribed() ? "有转写" : "全部录音");
  return (
    <View style={{ ...t().panel, flex: 1, overflow: "hidden" }}>
      <View style={{ padding: 16, gap: 10, borderBottomWidth: 1, borderColor: t().border }}>
        <Text style={{ color: t().ink, fontSize: 24, fontWeight: "bold" }}>录音</Text>
        <View style={{ ...row, gap: 8 }}>
          <View style={{ flex: 1 }}>
            <Field
              label="搜索录音..."
              value={recordingQuery()}
              change={recordingQuery.set}
            />
          </View>
          <Button
            label={filterLabel()}
            selected={recordingOnlyTranscribed()}
            action={() => recordingOnlyTranscribed.set(!recordingOnlyTranscribed())}
          />
        </View>
      </View>
      <If
        when={wide()}
        else={
          <If
            when={selected()}
            else={<RecordingList narrow />}
          >
            {(item) => <RecordingDetail item={item()} narrow />}
          </If>
        }
      >
        <View style={{ flex: 1, flexDirection: "row" }}>
          <View
            style={{
              width: 380,
              flexShrink: 0,
              borderRightWidth: 1,
              borderColor: t().border,
            }}
          >
            <RecordingList />
          </View>
          <View style={{ flex: 1 }}>
            <If when={selected()} else={<DetailPlaceholder />}>
              {(item) => <RecordingDetail item={item()} />}
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

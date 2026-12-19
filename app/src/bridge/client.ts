import type { UiCommand, UiResponse, UiEvent, UiSnapshot, EngineEvent } from "./contracts";

type WithoutId<T> = T extends unknown ? Omit<T, "request_id"> : never;
export type Command = WithoutId<UiCommand>;
export interface Transport {
  dispatch_ui_json(json: string): string | Promise<string>;
  events_since(revision: number): Promise<UiEvent[]>;
}

let sequence = 0;
const session = Date.now().toString(36) + "-" + Math.random().toString(36).slice(2);
function wire(command: Command): UiCommand {
  switch (command.type) {
    case "listHistory":
    case "getSnapshot":
    case "previewDiagnostics":
    case "exportDiagnostics":
      return command;
    default:
      return { ...command, request_id: session + "-" + ++sequence };
  }
}

export function reduceEvent(s: UiSnapshot, { revision, payload: e }: UiEvent): UiSnapshot {
  const next = { ...s, revision };
  switch (e.type) {
    case "accountChanged": {
      const sameAccount = !!e.account && e.account.account_id === s.account?.account_id;
      return sameAccount
        ? { ...next, account: e.account }
        : {
            ...next,
            account: e.account,
            profile_labels: {},
            avatar: null,
            peer_avatars: {},
            peer_names: {},
            contacts: [],
            contact_groups: [],
            voicemails: [],
            recordings: [],
            recordings_permitted: false,
            recordings_hint: false,
            quality_reports: {},
          };
    }
    case "accountsChanged":
      return { ...next, accounts: e.accounts };
    case "contactsChanged":
      return { ...next, contacts: e.contacts, contact_groups: e.groups };
    case "voicemailsChanged":
      return { ...next, voicemails: e.items };
    case "recordingsChanged":
      return { ...next, recordings: e.items, recordings_permitted: e.permitted, recordings_hint: false };
    case "qualityReportsChanged":
      return { ...next, quality_reports: e.reports };
    case "previewChanged":
      return { ...next, preview: e.preview };
    case "reachabilityChanged":
      return { ...next, health: e.health, profile: e.profile, profile_labels: e.profile_labels ?? {}, status: e.status };
    case "callChanged":
      return {
        ...next,
        calls: [...s.calls.filter((c) => c.summary.call_id !== e.call.summary.call_id), e.call],
      };
    case "callEnded":
      return { ...next, calls: s.calls.filter((c) => c.summary.call_id !== e.call_id) };
    case "mediaChanged":
      return { ...next, route: e.route };
    case "historyChanged":
      return { ...next, missed_count: e.missed_count };
    case "avatarsChanged":
      return {
        ...next,
        avatar: e.avatar ?? null,
        peer_avatars: e.peer_avatars ?? {},
        peer_names: e.peer_names ?? {},
      };
    case "transferChanged":
      return {
        ...next,
        calls: s.calls.map((c) =>
          c.summary.call_id !== e.orig_call_id
            ? c
            : {
                ...c,
                summary: {
                  ...c.summary,
                  transfer_state: e.state,
                  consult_call_id:
                    e.state === "Consulting" || e.state === "Completing" ? e.consult_call_id : null,
                },
              },
        ),
      };
    case "actionFailed":
      return next;
  }
}

export class SoftphoneBridgeClient {
  private current?: UiSnapshot;
  private recovery?: Promise<UiSnapshot>;
  constructor(
    private transport: Transport,
    private publish: (s: UiSnapshot, e?: EngineEvent) => void = () => {},
  ) {}
  get revision() {
    return this.current?.revision ?? 0;
  }
  async dispatch(command: Command): Promise<UiResponse> {
    const result: UiResponse = JSON.parse(
      await this.transport.dispatch_ui_json(JSON.stringify(wire(command))),
    );
    if (result.type === "snapshot" && result.snapshot.revision >= this.revision) {
      this.current = result.snapshot;
      this.publish(result.snapshot);
    }
    return result;
  }
  getSnapshot(): Promise<UiSnapshot> {
    return (this.recovery ??= this.dispatch({ type: "getSnapshot" })
      .then((r) => {
        if (r.type !== "snapshot" || !this.current) throw Error("Snapshot unavailable");
        return this.current;
      })
      .finally(() => {
        this.recovery = undefined;
      }));
  }
  async receive(event: UiEvent) {
    if (event.revision <= this.revision) return;
    if (!this.current || event.revision !== this.revision + 1 || event.payload.type === "accountChanged")
      await this.getSnapshot();
    if (event.revision <= this.revision) return;
    if (!this.current || event.revision !== this.revision + 1) throw Error("Revision gap");
    this.current = reduceEvent(this.current, event);
    this.publish(this.current, event.payload);
  }
  async poll() {
    if (!this.current) {
      await this.getSnapshot();
      return;
    }
    try {
      const events = await this.transport.events_since(this.revision);
      for (const event of events) {
        if (
          event.revision > this.revision &&
          this.current &&
          event.revision === this.revision + 1 &&
          event.payload.type !== "accountChanged"
        ) {
          this.current = reduceEvent(this.current, event);
          this.publish(this.current, event.payload);
        } else {
          await this.receive(event);
        }
      }
    } catch {
      await this.getSnapshot();
    }
  }
}

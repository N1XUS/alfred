// i18n: strict
// Recursive visual editor for automation / script steps: triggers, conditions (incl. and / or / not) and
// actions (incl. choose, if / then / else, repeat, parallel, wait_template, variables, stop).
// Edits are merged into the existing step object, so fields the form does not know survive a round trip.
// Unknown step types fall back to a JSON editor.
import { NumInput, TimeInput } from "./DateTimeInputs.tsx";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { Pick } from "./Pick.tsx";
import { Switch } from "@rivetjs/ui/switch";
import { TextArea } from "@rivetjs/ui/textarea";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { CHIP_ROW, CHIP_SOLID } from "./toggleClasses.ts";
import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import type { Condition, Dict, ServiceDesc, Trigger } from "../api/types.ts";
import { entityIds } from "../api/ws.ts";
import { actionType, describeAction, describeCondition, describeTrigger, triggerPlatform } from "../pages/automationText.ts";
import { FIELD } from "./common.tsx";
import { Tip } from "./Tip.tsx";
import { DeviceStep } from "./DeviceStep.tsx";
import { SuggestInput, type Suggestion } from "./SuggestInput.tsx";
import { durationText, weekday } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";

export type StepKind = "trigger" | "condition" | "action";
type Item = { value: string; label: string };

/** Step types per kind, in menu order; labels are `automations.step.<kind>.<type>`. */
const KINDS: Record<StepKind, string[]> = {
  trigger: ["device", "state", "numeric_state", "time", "time_pattern", "sun", "event", "webhook", "start", "template", "mqtt", "zone", "tag", "conversation"],
  condition: ["device", "state", "numeric_state", "time", "sun", "template", "and", "or", "not"],
  action: [
    "device",
    "service",
    "delay",
    "notify",
    "scene",
    "event",
    "ai",
    "condition",
    "if",
    "choose",
    "repeat",
    "sequence",
    "parallel",
    "wait_template",
    "wait_for_trigger",
    "variables",
    "stop",
    "set_conversation_response",
    "other",
  ],
};
/** Menu items of a step kind (call while rendering: the labels follow the language). */
const kindItems = (kind: StepKind): Item[] => KINDS[kind].map((value) => ({ value, label: t(`automations.step.${kind}.${value}`) }));

function stepType(kind: StepKind, v: Dict): string {
  if (kind === "trigger") return triggerPlatform(v);
  if (kind === "condition") return String(v.condition ?? "state");
  return actionType(v);
}

/** Webhook ids shorter than this (≈ 128 bits) are guessable; the hub generates 22-char ids too. */
const STRONG_WEBHOOK_ID = 22;

/** A new webhook id: 16 random bytes, base64url (call from a handler, never in a render). */
export function newWebhookId(): string {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return btoa(String.fromCharCode(...b))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

function stepDefaults(kind: StepKind, type: string, prev: Dict = {}): Dict {
  const d = baseDefaults(kind, type, prev);
  // Keep the trigger key style of the step being changed (HA 2024.10+ `trigger:` vs older `platform:`).
  if (kind === "trigger" && "trigger" in prev && "platform" in d) {
    const { platform, ...rest } = d;
    return { trigger: platform, ...rest };
  }
  return d;
}

function baseDefaults(kind: StepKind, type: string, prev: Dict): Dict {
  const entity = typeof prev.entity_id === "string" || Array.isArray(prev.entity_id) ? prev.entity_id : "";
  if (type === "device") {
    const dev = typeof prev.device_id === "string" ? { device_id: prev.device_id } : {};
    if (kind === "trigger") return { platform: "device", ...dev };
    if (kind === "condition") return { condition: "device", ...dev };
    return { device_id: typeof prev.device_id === "string" ? prev.device_id : "", type: "" };
  }
  if (kind === "trigger") {
    switch (type) {
      case "state":
        return { platform: type, entity_id: entity, to: "" };
      case "numeric_state":
        return { platform: type, entity_id: entity };
      case "time":
        return { platform: type, at: "07:00:00" };
      case "time_pattern":
        return { platform: type, minutes: "/5" };
      case "sun":
        return { platform: type, event: "sunset" };
      case "event":
        return { platform: type, event_type: "" };
      case "webhook":
        return {
          platform: type,
          webhook_id: newWebhookId(),
          local_only: true,
        };
      case "template":
        return { platform: type, value_template: "" };
      case "mqtt":
        return { platform: type, topic: "" };
      case "zone":
        return { platform: type, entity_id: entity, zone: "zone.home", event: "enter" };
      case "tag":
        return { platform: type, tag_id: "" };
      case "conversation":
        return { platform: type, command: [] };
      default:
        return { platform: type };
    }
  }
  if (kind === "condition") {
    switch (type) {
      case "state":
        return { condition: type, entity_id: entity, state: "on" };
      case "numeric_state":
        return { condition: type, entity_id: entity };
      case "time":
        return { condition: type, after: "08:00", before: "22:00" };
      case "sun":
        return { condition: type, after: "sunset" };
      case "and":
      case "or":
      case "not":
        return {
          condition: type,
          conditions: Array.isArray(prev.conditions) ? prev.conditions : [],
        };
      default:
        return { condition: "template", value_template: "" };
    }
  }
  switch (type) {
    case "service":
      return { service: "light.turn_on", target: { entity_id: "" } };
    case "delay":
      return { delay: "00:00:30" };
    case "notify":
      return { notify: "" };
    case "scene":
      return { scene: "" };
    case "event":
      return { event: "", event_data: {} };
    case "ai":
      return { ai: "" };
    case "condition":
      return { condition: "state", entity_id: "", state: "on" };
    case "if":
      return { if: [], then: [], else: [] };
    case "choose":
      return { choose: [{ conditions: [], sequence: [] }], default: [] };
    case "repeat":
      return { repeat: { count: 2, sequence: [] } };
    case "sequence":
      return { sequence: [] };
    case "parallel":
      return { parallel: [] };
    case "wait_template":
      return { wait_template: "", timeout: "00:01:00" };
    case "wait_for_trigger":
      return { wait_for_trigger: [], timeout: "00:01:00" };
    case "variables":
      return { variables: {} };
    case "stop":
      return { stop: "" };
    case "set_conversation_response":
      return { set_conversation_response: "" };
    default:
      return { wait_template: "" };
  }
}

const FREEFORM = new Set(["data", "event_data", "variables", "fields", "attributes", "entities"]);

/** Drop empty strings / undefined recursively (not inside free-form payloads) so saved JSON stays tidy. */
export function cleanStep<T>(v: T): T {
  if (Array.isArray(v)) return v.map((x) => cleanStep(x)) as T;
  if (!v || typeof v !== "object") return v;
  const out: Dict = {};
  for (const [k, x] of Object.entries(v as Dict)) {
    if (x === "" || x === undefined) continue;
    if (FREEFORM.has(k)) {
      out[k] = x;
      continue;
    }
    const c = cleanStep(x);
    if (k === "target" && c && typeof c === "object" && !Array.isArray(c) && !Object.keys(c).length) continue;
    out[k] = c;
  }
  return out as T;
}

// ---------- shared datalists (entity ids, services) ----------

const services = signal<ServiceDesc[]>([]);
let servicesRequested = false;

/** Suggestions for step fields: entity ids and services (were `<datalist>`s). */
const entitySuggestions = computed(() => entityIds().map((id) => ({ id })));
const serviceSuggestions = computed(() => services().map((x) => ({ id: `${x.domain}.${x.service}`, label: x.name })));
const SUGGESTIONS: Record<string, () => readonly Suggestion[]> = {
  "alfred-entity-ids": entitySuggestions,
  "alfred-services": serviceSuggestions,
};

/** Render once per page that uses step editors: loads the service list for the suggestions. */
export function StepDatalists() {
  clientEffect(() => {
    if (servicesRequested) return;
    servicesRequested = true;
    api.services().then(
      (s) => services.set(s),
      () => {
        servicesRequested = false;
      },
    );
  });
  return null;
}

// ---------- list with stable keys ----------

let uidCounter = 0;
const newUid = () => `s${++uidCounter}`;

/** Stable keys for a list edited only through `move` / `remove` / `add` (keeps per-row local state on reorder). */
function useKeys(length: number) {
  const keys = signal<string[]>(Array.from({ length }, newUid));
  return {
    keys,
    add: () => keys.update((k) => [...k, newUid()]),
    remove: (i: number) => keys.update((k) => k.filter((_, j) => j !== i)),
    move: (i: number, j: number) =>
      keys.update((k) => {
        const c = [...k];
        [c[i], c[j]] = [c[j], c[i]];
        return c;
      }),
  };
}

function moveIn<T>(list: T[], i: number, j: number): T[] {
  if (j < 0 || j >= list.length) return list;
  const c = [...list];
  [c[i], c[j]] = [c[j], c[i]];
  return c;
}

export function StepList(props: {
  kind: StepKind;
  value: () => Dict[];
  onChange: (v: Dict[]) => void;
  addLabel?: string;
  /** Nested lists render slimmer cards. */
  nested?: boolean;
  emptyText?: string;
}) {
  const k = useKeys(untrack(props.value).length);
  const list = () => props.value() ?? [];
  const add = () => {
    k.add();
    props.onChange([...list(), stepDefaults(props.kind, KINDS[props.kind][0])]);
  };
  return (
    <div class="flex flex-col gap-2.5">
      {props.nested && !list().length && props.emptyText && <p class="text-xs text-muted">{props.emptyText}</p>}
      <For each={k.keys()} by={(key) => key}>
        {(key) => {
          const index = computed(() => k.keys().indexOf(key()));
          return (
            <StepCard
              kind={props.kind}
              index={index()}
              count={list().length}
              nested={!!props.nested}
              value={() => list()[index()] ?? {}}
              onChange={(v) => props.onChange(list().map((x, j) => (j === index() ? v : x)))}
              onMove={(dir) => {
                const i = index();
                const j = i + dir;
                if (j < 0 || j >= list().length) return;
                k.move(i, j);
                props.onChange(moveIn(list(), i, j));
              }}
              onRemove={() => {
                const i = index();
                k.remove(i);
                props.onChange(list().filter((_, j) => j !== i));
              }}
            />
          );
        }}
      </For>
      <div>
        <Button size="sm" variant={props.nested ? "ghost" : "secondary"} onPress={add}>
          <Icon icon={Plus} size={14} />
          {props.addLabel ?? (props.kind === "trigger" ? t("automations.step.add_trigger") : props.kind === "condition" ? t("automations.step.add_condition") : t("automations.step.add_action"))}
        </Button>
      </div>
    </div>
  );
}

function StepCard(props: {
  kind: StepKind;
  index: number;
  count: number;
  nested: boolean;
  value: () => Dict;
  onChange: (v: Dict) => void;
  onMove: (dir: -1 | 1) => void;
  onRemove: () => void;
}) {
  const type = computed(() => stepType(props.kind, props.value()));
  const items = computed(() => {
    const base = kindItems(props.kind);
    return base.some((k) => k.value === type()) ? base : [...base, { value: type(), label: type() }];
  });
  const summary = computed(() => {
    const v = props.value();
    if (props.kind === "trigger") return describeTrigger(v as Trigger);
    if (props.kind === "condition") return describeCondition(v as Condition);
    return describeAction(v);
  });
  const patch = (p: Dict) => props.onChange({ ...props.value(), ...p });

  return (
    <div class={["rounded-2xl border border-separator bg-surface shadow-xs", props.nested ? "p-3" : "p-4"]}>
      <div class="mb-3 flex flex-wrap items-center gap-2">
        <span class="flex size-6 items-center justify-center rounded-full bg-default text-xs font-semibold text-muted">{props.index + 1}</span>
        <Pick
          variant={FIELD}
          aria-label={t("automations.step.type")}
          class="min-w-[11rem]"
          items={items()}
          value={type()}
          onChange={(x: string) => props.onChange(stepDefaults(props.kind, x, props.value()))}
        />
        <span class="hidden min-w-0 flex-1 truncate text-xs text-muted sm:block">{summary()}</span>
        <div class="ms-auto flex items-center gap-1">
          <Tip label={t("automations.entity.move_up")}>
            <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.entity.move_up")} isDisabled={props.index === 0} onPress={() => props.onMove(-1)}>
              <Icon icon={ArrowUp} size={14} />
            </Button>
          </Tip>
          <Tip label={t("automations.step.move_down")}>
            <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.step.move_down")} isDisabled={props.index >= props.count - 1} onPress={() => props.onMove(1)}>
              <Icon icon={ArrowDown} size={14} />
            </Button>
          </Tip>
          <Tip label={t("automations.step.remove")}>
            <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.step.remove")} onPress={props.onRemove}>
              <Icon icon={Trash2} size={14} />
            </Button>
          </Tip>
        </div>
      </div>
      {() => {
        const ty = type();
        // Re-create the form only when the step type changes (keeps focus while typing).
        return untrack(() => <StepFields kind={props.kind} type={ty} value={props.value} patch={patch} replace={props.onChange} />);
      }}
    </div>
  );
}

/** Indented block holding a nested step list. */
function Nested(props: { label: string; hint?: string; children?: unknown }) {
  return (
    <div class="flex flex-col gap-2 border-s-2 border-separator ps-3">
      <p class="text-xs font-semibold uppercase tracking-wide text-muted">
        {props.label}
        {props.hint && <span class="ms-1 font-normal normal-case">{props.hint}</span>}
      </p>
      {props.children as never}
    </div>
  );
}

const arr = (x: unknown): Dict[] => (Array.isArray(x) ? (x as Dict[]) : []);

function StepFields(props: { kind: StepKind; type: string; value: () => Dict; patch: (p: Dict) => void; replace: (v: Dict) => void }) {
  const v = props.value;
  const fieldId = (k: string) => `f${newUid()}-${k}`;
  const str = (k: string) => () => {
    const x = v()[k];
    if (x && typeof x === "object" && !Array.isArray(x)) return durationText(x);
    return Array.isArray(x) ? x.join(", ") : x === undefined || x === null ? "" : String(x);
  };
  // The time field yields HH:MM; the contract's trigger time is HH:MM:SS.
  const setStr = (k: string) => (s: string) => props.patch({ [k]: k === "at" && /^\d\d:\d\d$/.test(s) ? `${s}:00` : s });
  const setList = (k: string) => (s: string) => {
    const parts = s
      .split(",")
      .map((x) => x.trim())
      .filter(Boolean);
    props.patch({ [k]: parts.length > 1 ? parts : s.trim() });
  };
  const setNum = (k: string) => (s: string) =>
    props.patch({
      [k]: s.trim() === "" || Number.isNaN(Number(s)) ? undefined : Number(s),
    });

  const F = (p: {
    k: string;
    label: string;
    placeholder?: string;
    type?: string;
    list?: string;
    entity?: boolean;
    num?: boolean;
    wide?: boolean;
    multi?: boolean;
  }) => (
    <Field
      id={fieldId(p.k)}
      label={p.label}
      placeholder={p.placeholder}
      type={p.type}
      list={p.list ?? (p.entity ? "alfred-entity-ids" : undefined)}
      value={str(p.k)}
      onChange={p.num ? setNum(p.k) : p.entity || p.multi ? setList(p.k) : setStr(p.k)}
      wide={p.wide}
    />
  );
  const grid = "grid gap-3 sm:grid-cols-2";
  const jsonFallback = () => (
    <div class="flex flex-col gap-2">
      <p class="text-xs text-muted">{t("automations.step.no_form")}</p>
      <JsonField label={t("automations.step.json")} rows={8} value={v()} onChange={(x) => x && typeof x === "object" && !Array.isArray(x) && props.replace(x as Dict)} />
    </div>
  );

  // ----- conditions (also used inline as an action step) -----
  const conditionFields = (type: string) => {
    switch (type) {
      case "device":
        return <DeviceStep kind="condition" value={v} replace={props.replace} patch={props.patch} />;
      case "state":
        return (
          <div class={grid}>
            <F k="entity_id" label={t("automations.entity.label")} entity placeholder="person.alex" />
            <F k="state" label={t("automations.step.state_any")} multi placeholder="home" />
          </div>
        );
      case "numeric_state":
        return (
          <div class={grid}>
            <F k="entity_id" label={t("automations.entity.label")} entity placeholder="sensor.temperature" wide />
            <F k="above" label={t("automations.step.above")} num type="number" />
            <F k="below" label={t("automations.step.below")} num type="number" />
          </div>
        );
      case "time":
        return (
          <div class="flex flex-col gap-3">
            <div class={grid}>
              <F k="after" label={t("automations.step.after")} type="time" />
              <F k="before" label={t("automations.step.before")} type="time" />
            </div>
            <Weekdays value={(v().weekday as string[] | undefined) ?? []} onChange={(w) => props.patch({ weekday: w.length ? w : undefined })} />
          </div>
        );
      case "sun":
        return (
          <div class={grid}>
            {(["after", "before"] as const).map((k) => (
              <Pick
                variant={FIELD}
                label={k === "after" ? t("automations.step.after") : t("automations.step.before")}
                items={[
                  { value: "", label: "–" },
                  { value: "sunrise", label: t("automations.step.sunrise") },
                  { value: "sunset", label: t("automations.step.sunset") },
                ]}
                value={str(k)()}
                onChange={(x: string) => props.patch({ [k]: x || undefined })}
              />
            ))}
          </div>
        );
      case "template":
        return <TemplateField value={str("value_template")()} onChange={setStr("value_template")} />;
      case "and":
      case "or":
      case "not":
        return (
          <Nested label={type === "and" ? t("automations.step.all_of") : type === "or" ? t("automations.step.any_of") : t("automations.step.none_of")}>
            <StepList
              kind="condition"
              nested
              value={() => arr(v().conditions)}
              onChange={(l) => props.patch({ conditions: l })}
              emptyText={t("automations.step.no_conditions")}
            />
          </Nested>
        );
      default:
        return jsonFallback();
    }
  };

  if (props.type === "device") return <DeviceStep kind={props.kind} value={v} replace={props.replace} patch={props.patch} />;
  if (props.kind === "condition") return conditionFields(props.type);

  if (props.kind === "trigger") {
    switch (props.type) {
      case "state":
        return (
          <div class={grid}>
            <F k="entity_id" label={t("automations.entity.label")} entity placeholder="binary_sensor.motion" wide />
            <F k="from" label={t("automations.step.from")} placeholder="off" />
            <F k="to" label={t("automations.step.to")} placeholder="on" />
            <F k="for" label={t("automations.step.for")} placeholder="00:01:00" />
          </div>
        );
      case "numeric_state":
        return (
          <div class={grid}>
            <F k="entity_id" label={t("automations.entity.label")} entity placeholder="sensor.temperature" wide />
            <F k="above" label={t("automations.step.above")} num type="number" />
            <F k="below" label={t("automations.step.below")} num type="number" />
          </div>
        );
      case "time":
        return (
          <div class={grid}>
            <F k="at" label={t("automations.step.at")} type="time" />
          </div>
        );
      case "time_pattern":
        return (
          <div class="grid gap-3 sm:grid-cols-3">
            <F k="hours" label={t("automations.step.hours")} placeholder="*" />
            <F k="minutes" label={t("automations.step.minutes")} placeholder="/5" />
            <F k="seconds" label={t("automations.step.seconds")} placeholder="0" />
          </div>
        );
      case "sun":
        return (
          <div class={grid}>
            <Pick
              variant={FIELD}
              label={t("automations.step.event")}
              items={[
                { value: "sunset", label: t("automations.step.sunset") },
                { value: "sunrise", label: t("automations.step.sunrise") },
              ]}
              value={str("event")()}
              onChange={setStr("event")}
            />
            <F k="offset" label={t("automations.step.offset")} placeholder="-00:30:00" />
          </div>
        );
      case "event":
        return (
          <div class={grid}>
            {/* i18n-ignore: event type example */}
            <F k="event_type" label={t("automations.step.event_type")} placeholder="my_event" />
            <JsonField label={t("automations.step.event_data")} value={v().event_data ?? {}} onChange={(x) => props.patch({ event_data: x })} />
          </div>
        );
      case "webhook":
        return (
          <div class="flex flex-col gap-2">
            <F k="webhook_id" label={t("automations.step.webhook_id")} />
            <p class="text-xs text-muted">
              {t("automations.step.webhook_hint", { json: "trigger.json" })}{" "}
              {/* i18n-ignore: path */}
              <code class="rounded bg-default px-1 py-0.5 font-mono">api/webhook/{str("webhook_id")()}</code>
            </p>
            {str("webhook_id")().length < STRONG_WEBHOOK_ID && (
              <div class="flex flex-wrap items-center gap-2 text-xs text-warning">
                <span>{t("automations.step.webhook_weak")}</span>
                <Button size="sm" variant="secondary" onPress={() => props.patch({ webhook_id: newWebhookId() })}>
                  {t("automations.step.webhook_regenerate")}
                </Button>
              </div>
            )}
            <Switch
              size="sm"
              isSelected={() => v().local_only === true}
              onChange={(on: boolean) => props.patch({ local_only: on })}
              label={t("automations.step.webhook_local_only")}
            />
            <Switch
              size="sm"
              isSelected={() => Array.isArray(v().allowed_methods) && (v().allowed_methods as string[]).some((m) => String(m).toUpperCase() === "GET")}
              onChange={(on: boolean) => props.patch({ allowed_methods: on ? ["POST", "PUT", "GET"] : undefined })}
              label={t("automations.step.webhook_allow_get")}
            />
          </div>
        );
      case "start":
      case "homeassistant":
        return <p class="text-sm text-muted">{t("automations.step.runs_at_start")}</p>;
      case "template":
        return <TemplateField value={str("value_template")()} onChange={setStr("value_template")} />;
      case "mqtt":
        return (
          <div class={grid}>
            {/* i18n-ignore: MQTT topic example */}
            <F k="topic" label={t("automations.step.topic")} placeholder="zigbee2mqtt/button" />
            <F k="payload" label={t("automations.step.payload")} placeholder="single" />
          </div>
        );
      case "zone":
        return (
          <div class={grid}>
            <F k="entity_id" label={t("automations.step.person")} entity placeholder="person.alex" wide />
            <F k="zone" label={t("automations.step.zone")} entity placeholder="zone.home" />
            <Pick
              variant={FIELD}
              label={t("automations.step.event")}
              items={[
                { value: "enter", label: t("automations.step.enters") },
                { value: "leave", label: t("automations.step.leaves") },
              ]}
              value={str("event")() || "enter"}
              onChange={setStr("event")}
            />
          </div>
        );
      case "tag":
        return (
          <div class="flex flex-col gap-2">
            <div class={grid}>
              {/* i18n-ignore: tag id example */}
              <F k="tag_id" label={t("automations.step.tag_id")} multi placeholder="A7-6B-90-5F" />
              <F k="device_id" label={t("automations.step.scanner")} multi />
            </div>
            <p class="text-xs text-muted">
              {t("automations.step.tag_hint", { event: "tag_scanned", request: "POST api/events/tag_scanned", body: '{ "tag_id": … }' })}
            </p>
          </div>
        );
      case "conversation": {
        // Local text: the saved list drops blank lines, which would fight the cursor while typing.
        const lines = signal(
          untrack(() => {
            const c = v().command;
            return Array.isArray(c) ? c.join("\n") : c ? String(c) : "";
          }),
        );
        return (
          <div class="flex flex-col gap-1">
            <span class="text-xs font-medium">{t("automations.step.sentences_label")}</span>
            <TextArea
              variant={FIELD}
              aria-label={t("automations.step.sentences")}
              class="min-h-[4.5rem] w-full font-mono text-xs"
              spellCheck={false}
              placeholder={t("automations.step.sentences_placeholder", { album: "{album}", artist: "{artist}" })}
              value={lines}
              onInput={(e) => {
                lines.set(e.currentTarget.value);
                props.patch({
                  command: e.currentTarget.value
                    .split("\n")
                    .map((x) => x.trim())
                    .filter(Boolean),
                });
              }}
            />
            <p class="text-xs text-muted">
              {t("automations.step.sentences_hint")}{" "}
              {/* i18n-ignore: sentence syntax */}
              <code class="font-mono">[optional]</code>,{" "}
              {/* i18n-ignore: sentence syntax */}
              <code class="font-mono">(a|b)</code>, <code class="font-mono">{"{slot}"}</code> → <code class="font-mono">{"{{ trigger.slots.slot }}"}</code>.
            </p>
          </div>
        );
      }
      default:
        return jsonFallback();
    }
  }

  // ----- actions -----
  const timeoutFields = () => (
    <div class={grid}>
      <F k="timeout" label={t("automations.step.timeout")} placeholder="00:01:00" />
      <div class="flex items-end pb-1">
        <Switch
          size="sm"
          isSelected={() => v().continue_on_timeout !== false}
          onChange={(on: boolean) => props.patch({ continue_on_timeout: on ? undefined : false })}
          label={t("automations.step.continue_on_timeout")}
        />
      </div>
    </div>
  );
  switch (props.type) {
    case "service": {
      const target = () => ((v().target as Dict | undefined) ?? {}) as Dict;
      const targetStr = (k: string) => {
        const x = target()[k];
        return Array.isArray(x) ? x.join(", ") : x ? String(x) : "";
      };
      const setTarget = (k: string) => (s: string) => {
        const parts = s
          .split(",")
          .map((x) => x.trim())
          .filter(Boolean);
        props.patch({
          target: {
            ...target(),
            [k]: parts.length > 1 ? parts : s.trim() || undefined,
          },
        });
      };
      return (
        <div class={grid}>
          <F k="service" label={t("automations.step.service")} list="alfred-services" placeholder="light.turn_on" />
          <Field
            id={fieldId("target-entity")}
            label={t("automations.step.target_entities")}
            list="alfred-entity-ids"
            // i18n-ignore: entity ids
            placeholder="light.kitchen, light.hall"
            value={() => targetStr("entity_id")}
            onChange={setTarget("entity_id")}
          />
          <Field
            id={fieldId("target-area")}
            label={t("automations.step.target_area")}
            // i18n-ignore: area id
            placeholder="living_room"
            value={() => targetStr("area_id")}
            onChange={setTarget("area_id")}
          />
          <JsonField
            label={t("automations.step.data")}
            value={v().data ?? {}}
            onChange={(x) =>
              props.patch({
                data: x && Object.keys(x as Dict).length ? x : undefined,
              })
            }
          />
        </div>
      );
    }
    case "delay":
      return (
        <div class={grid}>
          <F k="delay" label={t("automations.step.duration")} placeholder="00:00:30" />
        </div>
      );
    case "notify":
      return (
        <div class={grid}>
          <F k="notify" label={t("automations.step.message")} placeholder={t("automations.step.message_placeholder")} wide />
          <F k="title" label={t("automations.step.title")} />
        </div>
      );
    case "scene":
      return (
        <div class={grid}>
          <F k="scene" label={t("automations.step.scene")} entity placeholder="scene.movie_night" />
        </div>
      );
    case "event":
      return (
        <div class={grid}>
          {/* i18n-ignore: event type example */}
          <F k="event" label={t("automations.step.event_type")} placeholder="my_event" />
          <JsonField label={t("automations.step.event_data")} value={v().event_data ?? {}} onChange={(x) => props.patch({ event_data: x })} />
        </div>
      );
    case "ai":
      return <TemplateField label={t("automations.step.prompt")} placeholder={t("automations.step.prompt_placeholder")} value={str("ai")()} onChange={setStr("ai")} />;
    case "condition":
      return (
        <div class="flex flex-col gap-3">
          <p class="text-xs text-muted">{t("automations.step.condition_hint")}</p>
          <Pick
            variant={FIELD}
            label={t("automations.step.condition_type")}
            items={kindItems("condition")}
            value={String(v().condition ?? "state")}
            onChange={(x: string) => props.replace(stepDefaults("condition", x, v()))}
          />
          {() => {
            const c = String(v().condition ?? "state");
            return untrack(() => conditionFields(c));
          }}
        </div>
      );
    case "if":
      return (
        <div class="flex flex-col gap-3">
          <Nested label={t("automations.step.if")} hint={t("automations.step.all_must_pass")}>
            <StepList kind="condition" nested value={() => arr(v().if)} onChange={(l) => props.patch({ if: l })} emptyText={t("automations.step.no_conditions_true")} />
          </Nested>
          <Nested label={t("automations.step.then")}>
            <StepList kind="action" nested value={() => arr(v().then)} onChange={(l) => props.patch({ then: l })} emptyText={t("automations.step.nothing_yet")} />
          </Nested>
          <Nested label={t("automations.step.else")} hint={t("automations.step.optional")}>
            <StepList kind="action" nested value={() => arr(v().else)} onChange={(l) => props.patch({ else: l.length ? l : undefined })} />
          </Nested>
        </div>
      );
    case "choose":
      return <ChooseFields value={v} patch={props.patch} />;
    case "repeat":
      return <RepeatFields value={v} patch={props.patch} />;
    case "parallel":
      return (
        <Nested label={t("automations.step.parallel_label")}>
          <StepList kind="action" nested value={() => arr(v().parallel)} onChange={(l) => props.patch({ parallel: l })} emptyText={t("automations.step.no_branches")} />
        </Nested>
      );
    case "sequence":
      return (
        <Nested label={t("automations.step.sequence_label")} hint={t("automations.step.sequence_hint")}>
          <StepList kind="action" nested value={() => arr(v().sequence)} onChange={(l) => props.patch({ sequence: l })} emptyText={t("automations.step.no_steps")} />
        </Nested>
      );
    case "wait_template":
      return (
        <div class="flex flex-col gap-3">
          <TemplateField label={t("automations.step.wait_until")} value={str("wait_template")()} onChange={setStr("wait_template")} />
          {timeoutFields()}
        </div>
      );
    case "wait_for_trigger":
      return (
        <div class="flex flex-col gap-3">
          <Nested
            label={t("automations.step.wait_any")}
            hint={t("automations.step.wait_hint", { trigger: "{{ wait.trigger }}", remaining: "{{ wait.remaining }}" })}
          >
            <StepList
              kind="trigger"
              nested
              value={() => arr(v().wait_for_trigger)}
              onChange={(l) => props.patch({ wait_for_trigger: l })}
              emptyText={t("automations.step.no_triggers")}
            />
          </Nested>
          {timeoutFields()}
        </div>
      );
    case "variables":
      return <JsonField label={t("automations.step.variables")} rows={5} value={v().variables ?? {}} onChange={(x) => props.patch({ variables: x })} />;
    case "set_conversation_response":
      return (
        <TemplateField
          label={t("automations.step.answer")}
          placeholder={t("automations.step.answer_placeholder", { album: "{{ trigger.slots.album }}" })}
          value={str("set_conversation_response")()}
          onChange={setStr("set_conversation_response")}
        />
      );
    case "stop":
      return (
        <div class={grid}>
          <F k="stop" label={t("automations.step.reason")} placeholder={t("automations.step.reason_placeholder")} />
          <div class="flex items-end pb-1">
            <Switch
              size="sm"
              isSelected={() => v().error === true}
              onChange={(on: boolean) => props.patch({ error: on ? true : undefined })}
              label={t("automations.step.mark_failed")}
            />
          </div>
        </div>
      );
    default:
      return jsonFallback();
  }
}

function ChooseFields(props: { value: () => Dict; patch: (p: Dict) => void }) {
  const options = () => arr(props.value().choose);
  const k = useKeys(untrack(options).length);
  const setOption = (i: number, o: Dict) => props.patch({ choose: options().map((x, j) => (j === i ? o : x)) });
  return (
    <div class="flex flex-col gap-3">
      <For each={k.keys()} by={(key) => key}>
        {(key) => {
          const i = computed(() => k.keys().indexOf(key()));
          const opt = () => options()[i()] ?? {};
          return (
            <div class="flex flex-col gap-2 rounded-xl bg-surface-secondary p-3">
              <div class="flex items-center justify-between">
                <p class="text-xs font-semibold uppercase tracking-wide text-muted">{t("automations.step.option_n", { n: i() + 1 })}</p>
                <Tip label={t("automations.step.remove_option")}>
                  <Button
                    isIconOnly
                    size="sm"
                    variant="ghost"
                    aria-label={t("automations.step.remove_option")}
                    onPress={() => {
                      const idx = i();
                      k.remove(idx);
                      props.patch({
                        choose: options().filter((_, j) => j !== idx),
                      });
                    }}
                  >
                    <Icon icon={Trash2} size={14} />
                  </Button>
                </Tip>
              </div>
              <Nested label={t("automations.editor.when")} hint={t("automations.step.all_must_pass")}>
                <StepList kind="condition" nested value={() => arr(opt().conditions)} onChange={(l) => setOption(i(), { ...opt(), conditions: l })} />
              </Nested>
              <Nested label={t("automations.step.do")}>
                <StepList kind="action" nested value={() => arr(opt().sequence)} onChange={(l) => setOption(i(), { ...opt(), sequence: l })} />
              </Nested>
            </div>
          );
        }}
      </For>
      <div>
        <Button
          size="sm"
          variant="ghost"
          onPress={() => {
            k.add();
            props.patch({
              choose: [...options(), { conditions: [], sequence: [] }],
            });
          }}
        >
          <Icon icon={Plus} size={14} />
          {t("automations.step.add_option")}
        </Button>
      </div>
      <Nested label={t("automations.step.otherwise")} hint={t("automations.step.optional")}>
        <StepList kind="action" nested value={() => arr(props.value().default)} onChange={(l) => props.patch({ default: l.length ? l : undefined })} />
      </Nested>
    </div>
  );
}

const REPEAT_MODES = ["count", "while", "until", "for_each"];

function RepeatFields(props: { value: () => Dict; patch: (p: Dict) => void }) {
  const rep = () => ((props.value().repeat as Dict | undefined) ?? {}) as Dict;
  const setRep = (p: Dict) => props.patch({ repeat: { ...rep(), ...p } });
  const mode = computed(() => (["count", "while", "until", "for_each"].find((m) => m in rep()) ?? "count") as string);
  const changeMode = (m: string) => {
    const { count: _c, while: _w, until: _u, for_each: _f, ...rest } = rep();
    props.patch({
      repeat: { ...rest, [m]: m === "count" ? 2 : m === "for_each" ? [] : [] },
    });
  };
  const forEachText = () => {
    const f = rep().for_each;
    return Array.isArray(f) ? f.map((x) => (typeof x === "string" ? x : JSON.stringify(x))).join(", ") : String(f ?? "");
  };
  return (
    <div class="flex flex-col gap-3">
      <Pick
        variant={FIELD}
        label={t("automations.step.repeat")}
        items={REPEAT_MODES.map((m) => ({ value: m, label: t(`automations.step.repeat_${m}`) }))}
        value={mode()}
        onChange={changeMode}
      />
      {() => {
        const m = mode();
        return untrack(() =>
          m === "count" ? (
            <Field
              id={`f${newUid()}-count`}
              label={t("automations.step.times")}
              type="number"
              value={() => String(rep().count ?? "")}
              onChange={(s) =>
                setRep({
                  count: s.trim() === "" ? "" : /^\d+$/.test(s.trim()) ? Number(s) : s,
                })
              }
            />
          ) : m === "for_each" ? (
            <Field
              id={`f${newUid()}-foreach`}
              label={t("automations.step.items")}
              // i18n-ignore: entity ids
              placeholder="light.kitchen, light.hall"
              value={forEachText}
              onChange={(s) =>
                setRep({
                  for_each: s.includes("{{")
                    ? s
                    : s
                        .split(",")
                        .map((x) => x.trim())
                        .filter(Boolean),
                })
              }
            />
          ) : (
            <Nested label={m === "while" ? t("automations.step.while") : t("automations.step.until")} hint={t("automations.step.all_must_pass")}>
              <StepList kind="condition" nested value={() => arr(rep()[m])} onChange={(l) => setRep({ [m]: l })} />
            </Nested>
          ),
        );
      }}
      <Nested label={t("automations.ss.sequence")} hint={mode() === "for_each" ? t("automations.step.item_hint", { item: "{{ repeat.item }}" }) : undefined}>
        <StepList kind="action" nested value={() => arr(rep().sequence)} onChange={(l) => setRep({ sequence: l })} emptyText={t("automations.step.nothing_to_repeat")} />
      </Nested>
    </div>
  );
}

// ---------- small field components ----------

export function Field(props: {
  id: string;
  label: string;
  value: () => string;
  onChange: (v: string) => void;
  placeholder?: string;
  type?: string;
  list?: string;
  wide?: boolean;
  /** "primary" when the field sits on a grey (surface-secondary) box. */
  variant?: "primary" | "secondary";
}) {
  return (
    <div class={["flex flex-col gap-1", props.wide && "sm:col-span-2"]}>
      <Label for={props.id} class="text-xs">
        {props.label}
      </Label>
      {props.list && SUGGESTIONS[props.list] ? (
        <SuggestInput
          id={props.id}
          aria-label={props.label}
          options={SUGGESTIONS[props.list]()}
          placeholder={props.placeholder}
          value={props.value()}
          onChange={props.onChange}
        />
      ) : props.type === "time" ? (
        <TimeInput id={props.id} aria-label={props.label} variant={props.variant} value={props.value} onChange={props.onChange} />
      ) : props.type === "number" ? (
        <NumInput
          id={props.id}
          aria-label={props.label}
          variant={props.variant}
          placeholder={props.placeholder}
          value={() => {
            const s = props.value().trim();
            return s === "" || Number.isNaN(Number(s)) ? undefined : Number(s);
          }}
          onChange={(n) => props.onChange(n === null ? "" : String(n))}
        />
      ) : (
        <Input
          variant={props.variant ?? FIELD}
          id={props.id}
          type="text"
          placeholder={props.placeholder}
          value={props.value}
          autoComplete="off"
          onInput={(e) => props.onChange(e.currentTarget.value)}
        />
      )}
    </div>
  );
}

export function TemplateField(props: { value: string; onChange: (v: string) => void; label?: string; placeholder?: string }) {
  return (
    <div class="flex flex-col gap-1">
      <span class="text-xs font-medium">{props.label ?? t("automations.step.template")}</span>
      <TextArea
        variant={FIELD}
        aria-label={props.label ?? t("automations.step.template")}
        class="min-h-[4.5rem] w-full font-mono text-xs"
        spellCheck={false}
        placeholder={props.placeholder ?? "{{ states('sensor.x') | float > 3 }}"}
        value={() => props.value}
        onInput={(e) => props.onChange(e.currentTarget.value)}
      />
    </div>
  );
}

export function JsonField(props: { label: string; value: unknown; onChange: (v: unknown) => void; rows?: number; variant?: "primary" | "secondary" }) {
  const text = signal(untrack(() => JSON.stringify(props.value ?? {}, null, 2)));
  const error = signal("");
  return (
    <div class="flex flex-col gap-1 sm:col-span-2">
      <span class="text-xs font-medium">{props.label}</span>
      <TextArea
        variant={props.variant ?? FIELD}
        aria-label={props.label}
        class="w-full font-mono text-xs"
        style={{ minHeight: `${(props.rows ?? 3) * 1.5 + 1}rem` }}
        spellCheck={false}
        value={() => text()}
        onInput={(e) => {
          text.set(e.currentTarget.value);
          try {
            const parsed = text().trim() ? JSON.parse(text()) : {};
            error.set("");
            props.onChange(parsed);
          } catch (err) {
            error.set(errorMessage(err));
          }
        }}
      />
      {error() && <span class="text-xs text-danger">{error()}</span>}
    </div>
  );
}

const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/** A date on the given weekday (index 0 = Monday; 2024-01-01 was a Monday), for the localized day name. */
const dayDate = (i: number) => new Date(Date.UTC(2024, 0, i + 1, 12));

function Weekdays(props: { value: string[]; onChange: (v: string[]) => void }) {
  return (
    <div>
      <p class="mb-1 text-xs font-medium">{t("automations.step.days")}</p>
      {/* Controlled by the step's value; a change reports the days in week order. */}
      <ToggleButtonGroup
        aria-label={t("automations.step.days")}
        selectionMode="multiple"
        isDetached
        size="sm"
        selectedKeys={props.value}
        class={CHIP_ROW}
        onSelectionChange={(keys) => props.onChange(DAYS.filter((d) => keys.has(d)))}
      >
        {DAYS.map((d, i) => (
          <ToggleButton id={d} class={CHIP_SOLID} aria-label={weekday(dayDate(i), "long")}>
            {weekday(dayDate(i), "short")}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
    </div>
  );
}

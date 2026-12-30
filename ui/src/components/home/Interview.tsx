// i18n: strict
// First-run setup interview, in the composer's place at the bottom of Home: one question at a time, answered
// with a tap (or a few typed words for rooms). Every answer is applied by the hub right away, so the house above
// builds itself while the user talks to Alfred. Ends with a summary of what Alfred now runs on its own.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { CheckboxGroup } from "@rivetjs/ui/checkbox-group";
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { Check, ChevronLeft, House, Radar, Sparkles } from "lucide";
import { api } from "../../api/client.ts";
import { discovered, discoveryApi, refreshDiscovered, type Discovered } from "../../api/discovery.ts";
import { createDiscoveryFlow, DiscoveryFlowDialog, needsBindkey } from "../DiscoveryFlow.tsx";
import { Pick } from "../Pick.tsx";
import { cleanValues, schemaDefaults, validateSchema } from "../SchemaForm.tsx";
import { navigate } from "../../router.ts";
import {
  answerInterview,
  describeHome,
  interview,
  interviewBack,
  interviewClosed,
  interviewUnderstood,
  loadInterview,
  skipInterview,
  type InterviewAnswer,
  type InterviewView,
} from "../../api/interview.ts";
import { FIELD } from "../common.tsx";
import { CHIP_SOLID } from "../toggleClasses.ts";
import { attempt } from "../../api/store.ts";
import { hubText, t } from "../../lib/i18n.ts";

const busy = signal<"" | "answer" | "back" | "skip" | "describe">("");

async function run(what: "answer" | "back" | "skip" | "describe", fn: () => Promise<unknown>) {
  if (busy()) return;
  busy.set(what);
  await attempt(fn, t("home.interview.answer_failed"));
  busy.set("");
}

const send = (a: InterviewAnswer) => run("answer", () => answerInterview(a));

export function InterviewCard() {
  const v = computed(() => interview() as InterviewView);
  const progress = computed(() => {
    const x = v();
    return x.total ? Math.min(1, (x.index ?? 0) / x.total) : 1;
  });
  return (
    <section class="glass home-interview" aria-label={t("home.interview.label")} aria-busy={busy() !== ""}>
      <Show when={v().kind !== "done"}>
        <div class="home-interview__top">
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            class="rounded-full"
            aria-label={t("home.interview.previous")}
            isDisabled={!v().can_back || busy() !== ""}
            onPress={() => run("back", interviewBack)}
          >
            <Icon icon={ChevronLeft} size={16} class="rtl:-scale-x-100" />
          </Button>
          <ProgressBar size="sm" class="flex-1" aria-label={t("home.interview.progress")} value={Math.round(progress() * 100)}>
            <ProgressBar.Track class="rounded-full">
              <ProgressBar.Fill class="rounded-full" />
            </ProgressBar.Track>
          </ProgressBar>
          <Button size="sm" variant="ghost" class="rounded-full text-muted" isDisabled={busy() !== ""} onPress={() => run("skip", () => skipInterview(true))}>
            {t("home.interview.skip")}
          </Button>
        </div>
      </Show>
      <Show when={interviewUnderstood() != null && v().kind !== "done"}>
        <Understood />
      </Show>
      {() => {
        // one component per step: its local picks reset when the question changes
        const x = v();
        return untrack(() => <Step v={x} />);
      }}
    </section>
  );
}

function Question(props: { v: InterviewView }) {
  return (
    <div class="flex gap-3">
      <span class="home-interview__avatar" aria-hidden="true">
        <Icon icon={props.v.kind === "done" ? Check : Sparkles} size={15} />
      </span>
      <div class="min-w-0 flex-1">
        <p class="text-[15px] font-medium leading-snug text-foreground" aria-live="polite">
          {hubText(props.v, "question")}
        </p>
        {props.v.hint ? <p class="mt-0.5 text-[13px] leading-snug text-muted">{hubText(props.v, "hint")}</p> : null}
      </div>
    </div>
  );
}

// Message keys (t() runs at render time).
const HEATING: Record<string, string> = {
  boiler: "home.interview.source.boiler",
  heat_pump: "home.interview.source.heat_pump",
  electric: "home.interview.source.electric",
  district: "home.interview.source.district",
};
const EMITTERS: Record<string, string> = {
  radiators: "home.interview.emitters.radiators",
  underfloor: "home.interview.emitters.underfloor",
  mixed: "home.interview.emitters.mixed",
};

/** What the last description filled in, so the user can check it before going on. */
function Understood() {
  const parts = computed(() => {
    const u = interviewUnderstood();
    if (!u) return "";
    const out: string[] = [];
    if (u.floors) out.push(t("home.interview.floors", { n: u.floors }));
    if (u.rooms) out.push(t("home.interview.rooms", { n: u.rooms }));
    if (u.heating) out.push(t("home.interview.heated_by", { source: HEATING[u.heating] ? t(HEATING[u.heating]!) : u.heating }));
    if (u.emitters) out.push(EMITTERS[u.emitters] ? t(EMITTERS[u.emitters]!) : u.emitters);
    return out.join(" · ");
  });
  return (
    <p class="home-interview__understood" role="status">
      <Icon icon={Check} size={14} />
      <span>
        {t("home.interview.got_it", { parts: parts() })} {interview()?.can_back ? t("home.interview.back_hint") : ""}
      </span>
    </p>
  );
}

/** Answer in your own words: one text can cover floors, rooms and heating at once. */
function Describe(props: { v: InterviewView }) {
  const text = signal("");
  const big = props.v.step === "floors";
  const submit = () => {
    const said = text().trim();
    if (!said || busy()) return;
    void run("describe", () => describeHome(said));
  };
  const button = (
    <Button type="submit" variant="secondary" class="rounded-full" isDisabled={!text().trim() || busy() !== ""} isPending={busy() === "describe"}>
      {t("home.interview.tell")}
    </Button>
  );
  return (
    <form
      class={big ? "flex flex-col gap-2" : "flex items-end gap-2"}
      onSubmit={(e: Event) => {
        e.preventDefault();
        submit();
      }}
    >
      {big ? (
        <>
          <TextArea
            variant={FIELD}
            aria-label={t("home.interview.describe")}
            class="min-h-[4.5rem] w-full text-[14px]"
            value={text}
            onInput={(e) => text.set(e.currentTarget.value)}
            onKeyDown={(e: KeyboardEvent) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                submit();
              }
            }}
            placeholder={t("home.interview.describe_placeholder")}
          />
          <div class="flex justify-end">{button}</div>
        </>
      ) : (
        <>
          <TextField class="flex-1" variant={FIELD} aria-label={t("home.interview.own_words")} value={text} placeholder={t("home.interview.type_it")} autoComplete="off" />
          {button}
        </>
      )}
    </form>
  );
}

function Step(props: { v: InterviewView }) {
  const v = props.v;
  switch (v.kind) {
    case "choice":
      return <ChoiceStep v={v} />;
    case "multi":
      return <RoomsStep v={v} />;
    case "devices":
      return <DevicesStep v={v} />;
    case "ideas":
      return <PickStep v={v} />;
    case "done":
      return <Done v={v} />;
    default:
      return null;
  }
}

function ChoiceStep(props: { v: InterviewView }) {
  const choices = props.v.choices ?? [];
  return (
    <div class="flex flex-col gap-3">
      <Question v={props.v} />
      <div class="home-interview__chips">
        {choices.map((c) => (
          <Button
            size="sm"
            variant={c.selected ? "primary" : "secondary"}
            class="rounded-full"
            isDisabled={busy() !== ""}
            isPending={busy() === "answer" && pending() === c.id}
            onPress={() => {
              pending.set(c.id);
              void send({ choice: c.id });
            }}
          >
            {hubText(c, "label")}
          </Button>
        ))}
      </div>
      {props.v.can_describe ? <Describe v={props.v} /> : null}
    </div>
  );
}
const pending = signal("");

function RoomsStep(props: { v: InterviewView }) {
  const all = signal((props.v.choices ?? []).map((c) => c.id));
  const picked = signal((props.v.choices ?? []).filter((c) => c.selected).map((c) => c.id));
  const text = signal("");
  const empty = computed(() => !picked().length && !text().trim());
  const submit = () => {
    if (empty()) return;
    void send({ choices: picked(), text: text().trim() || undefined });
  };
  return (
    <form
      class="flex flex-col gap-3"
      onSubmit={(e: Event) => {
        e.preventDefault();
        submit();
      }}
    >
      <Question v={props.v} />
      <ToggleButtonGroup
        aria-label={t("home.interview.rooms_label")}
        selectionMode="multiple"
        isDetached
        size="sm"
        selectedKeys={picked()}
        isDisabled={busy() !== ""}
        class="home-interview__chips justify-start"
        onSelectionChange={(keys) => picked.set(all().filter((id) => keys.has(id)))}
      >
        <For each={all} by={(id) => id}>
          {(id) => (
            <ToggleButton id={id()} class={`${CHIP_SOLID} rounded-full`}>
              {id()}
            </ToggleButton>
          )}
        </For>
      </ToggleButtonGroup>
      <div class="flex items-end gap-2">
        <TextField class="flex-1" variant={FIELD} aria-label={t("home.interview.other_rooms")} value={text} placeholder={props.v.placeholder ? hubText(props.v, "placeholder") : t("home.interview.other_rooms_placeholder")} autoComplete="off" />
        <Button type="submit" variant="primary" class="rounded-full" isDisabled={empty() || busy() !== ""} isPending={busy() === "answer"}>
          {t("common.action.continue")}
        </Button>
      </div>
    </form>
  );
}

function PickStep(props: { v: InterviewView }) {
  const items = props.v.items ?? [];
  const picked = signal(items.filter((i) => i.selected).map((i) => i.id));
  const label = computed(() => {
    const n = picked().length;
    if (!items.length) return t("home.interview.finish");
    return n ? t("home.interview.turn_on", { n }) : t("home.interview.finish_without");
  });
  return (
    <div class="flex flex-col gap-3">
      <Question v={props.v} />
      <Show when={items.length > 0}>
        <div class="home-interview__list">
          <CheckboxGroup
            variant={FIELD}
            aria-label={t("home.interview.automations_label")}
            value={picked}
            items={items.map((i) => ({ value: i.id, label: i.label, description: i.why }))}
          />
        </div>
      </Show>
      <div class="flex justify-end gap-2">
        <Show when={items.length > 0 && picked().length > 0}>
          <Button variant="secondary" class="rounded-full" isDisabled={busy() !== ""} onPress={() => void send({ choices: [] })}>
            {t("home.common.not_now")}
          </Button>
        </Show>
        <Button variant="primary" class="rounded-full" isDisabled={busy() !== ""} isPending={busy() === "answer"} onPress={() => void send({ choices: picked() })}>
          {label()}
        </Button>
      </div>
    </div>
  );
}

/** Devices: proposed rooms (tick), a room picker for the rest, and devices found on the network, added in place. */
function DevicesStep(props: { v: InterviewView }) {
  clientEffect(() => {
    void refreshDiscovered().catch(() => {});
  });
  const items = props.v.items ?? [];
  const unplaced = props.v.unplaced ?? [];
  const rooms = props.v.rooms ?? [];
  const picked = signal(items.filter((i) => i.selected).map((i) => i.id));
  const byHand = signal<Record<string, string>>({});
  const count = computed(() => picked().length + Object.values(byHand()).filter(Boolean).length);
  const roomItems = [{ value: "", label: t("home.interview.no_room") }, ...rooms.map((r) => ({ value: r, label: r }))];
  const submit = () => {
    const assign = Object.entries(byHand())
      .filter(([, room]) => room)
      .map(([id, room]) => ({ id, room }));
    void send({ choices: picked(), assign });
  };
  return (
    <div class="flex flex-col gap-3">
      <Question v={props.v} />
      <Show when={items.length > 0}>
        <div class="home-interview__list">
          <CheckboxGroup
            variant={FIELD}
            aria-label={t("home.interview.devices_label")}
            value={picked}
            items={items.map((i) => ({ value: i.id, label: i.label, description: t("home.interview.to_room", { room: i.room }) }))}
          />
        </div>
      </Show>
      <Show when={unplaced.length > 0}>
        <ul class="home-interview__list home-interview__rooms" aria-label={t("home.interview.unplaced")}>
          {unplaced.map((d) => (
            <li class="flex items-center gap-3 py-1">
              <span class="min-w-0 flex-1 truncate text-sm text-foreground">{d.label}</span>
              <Pick
                class="w-44 shrink-0"
                aria-label={t("home.interview.room_for", { name: d.label })}
                items={roomItems}
                value={byHand()[d.id] ?? ""}
                onChange={(room) => byHand.update((m) => ({ ...m, [d.id]: room }))}
              />
            </li>
          ))}
        </ul>
      </Show>
      <Found />
      <div class="flex justify-end gap-2">
        <Button variant="primary" class="rounded-full" isDisabled={busy() !== ""} isPending={busy() === "answer"} onPress={submit}>
          {count() ? t("home.interview.put_in_place", { n: count() }) : t("common.action.continue")}
        </Button>
      </div>
    </div>
  );
}

/** Reload the devices step a few times after an integration was added: its devices show up within seconds. */
function refreshAfterAdd() {
  for (const ms of [1500, 4000, 8000]) {
    setTimeout(() => {
      if (interview()?.step === "devices" && !busy()) void loadInterview().catch(() => {});
    }, ms);
  }
}

/** Devices found on the network, each added right here: one tap when the discovery already filled everything in,
 *  otherwise the integration's setup form (host / password / key …). */
function Found() {
  const flow = createDiscoveryFlow();
  const adding = signal("");
  const scanning = signal(false);
  const list = computed(() => (discovered() ?? []).filter((d) => !d.ignored).slice(0, 8));
  const add = async (d: Discovered) => {
    adding.set(d.id);
    await attempt(async () => {
      const [f, integrations] = await Promise.all([discoveryApi.flow(d.id), api.integrations()]);
      const integration = integrations.find((i) => i.domain === f.domain);
      const values = integration ? schemaDefaults(integration.config_schema, f.options) : {};
      const ready = !!integration && integration.kind !== "plugin" && !integration.config_flow && !f.entry_id && !needsBindkey(d.properties) && !Object.keys(validateSchema(integration.config_schema, values)).length;
      if (!ready) {
        await flow.start(d.id, d.name);
        return;
      }
      const saved = await api.createEntry(f.domain, { title: f.title || d.name, options: cleanValues(values) });
      if (saved.state === "failed") toast.warning(t("home.interview.no_answer", { name: d.name }), { description: saved.error ?? undefined, timeout: 8000 });
      else toast.success(t("home.interview.added", { name: d.name }));
      void refreshDiscovered();
      refreshAfterAdd();
    }, t("home.interview.add_failed", { name: d.name }));
    adding.set("");
  };
  const scan = async () => {
    scanning.set(true);
    await attempt(async () => {
      await discoveryApi.scan();
      setTimeout(() => void refreshDiscovered(), 3000);
    }, t("home.interview.scan_failed"));
    setTimeout(() => scanning.set(false), 3000);
  };
  return (
    <div class="home-interview__found">
      <div class="flex items-center gap-2.5">
        <Icon icon={Radar} size={16} class="shrink-0 text-accent" />
        <p class="min-w-0 flex-1 text-[13px] leading-snug text-muted">
          {list().length ? t("home.interview.found") : t("home.interview.found_none")}
        </p>
        <Button size="sm" variant="ghost" class="rounded-full" isPending={scanning()} onPress={() => void scan()}>
          {t("home.interview.search_again")}
        </Button>
      </div>
      <Show when={list().length > 0}>
        <ul class="flex flex-col">
          <For each={list} by={(d) => d.id}>
            {(d) => (
              <li class="flex items-center gap-3 py-1.5 ps-[26px]">
                <div class="min-w-0 flex-1">
                  <p class="truncate text-sm text-foreground">{d().name}</p>
                  <p class="truncate text-xs text-muted">{d().integration}</p>
                </div>
                <Button size="sm" variant="secondary" class="rounded-full" isDisabled={adding() !== "" && adding() !== d().id} isPending={adding() === d().id} onPress={() => void add(d())}>
                  {t("common.action.add")}
                </Button>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show when={!list().length}>
        <div class="ps-[26px]">
          <Button size="sm" variant="secondary" class="rounded-full" onPress={() => navigate("/integrations")}>
            {t("home.interview.add_by_hand")}
          </Button>
        </div>
      </Show>
      <DiscoveryFlowDialog
        flow={flow}
        onSaved={() => {
          refreshAfterAdd();
        }}
      />
    </div>
  );
}

function Done(props: { v: InterviewView }) {
  const s = props.v.summary;
  const parts = s
    ? [
        s.floors ? t("home.interview.floors", { n: s.floors }) : "",
        s.rooms ? t("home.interview.rooms", { n: s.rooms }) : "",
        s.heating ? t("home.interview.heated_by", { source: s.heating_kind && HEATING[s.heating_kind] ? t(HEATING[s.heating_kind]!) : s.heating }) : "",
        s.devices ? t("home.interview.devices_placed", { n: s.devices }) : "",
        s.automations ? t("home.interview.automations_running", { n: s.automations }) : "",
      ].filter(Boolean)
    : [];
  const first = s?.minutes_to_first_automation;
  return (
    <div class="flex flex-col gap-3">
      <div class="flex gap-3">
        <span class="home-interview__avatar" data-done="" aria-hidden="true">
          <Icon icon={House} size={15} />
        </span>
        <div class="min-w-0 flex-1">
          <p class="text-[15px] font-medium leading-snug text-foreground">{t("home.interview.done_title")}</p>
          <p class="mt-0.5 text-[13px] leading-snug text-muted">{parts.join(" · ") || t("home.interview.done_empty")}</p>
          {first != null ? (
            <p class="mt-1 text-[13px] leading-snug text-muted">{first < 1 ? t("home.interview.first_soon") : t("home.interview.first_after", { n: Math.round(first) })}</p>
          ) : null}
          <p class="mt-1 text-[13px] leading-snug text-muted">{t("home.interview.sizes_note")}</p>
        </div>
      </div>
      <div class="flex justify-end">
        <Button variant="primary" class="rounded-full" onPress={() => interviewClosed.set(true)}>
          {t("home.interview.start")}
        </Button>
      </div>
    </div>
  );
}

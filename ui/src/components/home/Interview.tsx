// First-run setup interview, in the composer's place at the bottom of Home: one question at a time, answered
// with a tap (or a few typed words for rooms). Every answer is applied by the hub right away, so the house above
// builds itself while the user talks to Alfred. Ends with a summary of what Alfred now runs on its own.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { CheckboxGroup } from "@rivetjs/ui/checkbox-group";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Check, ChevronLeft, House, Radar, Sparkles } from "lucide";
import { discovered, discoveredCount, refreshDiscovered } from "../../api/discovery.ts";
import { navigate } from "../../router.ts";
import { errorMessage } from "../../api/client.ts";
import {
  answerInterview,
  interview,
  interviewBack,
  interviewClosed,
  skipInterview,
  type InterviewAnswer,
  type InterviewView,
} from "../../api/interview.ts";
import { FIELD } from "../common.tsx";

const busy = signal<"" | "answer" | "back" | "skip">("");

async function run(what: "answer" | "back" | "skip", fn: () => Promise<unknown>) {
  if (busy()) return;
  busy.set(what);
  try {
    await fn();
  } catch (e) {
    toast.danger("Alfred could not take that answer", { description: errorMessage(e) });
  } finally {
    busy.set("");
  }
}

const send = (a: InterviewAnswer) => run("answer", () => answerInterview(a));

export function InterviewCard() {
  const v = computed(() => interview() as InterviewView);
  const progress = computed(() => {
    const x = v();
    return x.total ? Math.min(1, (x.index ?? 0) / x.total) : 1;
  });
  return (
    <section class="glass home-interview" aria-label="Set up your home" aria-busy={busy() !== ""}>
      <Show when={v().kind !== "done"}>
        <div class="home-interview__top">
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            class="rounded-full"
            aria-label="Previous question"
            isDisabled={!v().can_back || busy() !== ""}
            onPress={() => run("back", interviewBack)}
          >
            <Icon icon={ChevronLeft} size={16} />
          </Button>
          <div class="home-interview__progress" role="progressbar" aria-label="Setup progress" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(progress() * 100)}>
            <span style={{ width: `${Math.max(4, progress() * 100)}%` }} />
          </div>
          <Button size="sm" variant="ghost" class="rounded-full text-muted" isDisabled={busy() !== ""} onPress={() => run("skip", () => skipInterview(true))}>
            Skip setup
          </Button>
        </div>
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
          {props.v.question}
        </p>
        {props.v.hint ? <p class="mt-0.5 text-[13px] leading-snug text-muted">{props.v.hint}</p> : null}
      </div>
    </div>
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
            {c.label}
          </Button>
        ))}
      </div>
    </div>
  );
}
const pending = signal("");

function RoomsStep(props: { v: InterviewView }) {
  const all = signal((props.v.choices ?? []).map((c) => c.id));
  const picked = signal((props.v.choices ?? []).filter((c) => c.selected).map((c) => c.id));
  const text = signal("");
  const toggle = (id: string) => picked.update((p) => (p.includes(id) ? p.filter((x) => x !== id) : [...p, id]));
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
      <div class="home-interview__chips" role="group" aria-label="Rooms">
        <For each={all} by={(id) => id}>
          {(id) => (
            <Button
              size="sm"
              variant={picked().includes(id()) ? "primary" : "secondary"}
              class="rounded-full"
              aria-pressed={picked().includes(id())}
              isDisabled={busy() !== ""}
              onPress={() => toggle(id())}
            >
              {id()}
            </Button>
          )}
        </For>
      </div>
      <div class="flex items-end gap-2">
        <TextField class="flex-1" variant={FIELD} aria-label="Other rooms" value={text} placeholder={props.v.placeholder ?? "Other rooms…"} autoComplete="off" />
        <Button type="submit" variant="primary" class="rounded-full" isDisabled={empty() || busy() !== ""} isPending={busy() === "answer"}>
          Continue
        </Button>
      </div>
    </form>
  );
}

function PickStep(props: { v: InterviewView }) {
  clientEffect(() => {
    if (props.v.kind === "devices") void refreshDiscovered().catch(() => {});
  });
  const items = props.v.items ?? [];
  const picked = signal(items.filter((i) => i.selected).map((i) => i.id));
  const ideas = props.v.kind === "ideas";
  const label = computed(() => {
    const n = picked().length;
    if (!items.length) return ideas ? "Finish" : "Continue";
    if (ideas) return n ? `Turn on ${n === 1 ? "this" : `these ${n}`}` : "Finish without";
    return n ? "Put them there" : "Continue";
  });
  return (
    <div class="flex flex-col gap-3">
      <Question v={props.v} />
      <Show when={items.length > 0}>
        <div class="home-interview__list">
          <CheckboxGroup
            variant={FIELD}
            aria-label={ideas ? "Automations to turn on" : "Devices to place"}
            value={picked}
            items={items.map((i) => ({ value: i.id, label: i.label, description: ideas ? i.why : `→ ${i.room}` }))}
          />
        </div>
      </Show>
      <Show when={!ideas && (!items.length || discoveredCount() > 0)}>
        <Found />
      </Show>
      <div class="flex justify-end gap-2">
        <Show when={items.length > 0 && picked().length > 0}>
          <Button variant="secondary" class="rounded-full" isDisabled={busy() !== ""} onPress={() => void send({ choices: [] })}>
            Not now
          </Button>
        </Show>
        <Button variant="primary" class="rounded-full" isDisabled={busy() !== ""} isPending={busy() === "answer"} onPress={() => void send({ choices: picked() })}>
          {label()}
        </Button>
      </div>
    </div>
  );
}

/** Devices step: what discovery sees on the network, and the way to add it (the interview waits here). */
function Found() {
  const names = computed(() => {
    const list = (discovered() ?? []).filter((d) => !d.ignored).map((d) => d.name);
    const shown = [...new Set(list)].slice(0, 3).join(", ");
    return list.length > 3 ? `${shown} and ${list.length - 3} more` : shown;
  });
  return (
    <div class="home-interview__found">
      <Icon icon={Radar} size={16} class="mt-0.5 shrink-0 text-accent" />
      <p class="min-w-0 flex-1 text-[13px] leading-snug text-muted">
        {discoveredCount() > 0 ? `On your network: ${names()}.` : "Nothing new found on your network yet. Zigbee, Matter and cloud devices are added by hand."}
      </p>
      <Button size="sm" variant="secondary" class="rounded-full" onPress={() => navigate("/integrations")}>
        {discoveredCount() > 0 ? "Add them" : "Add devices"}
      </Button>
    </div>
  );
}

function Done(props: { v: InterviewView }) {
  const s = props.v.summary;
  const parts = s
    ? [
        s.floors ? `${s.floors} ${s.floors === 1 ? "floor" : "floors"}` : "",
        s.rooms ? `${s.rooms} rooms` : "",
        s.heating ? `heated by ${s.heating}` : "",
        s.devices ? `${s.devices} ${s.devices === 1 ? "device" : "devices"} placed` : "",
        s.automations ? `${s.automations} ${s.automations === 1 ? "automation" : "automations"} running` : "",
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
          <p class="text-[15px] font-medium leading-snug text-foreground">Alfred knows your home now</p>
          <p class="mt-0.5 text-[13px] leading-snug text-muted">{parts.join(" · ") || "Add rooms and devices whenever you like."}</p>
          {first != null ? <p class="mt-1 text-[13px] leading-snug text-muted">First automation running {first < 1 ? "in under a minute" : `after ${Math.round(first)} min`}.</p> : null}
          <p class="mt-1 text-[13px] leading-snug text-muted">Room sizes are a first guess: drag devices onto the house, or tell Alfred "the kitchen is 4 by 5 metres".</p>
        </div>
      </div>
      <div class="flex justify-end">
        <Button variant="primary" class="rounded-full" onPress={() => interviewClosed.set(true)}>
          Start using Alfred
        </Button>
      </div>
    </div>
  );
}

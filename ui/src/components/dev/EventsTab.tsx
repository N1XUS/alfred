// i18n: strict
// Developer tools › Events: listen to the bus (one type, or all of them: admins see every type) into a 200-event
// ring buffer with pause / filter, and fire an event with YAML / JSON data (POST /api/events/{type}).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { SearchField } from "@rivetjs/ui/search-field";
import { toast } from "@rivetjs/ui/toast";
import { ChevronDown, ChevronRight, Eraser, Pause, Play, Radio, Send, Square } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { connection, subscribeEvents } from "../../api/ws.ts";
import { asHubEvent, EVENT_BUFFER, eventMatches, eventSummary, pushEvent, validEventType, type LoggedEvent } from "../../lib/devEvents.ts";
import { parseData } from "../../lib/devYaml.ts";
import { timeOnly } from "../../lib/format.ts";
import { Empty, FIELD, FIELD_CLASS, Panel } from "../common.tsx";
import { CodeResult, DataEditor, dataError, ExplainButton } from "./shared.tsx";
import { t } from "../../lib/i18n.ts";

/** Core types whose fake copies make automations and the UI react as if it really happened. */
const CORE_TYPES = new Set(["state_changed", "call_service", "automation_triggered", "script_started", "homeassistant_start", "homeassistant_started", "homeassistant_stop"]);

// Kept while the app runs: the listener resumes and the log stays when you come back to the tab.
const typeText = signal("");
/** The type being listened to ("" = all) while listening, null when stopped. */
const listening = signal<string | null>(null);
const paused = signal(false);
const skipped = signal(0);
const log = signal<LoggedEvent[]>([]);
const filter = signal("");
const fireType = signal("");
const fireText = signal("");
let seq = 0;

export function EventsTab() {
  return (
    <div class="grid gap-5 xl:grid-cols-[minmax(0,1fr)_minmax(0,24rem)]">
      <Listener />
      <div class="min-w-0 xl:sticky xl:top-4 xl:self-start">
        <Fire />
      </div>
    </div>
  );
}

function Listener() {
  clientEffect(() => {
    const type = listening();
    if (type === null || connection() !== "connected") return;
    return subscribeEvents(type || undefined, (raw) => {
      const event = asHubEvent(raw);
      if (!event) return;
      if (untrack(paused)) skipped.update((n) => n + 1);
      else log.update((l) => pushEvent(l, { seq: ++seq, event }));
    });
  });
  const shown = computed(() => log().filter((e) => eventMatches(e.event, filter())));
  // Own computeds, so the list is re-created only when it empties / fills, not on every new event.
  const empty = computed(() => shown().length === 0);
  const hasLog = computed(() => log().length > 0);
  const start = () => {
    const type = typeText().trim();
    if (type && !validEventType(type)) {
      toast.danger(t("developer.events.bad_type"), { description: t("developer.events.type_rule") });
      return;
    }
    paused.set(false);
    skipped.set(0);
    listening.set(type);
  };

  return (
    <div class="flex min-w-0 flex-col gap-3">
      <Panel>
        <div class="flex flex-wrap items-end gap-2">
          <div class="flex min-w-[12rem] flex-1 flex-col gap-1">
            <Label for="dev-listen-type" class="text-sm">
              {t("developer.events.type")}
            </Label>
            <Input
              variant={FIELD}
              id="dev-listen-type"
              class="font-mono text-sm"
              placeholder={t("developer.events.type_placeholder")}
              disabled={listening() !== null}
              value={() => typeText()}
              onInput={(e) => void typeText.set(e.currentTarget.value)}
              onKeyDown={(e) => e.key === "Enter" && listening() === null && start()}
            />
          </div>
          {() =>
            listening() === null ? (
              <Button onPress={start}>
                <Icon icon={Play} size={14} />
                {t("developer.events.start")}
              </Button>
            ) : (
              <>
                <Button variant="secondary" onPress={() => paused.set(!paused())}>
                  <Icon icon={paused() ? Play : Pause} size={14} />
                  {paused() ? t("developer.events.resume") : t("developer.events.pause")}
                </Button>
                <Button variant="secondary" onPress={() => listening.set(null)}>
                  <Icon icon={Square} size={14} />
                  {t("developer.events.stop")}
                </Button>
              </>
            )
          }
        </div>
        <p class="mt-2 flex flex-wrap items-center gap-2 text-xs text-muted">
          {listening() === null ? (
            t("developer.events.not_listening")
          ) : (
            <>
              <Chip size="sm" variant="soft" color={paused() ? "warning" : connection() === "connected" ? "success" : "default"}>
                {paused() ? t("developer.events.paused") : connection() === "connected" ? t("developer.events.listening") : t("developer.events.waiting")}
              </Chip>
              <span>{listening() ? <code>{listening()}</code> : t("developer.events.all_types")}</span>
              {skipped() > 0 && <span>· {t("developer.events.skipped", { n: skipped() })}</span>}
            </>
          )}
          <span>· {t("developer.events.keeps", { n: EVENT_BUFFER })}</span>
        </p>
      </Panel>

      <div class="flex flex-wrap items-center gap-2">
        <SearchField class={`${FIELD_CLASS.searchField} min-w-[12rem] flex-1`} value={filter} aria-label={t("developer.events.filter")}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={t("developer.events.filter_placeholder")} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        <Button size="sm" variant="ghost" isDisabled={!hasLog()} onPress={() => (log.set([]), skipped.set(0))}>
          <Icon icon={Eraser} size={14} />
          {t("developer.clear")}
        </Button>
      </div>

      {() =>
        empty() ? (
          <Empty
            icon={Radio}
            title={hasLog() ? t("developer.events.no_match") : t("developer.events.none_yet")}
            description={listening() === null ? t("developer.events.start_hint") : t("developer.events.show_hint")}
          />
        ) : (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface">
            <For each={shown()} by={(e) => e.seq}>
              {(e) => <EventRow entry={e()} />}
            </For>
          </ul>
        )
      }
    </div>
  );
}

function EventRow(props: { entry: LoggedEvent }) {
  const open = signal(false);
  const ev = () => props.entry.event;
  return (
    <li>
      <button
        type="button"
        class="flex w-full items-center gap-3 px-4 py-2.5 text-start outline-none transition-colors hover:bg-surface-secondary focus-visible:bg-surface-secondary"
        aria-expanded={open()}
        onClick={() => open.set(!open())}
      >
        <Icon icon={open() ? ChevronDown : ChevronRight} size={14} class={["shrink-0 text-muted", !open() && "rtl:-scale-x-100"]} />
        <span class="w-16 shrink-0 text-xs tabular-nums text-muted">{timeOnly(ev().time_fired ?? null, true)}</span>
        <span class="shrink-0 font-mono text-[13px] text-foreground">{ev().event_type}</span>
        <span class="min-w-0 truncate text-xs text-muted">{eventSummary(ev())}</span>
      </button>
      {open() && (
        <div class="flex flex-col gap-2 px-4 pb-3">
          <CodeResult label={t("developer.events.code_label", { type: ev().event_type })} code={JSON.stringify(ev(), null, 2)} />
          <div class="flex justify-end">
            <ExplainButton kind="event" subject={() => t("developer.events.explain_subject", { type: ev().event_type })} payload={() => ev()} />
          </div>
        </div>
      )}
    </li>
  );
}

function Fire() {
  const pending = signal(false);
  const type = computed(() => fireType().trim());
  const fire = async () => {
    let data: Record<string, unknown>;
    try {
      data = parseData(fireText());
    } catch (err) {
      toast.danger(t("developer.data.fix_first"), { description: errorMessage(err) });
      return;
    }
    pending.set(true);
    try {
      await api.fireEvent(type(), data);
      toast.success(t("developer.events.fired", { type: type() }));
    } catch (err) {
      toast.danger(t("developer.events.fire_failed", { type: type() }), { description: errorMessage(err) });
    } finally {
      pending.set(false);
    }
  };
  return (
    <Panel>
      <div class="flex flex-col gap-4">
        <h3 class="flex items-center gap-2 text-sm font-semibold">
          <Icon icon={Send} size={16} />
          {t("developer.events.fire_title")}
        </h3>
        <div class="flex flex-col gap-1">
          <Label for="dev-fire-type" class="text-sm">
            {t("developer.events.type")}
          </Label>
          <Input
            variant={FIELD}
            id="dev-fire-type"
            class="font-mono text-sm"
            // i18n-ignore: example event type
            placeholder="my_event"
            aria-invalid={type() && !validEventType(type()) ? true : undefined}
            value={() => fireType()}
            onInput={(e) => fireType.set(e.currentTarget.value)}
          />
          {type() && !validEventType(type()) ? (
            <p class="text-xs text-danger">{t("developer.events.type_rule")}</p>
          ) : CORE_TYPES.has(type()) ? (
            <p class="text-xs text-warning">{t("developer.events.core_warning")}</p>
          ) : (
            <p class="text-xs text-muted">{t("developer.events.trigger_hint")}</p>
          )}
        </div>
        {/* i18n-ignore: example data */}
        <DataEditor id="dev-fire-data" label={t("developer.data.label")} text={fireText} placeholder={"room: kitchen\nlevel: 3"} />
        <div class="flex justify-end">
          <Button isPending={pending()} isDisabled={!validEventType(type()) || !!dataError(fireText())} onPress={() => void fire()}>
            <Icon icon={Send} size={14} />
            {t("developer.events.fire")}
          </Button>
        </div>
      </div>
    </Panel>
  );
}

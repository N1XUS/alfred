// i18n: strict
// Weekly thermostat schedule: per-day time blocks with a target temperature.
// Reads the `schedule` attribute ({mon: [{from, to, temperature}], …}) and saves with `climate.set_schedule`.
import { TimeInput } from "../../components/DateTimeInputs.tsx";
import { RadioGroup } from "@rivetjs/cdk/radio-group";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { NumberField } from "@rivetjs/ui/number-field";
import { CalendarClock, Copy, Plus, RotateCcw, Save, Trash2 } from "lucide";
import { callService } from "../../api/store.ts";
import { formatNumber } from "../../lib/format.ts";
import type { State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { climateLimits, climateTarget } from "../caps.ts";
import { TONE } from "../arc.tsx";
import { FIELD_CLASS } from "../../components/common.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

export const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;
export type Day = (typeof DAYS)[number];
const dayLabel = (d: Day) => t(`dashboards.widget.schedule.day.${d}`);
const dayShort = (d: Day) => t(`dashboards.widget.schedule.day_short.${d}`);

export interface Block {
  from: string;
  to: string;
  temperature: number;
}
type DraftBlock = Block & { k: number };
type Draft = Record<Day, DraftBlock[]>;

let seq = 0;
const TIME = /^([01]\d|2[0-3]):[0-5]\d$/;
const minutes = (s: string) => (TIME.test(s) ? Number(s.slice(0, 2)) * 60 + Number(s.slice(3)) : s === "24:00" ? 1440 : NaN);
const hhmm = (m: number) => `${String(Math.floor(m / 60) % 24).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;

function readSchedule(st: State | undefined): Record<Day, Block[]> {
  const raw = st?.attributes.schedule as Record<string, unknown> | undefined;
  const out = {} as Record<Day, Block[]>;
  for (const d of DAYS) {
    const list = Array.isArray(raw?.[d]) ? (raw![d] as Record<string, unknown>[]) : [];
    out[d] = list
      .filter((b) => b && typeof b.from === "string" && typeof b.to === "string" && Number.isFinite(Number(b.temperature)))
      .map((b) => ({
        from: String(b.from),
        to: String(b.to),
        temperature: Number(b.temperature),
      }))
      .sort((a, b) => minutes(a.from) - minutes(b.from));
  }
  return out;
}

function toDraft(s: Record<Day, Block[]>): Draft {
  const out = {} as Draft;
  for (const d of DAYS) out[d] = s[d].map((b) => ({ ...b, k: ++seq }));
  return out;
}

/** Problems of one day: bad times, empty / reversed blocks, overlaps. */
function dayErrors(blocks: Block[]): string[] {
  const errs: string[] = [];
  const sorted = [...blocks].sort((a, b) => minutes(a.from) - minutes(b.from));
  sorted.forEach((b, i) => {
    const f = minutes(b.from);
    const e = minutes(b.to);
    if (Number.isNaN(f) || Number.isNaN(e)) errs.push(t("dashboards.widget.schedule.err_format", { n: i + 1 }));
    else if (e <= f) errs.push(t("dashboards.widget.schedule.err_order", { from: b.from, to: b.to }));
    if (i > 0 && minutes(sorted[i - 1].to) > f)
      errs.push(t("dashboards.widget.schedule.err_overlap", { from: sorted[i - 1].from, to: sorted[i - 1].to, from2: b.from, to2: b.to }));
  });
  return errs;
}

/** Color of a target temperature on a blue → orange scale between the entity limits. */
export function tempColor(temp: number, min: number, max: number): string {
  const f = Math.max(0, Math.min(1, (temp - min) / Math.max(1, max - min)));
  return `color-mix(in oklab, ${TONE.heat} ${Math.round(f * 100)}%, ${TONE.cool})`;
}

export function ScheduleEditor(props: { entityId: string }) {
  const st = entity(props.entityId);
  const limits = computed(() => climateLimits(st()));
  const remote = computed(() => readSchedule(st()));
  const draft = signal<Draft>(toDraft(untrack(remote)));
  const dirty = signal(false);
  /** The day picker's value (a radio group holds `string | null`); `day` is the same as a `Day`. */
  const selectedDay = signal<string | null>("mon");
  const day = computed<Day>(() => (selectedDay() as Day | null) ?? "mon");
  const saving = signal(false);
  const hasAny = computed(() => DAYS.some((d) => remote()[d].length));

  // Follow the hub while nothing is edited.
  clientEffect(() => {
    const r = remote();
    if (!untrack(dirty)) draft.set(toDraft(r));
  });

  const blocks = computed(() => [...draft()[day()]].sort((a, b) => minutes(a.from) - minutes(b.from)));
  const errors = computed(() => DAYS.flatMap((d) => dayErrors(draft()[d]).map((e) => t("dashboards.widget.schedule.err_day", { day: dayShort(d), error: e }))));

  const setDay = (d: Day, list: DraftBlock[]) => {
    draft.set({ ...draft(), [d]: list });
    dirty.set(true);
  };
  const patch = (k: number, p: Partial<Block>) =>
    setDay(
      day(),
      draft()[day()].map((b) => (b.k === k ? { ...b, ...p } : b)),
    );
  const remove = (k: number) =>
    setDay(
      day(),
      draft()[day()].filter((b) => b.k !== k),
    );
  const add = () => {
    const list = blocks();
    const start = list.length ? Math.min(minutes(list[list.length - 1].to), 1380) : 420;
    const end = Math.min(start + 120, 1439);
    const temp = climateTarget(st()) ?? 20;
    setDay(day(), [
      ...draft()[day()],
      {
        from: hhmm(start),
        to: end >= 1439 ? "23:59" : hhmm(end),
        temperature: temp,
        k: ++seq,
      },
    ]);
  };
  const copyTo = (targets: Day[]) => {
    const src = draft()[day()];
    const next = { ...draft() };
    for (const d of targets) if (d !== day()) next[d] = src.map((b) => ({ ...b, k: ++seq }));
    draft.set(next);
    dirty.set(true);
  };
  const reset = () => {
    draft.set(toDraft(remote()));
    dirty.set(false);
  };
  const save = async () => {
    if (errors().length) return;
    saving.set(true);
    const schedule: Record<string, Block[]> = {};
    for (const d of DAYS)
      schedule[d] = [...draft()[d]].sort((a, b) => minutes(a.from) - minutes(b.from)).map(({ from, to, temperature }) => ({ from, to, temperature }));
    const ok = await callService("climate", "set_schedule", {
      entity_id: props.entityId,
      schedule,
    });
    saving.set(false);
    if (ok) dirty.set(false);
  };

  return (
    <div class="flex flex-col gap-4">
      {!hasAny() && !dirty() && (
        <Alert status="default">
          <Alert.Indicator>
            <Icon icon={CalendarClock} size={16} />
          </Alert.Indicator>
          <Alert.Content>
            <Alert.Description>{t("dashboards.widget.schedule.empty")}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {/* week overview: one 24 h bar per day; also the day picker (native radios: arrow keys move the day) */}
      <div class="flex flex-col gap-1.5">
        <RadioGroup
          aria-label={t("dashboards.widget.schedule.day_group")}
          value={selectedDay}
          items={DAYS.map((d) => ({ value: d, label: dayShort(d) }))}
          class="flex flex-col gap-1.5"
          itemClass="relative grid cursor-pointer grid-cols-[2.5rem_1fr] items-center gap-2 rounded-lg px-1.5 py-1 text-start transition-colors hover:bg-surface-secondary data-[selected=true]:bg-accent-soft has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-focus"
          inputClass="sr-only"
        >
          {(item) => {
            const d = item().value as Day;
            return (
              <>
                <span class={["text-xs font-medium", day() === d ? "text-accent-soft-foreground" : "text-muted"]}>{dayShort(d)}</span>
                <span dir="ltr" class="relative h-4 overflow-hidden rounded bg-surface-tertiary">
                  {draft()[d].map((b) => {
                    const f = minutes(b.from);
                    const e = minutes(b.to);
                    if (Number.isNaN(f) || Number.isNaN(e) || e <= f) return null;
                    return (
                      <span
                        class="absolute inset-y-0 rounded-sm"
                        title={t("dashboards.widget.schedule.block_title", { from: b.from, to: b.to, temp: formatNumber(b.temperature) })}
                        style={{
                          left: `${(f / 1440) * 100}%`,
                          width: `${((e - f) / 1440) * 100}%`,
                          background: tempColor(b.temperature, limits().min, limits().max),
                        }}
                      />
                    );
                  })}
                </span>
              </>
            );
          }}
        </RadioGroup>
        <div class="grid grid-cols-[2.5rem_1fr] gap-2 px-1.5 text-[10px] text-muted" aria-hidden="true">
          <span />
          <span dir="ltr" class="flex justify-between">
            <span>0</span>
            <span>6</span>
            <span>12</span>
            <span>18</span>
            <span>24</span>
          </span>
        </div>
      </div>

      <div class="flex flex-col gap-2 rounded-2xl border border-separator p-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h4 class="text-sm font-semibold">{dayLabel(day())}</h4>
          <div class="flex flex-wrap gap-1">
            <Button size="sm" variant="ghost" onPress={() => copyTo(["mon", "tue", "wed", "thu", "fri"])}>
              <Icon icon={Copy} size={14} />
              {t("dashboards.widget.schedule.copy_weekdays")}
            </Button>
            <Button size="sm" variant="ghost" onPress={() => copyTo(["sat", "sun"])}>
              <Icon icon={Copy} size={14} />
              {t("dashboards.widget.schedule.copy_weekend")}
            </Button>
            <Button size="sm" variant="ghost" onPress={() => copyTo([...DAYS])}>
              <Icon icon={Copy} size={14} />
              {t("dashboards.widget.schedule.copy_all")}
            </Button>
          </div>
        </div>
        {() => (!blocks().length ? <p class="py-2 text-sm text-muted">{t("dashboards.widget.schedule.no_blocks")}</p> : null)}
        <For each={blocks()} by={(b) => b.k}>
          {(b) => (
            <div class="grid grid-cols-[1fr_1fr] items-end gap-2 sm:grid-cols-[7rem_7rem_1fr_auto]">
              <label class="flex flex-col gap-1 text-xs text-muted">
                {t("dashboards.widget.schedule.from")}
                <TimeInput aria-label={t("dashboards.widget.schedule.block_start")} value={() => b().from} onChange={(s) => s && patch(b().k, { from: s })} />
              </label>
              <label class="flex flex-col gap-1 text-xs text-muted">
                {t("dashboards.widget.schedule.to")}
                <TimeInput aria-label={t("dashboards.widget.schedule.block_end")} value={() => b().to} onChange={(s) => s && patch(b().k, { to: s })} />
              </label>
              <NumberField
                class={FIELD_CLASS.numberField}
                aria-label={t("dashboards.widget.schedule.temperature")}
                value={b().temperature}
                minValue={limits().min}
                maxValue={limits().max}
                step={limits().step}
                formatOptions={{ maximumFractionDigits: 1 }}
                onChange={(v: number) => Number.isFinite(v) && patch(b().k, { temperature: v })}
              >
                <NumberField.Group>
                  <NumberField.DecrementButton />
                  <NumberField.Input class="w-16 text-center" />
                  <NumberField.IncrementButton />
                </NumberField.Group>
              </NumberField>
              <Tip label={t("dashboards.widget.schedule.remove")}>
                <Button isIconOnly size="sm" variant="ghost" aria-label={t("dashboards.widget.schedule.remove_named", { from: b().from, to: b().to })} onPress={() => remove(b().k)}>
                  <Icon icon={Trash2} size={14} />
                </Button>
              </Tip>
            </div>
          )}
        </For>
        <div>
          <Button size="sm" variant="secondary" onPress={add}>
            <Icon icon={Plus} size={14} />
            {t("dashboards.widget.schedule.add")}
          </Button>
        </div>
      </div>

      {() =>
        errors().length ? (
          <Alert status="danger" role="alert">
            <Alert.Indicator />
            <Alert.Content>
              <ul class="text-xs">
                {errors().map((e) => (
                  <li>{e}</li>
                ))}
              </ul>
            </Alert.Content>
          </Alert>
        ) : null
      }
      <div class="flex flex-wrap items-center gap-2">
        <Button variant="primary" isPending={saving()} isDisabled={!dirty() || errors().length > 0} onPress={save}>
          <Icon icon={Save} size={16} />
          {t("dashboards.widget.schedule.save")}
        </Button>
        <Button variant="ghost" isDisabled={!dirty()} onPress={reset}>
          <Icon icon={RotateCcw} size={14} />
          {t("dashboards.widget.schedule.discard")}
        </Button>
        {dirty() && <span class="text-xs text-muted">{t("dashboards.widget.schedule.unsaved")}</span>}
      </div>
    </div>
  );
}

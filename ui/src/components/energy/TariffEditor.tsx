// i18n: strict
// Energy settings section: the electricity price shared by the energy cost, heating, smart charging and the
// savings report. One price, or a standard price with cheaper hours (night rate, weekend-free hours …).
// A price sensor set up through Alfred (Nord Pool, Tibber …) is shown and kept unless replaced here.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { TextField } from "@rivetjs/ui/textfield";
import { Plus, Trash2 } from "lucide";
import { entityName } from "../../api/store.ts";
import type { Tariff } from "../../api/tariff.ts";
import { FIELD } from "../common.tsx";
import { TimeInput } from "../DateTimeInputs.tsx";
import { t } from "../../lib/i18n.ts";

interface WindowDraft {
  id: number;
  from: string;
  to: string;
  price: string;
}

/** Editable state of the section; `build` turns it into a tariff (or an error to show). */
interface TariffDraft {
  mode: Signal<string | null>;
  price: Signal<string>;
  windows: Signal<WindowDraft[]>;
  loaded: Signal<Tariff | null>;
}

let nextId = 1;

/** One line for the collapsed section: "0.35 · cheaper 23:00–07:00 at 0.15". */
export function tariffSummary(d: TariffDraft): string {
  const m = d.mode();
  if (m === "sensor" || m === "select") return t("energy.tariff.summary_sensor");
  const base = d.price().trim();
  if (!base) return t("energy.tariff.summary_not_set");
  if (m !== "tou" || !d.windows().length) return t("energy.tariff.summary_flat", { price: base });
  const windows = d
    .windows()
    .map((w) => (w.price ? t("energy.tariff.summary_window_at", { from: w.from, to: w.to, price: w.price }) : `${w.from}–${w.to}`))
    .join(", ");
  return t("energy.tariff.summary_tou", { price: base, windows });
}

export function tariffDraft(fallbackPrice: number | null): TariffDraft {
  return {
    mode: signal<string | null>("flat"),
    price: signal(fallbackPrice != null ? String(fallbackPrice) : ""),
    windows: signal<WindowDraft[]>([]),
    loaded: signal<Tariff | null>(null),
  };
}

export function fillDraft(d: TariffDraft, tariff: Tariff) {
  d.loaded.set(tariff);
  d.mode.set(tariff.kind === "tou" && !tariff.windows.length ? "flat" : tariff.kind);
  d.price.set(String(tariff.price));
  d.windows.set(tariff.windows.map((w) => ({ id: nextId++, from: w.from, to: w.to, price: String(w.price) })));
}

const mins = (hm: string) => Number(hm.slice(0, 2)) * 60 + Number(hm.slice(3, 5));
const hhmm = (m: number) => `${String(Math.floor((m % 1440) / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;

/** A new period: night first, then 2 h after the last one ends. */
function nextWindow(all: WindowDraft[]): { from: string; to: string } {
  if (!all.length) return { from: "23:00", to: "07:00" };
  const end = mins(all[all.length - 1].to);
  return { from: hhmm(end + 300), to: hhmm(end + 420) };
}

const num = (s: string) => (s.trim() === "" ? NaN : Number(s.trim().replace(",", ".")));

/** The tariff to save, `null` when nothing changes (no price given, or the price sensor is kept), or an error. */
export function buildTariff(d: TariffDraft, unit: string): Tariff | null | string {
  const base = d.loaded();
  const mode = d.mode();
  if (mode === "sensor" || mode === "select") return null;
  const price = num(d.price());
  if (Number.isNaN(price)) return mode === "tou" ? t("energy.tariff.err_standard_price") : null;
  if (price < 0) return t("energy.tariff.err_negative");
  const windows = [];
  if (mode === "tou") {
    if (!d.windows().length) return t("energy.tariff.err_no_windows");
    for (const w of d.windows()) {
      const p = num(w.price);
      if (Number.isNaN(p) || p < 0) return t("energy.tariff.err_window_price", { from: w.from, to: w.to });
      if (w.from === w.to) return t("energy.tariff.err_window_same", { from: w.from, to: w.to });
      windows.push({ from: w.from, to: w.to, price: p });
    }
  }
  return { entity_id: null, select_prices: {}, gas_price: null, ...base, kind: mode === "tou" ? "tou" : "flat", price, windows, unit };
}

function WindowRow(props: { w: WindowDraft; onChange: (w: WindowDraft) => void; onRemove: () => void }) {
  const price = signal(untrack(() => props.w.price));
  clientEffect(() => {
    const p = price();
    if (p !== untrack(() => props.w.price)) props.onChange({ ...untrack(() => props.w), price: p });
  });
  return (
    <li class="flex items-center gap-1.5">
      <TimeInput class="w-[5.25rem] shrink-0" aria-label={t("energy.tariff.window_from")} value={() => props.w.from} onChange={(v) => v && props.onChange({ ...props.w, from: v })} />
      <span class="text-sm text-muted">{t("energy.tariff.window_to")}</span>
      <TimeInput class="w-[5.25rem] shrink-0" aria-label={t("energy.tariff.window_until")} value={() => props.w.to} onChange={(v) => v && props.onChange({ ...props.w, to: v })} />
      <span class="text-sm text-muted">{t("energy.tariff.window_at")}</span>
      <TextField variant={FIELD} class="min-w-16 max-w-28 flex-1" aria-label={t("energy.tariff.window_price_aria", { from: props.w.from, to: props.w.to })} value={price} inputMode="decimal" placeholder={t("energy.tariff.window_price")} />
      <Button size="sm" variant="ghost" isIconOnly class="shrink-0" aria-label={t("energy.tariff.window_remove", { from: props.w.from, to: props.w.to })} onPress={props.onRemove}>
        <Icon icon={Trash2} size={16} />
      </Button>
    </li>
  );
}

export function TariffEditor(props: { draft: TariffDraft }) {
  const d = props.draft;
  const sensorKind = () => d.loaded()?.kind === "sensor" || d.loaded()?.kind === "select";
  return (
    <div class="flex flex-col gap-3">
      <div class="flex flex-col gap-2">
        <p class="text-sm text-muted">{t("energy.tariff.intro")}</p>
        <Segment aria-label={t("energy.tariff.kind")} size="sm" selectedKey={d.mode}>
          <Segment.Item id="flat">{t("energy.tariff.flat")}</Segment.Item>
          <Segment.Item id="tou">{t("energy.tariff.tou")}</Segment.Item>
          {sensorKind() ? <Segment.Item id={d.loaded()!.kind}>{t("energy.tariff.sensor")}</Segment.Item> : null}
        </Segment>
      </div>
      <Show when={d.mode() === "sensor" || d.mode() === "select"}>
        <p class="text-sm text-muted">
          {t("energy.tariff.sensor_hint", {
            source: d.loaded()?.entity_id ? entityName(d.loaded()!.entity_id!) : t("energy.tariff.a_price_sensor"),
            flat: t("energy.tariff.flat"),
            tou: t("energy.tariff.tou"),
          })}
        </p>
      </Show>
      <Show when={d.mode() === "flat" || d.mode() === "tou"}>
        <TextField
          variant={FIELD}
          class="max-w-56"
          label={d.mode() === "tou" ? t("energy.tariff.standard_price") : t("energy.tariff.price")}
          value={d.price}
          inputMode="decimal"
          placeholder="0.30"
        />
      </Show>
      <Show when={d.mode() === "tou"}>
        <ul class="flex flex-col gap-2">
          <For each={d.windows()} by={(w) => w.id}>
            {(w) => (
              <WindowRow
                w={w()}
                onChange={(n) => d.windows.update((all) => all.map((x) => (x.id === n.id ? n : x)))}
                onRemove={() => d.windows.update((all) => all.filter((x) => x.id !== w().id))}
              />
            )}
          </For>
        </ul>
        <div>
          <Button
            size="sm"
            variant="secondary"
            onPress={() => d.windows.update((all) => [...all, { id: nextId++, ...nextWindow(all), price: "" }])}
          >
            <Icon icon={Plus} size={16} />
            {t("energy.tariff.add_window")}
          </Button>
        </div>
      </Show>
    </div>
  );
}

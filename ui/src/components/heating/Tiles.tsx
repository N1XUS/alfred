// i18n: strict
// Room tiles: the fallback view of the heating when no 3D house plan exists (Heating page, dashboard card).
// A tap opens the room's glass card. Hot-water cylinders get a tile each, with the "Hot water now" action.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Droplets, ShowerHead, Wind } from "lucide";
import { fmtPower, fmtTemp, heating, heatingCall, type DhwStatus, type ZoneStatus } from "../../api/heating.ts";
import { entity } from "../../api/ws.ts";
import { COOL, EmitterIcons, HEAT, Sparkline, stateLabel, stateSurface, stateText, zoneView } from "./parts.tsx";
import { HeatingRoomCard } from "./RoomCard.tsx";
import { formatNumber, money, timeOnly } from "../../lib/format.ts";
import { hubText, t } from "../../lib/i18n.ts";

export function HeatingTiles(props: { compact?: boolean; class?: string }) {
  const zones = computed(() => (heating()?.configured ? heating()!.zones : []));
  const cylinders = computed(() => (heating()?.configured ? (heating()!.dhw ?? []) : []));
  const open = signal(false);
  const selected = signal<string | null>(null);
  const pick = (id: string) => {
    selected.set(id);
    open.set(true);
  };
  return (
    <>
      <div class={["grid gap-3", props.compact ? "grid-cols-2 sm:grid-cols-3" : "grid-cols-1 sm:grid-cols-2 xl:grid-cols-3", props.class]}>
        <For each={zones()} by={(z) => z.id}>
          {(z) => <RoomTile zone={z()} compact={props.compact} onPick={pick} />}
        </For>
        <For each={cylinders()} by={(d) => d.id}>
          {(d) => <HotWaterTile cylinder={d()} compact={props.compact} />}
        </For>
      </div>
      <Modal.Content isOpen={open} size="sm" placement="center">
        <Modal.Body class="flex justify-center p-2">{selected() && <HeatingRoomCard zoneId={selected()!} class="max-w-none shadow-none" />}</Modal.Body>
      </Modal.Content>
    </>
  );
}

function RoomTile(props: { zone: ZoneStatus; compact?: boolean; onPick: (id: string) => void }) {
  const v = computed(() => zoneView(props.zone, entity(props.zone.entity_id)()));
  const unit = computed(() => heating()?.tariff.unit ?? "€/kWh");
  const hist = computed(() => props.zone.history);
  return (
    <button
      type="button"
      onClick={() => props.onPick(props.zone.id)}
      aria-label={t("energy.heating.tile.aria", {
        name: props.zone.name,
        reading: v().felt === null ? t("energy.heating.tile.no_reading") : t("energy.heating.tile.degrees", { temp: formatNumber(v().felt!, 1) }),
        state: stateLabel(v().state),
      })}
      class={[
        "group relative flex min-w-0 flex-col gap-2 overflow-hidden rounded-3xl border bg-surface/70 text-start shadow-sm outline-none backdrop-blur transition-[transform,box-shadow] duration-200 hover:-translate-y-0.5 hover:shadow-lg focus-visible:ring-2 focus-visible:ring-focus active:translate-y-0 motion-reduce:transition-none motion-reduce:hover:translate-y-0",
        props.compact ? "p-3" : "p-4 sm:p-5",
        stateSurface(v().state),
      ]}
    >
      <div class="flex items-start justify-between gap-2">
        <div class="min-w-0">
          <p class="truncate text-sm font-semibold text-foreground">{props.zone.name}</p>
          <p class={["flex items-center gap-1 text-xs font-medium", stateText(v().state)]}>
            {v().windowOpen && <Icon icon={Wind} size={12} />}
            {stateLabel(v().state)}
          </p>
        </div>
        <EmitterIcons zone={props.zone} size={props.compact ? 12 : 14} />
      </div>

      <div class="flex items-end justify-between gap-2">
        <p class={["font-display font-extralight leading-none tracking-tighter tabular-nums text-foreground", props.compact ? "text-3xl" : "text-5xl"]}>
          {v().felt === null ? "–" : formatNumber(v().felt!, 1)}
          <span class={["align-top text-muted", props.compact ? "text-base" : "text-2xl"]}>°</span>
        </p>
        <div class="flex flex-col items-end text-end text-[11px] leading-tight text-muted tabular-nums">
          <span>
            {t("energy.heating.room.target")} <b class="font-semibold text-foreground">{fmtTemp(v().target)}</b>
          </span>
          {!props.compact && (
            <span>
              {fmtTemp(props.zone.band.min)}–{fmtTemp(props.zone.band.max)}
            </span>
          )}
          {v().humidity !== null && !props.compact && (
            <span class="flex items-center gap-0.5">
              <Icon icon={Droplets} size={10} />
              {formatNumber(v().humidity!, 0)}%
            </span>
          )}
        </div>
      </div>

      {!props.compact && hist() && hist()!.temp.length > 1 && (
        <Sparkline
          values={hist()!.temp}
          bars={hist()!.heating}
          color={v().state === "cooling" ? COOL : HEAT}
          barColor={v().state === "cooling" ? COOL : HEAT}
          label={t("energy.heating.tile.history", { name: props.zone.name })}
        />
      )}

      <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 text-[11px] text-muted tabular-nums">
        <span class={props.zone.power_w > 0 ? stateText(v().state === "cooling" ? "cooling" : "heating") : ""}>
          {fmtPower(props.zone.power_w, props.zone.power_measured)}
        </span>
        {props.compact ? (
          v().next && <span>{t("energy.heating.tile.temp_at", { temp: fmtTemp(v().next!.temperature), time: timeOnly(v().next!.at) })}</span>
        ) : (
          <span>
            {`${formatNumber(props.zone.today_kwh, 1)} kWh · ${money(props.zone.today_cost, unit())}`}
          </span>
        )}
      </div>
      {!props.compact && v().next && (
        <p class="text-[11px] text-muted">
          {t("energy.heating.tile.next", { temp: fmtTemp(v().next!.temperature), time: timeOnly(v().next!.at) })}
        </p>
      )}
    </button>
  );
}

const dhwLabel = (s: DhwStatus["state"]) => t(`energy.heating.dhw.state.${s}`);

/** "Next charge 23:30–01:00" / "Ready for 06:30" — the plan in one line. */
function dhwNext(d: DhwStatus): string {
  if (d.state === "off") return hubText(d, "reason");
  if (d.charging && d.next_charge) return t("energy.heating.dhw.charging_until", { time: timeOnly(d.next_charge.to) });
  if (d.next_charge)
    return t(d.next_charge.kind === "legionella" ? "energy.heating.dhw.next_charge_legionella" : "energy.heating.dhw.next_charge", {
      from: timeOnly(d.next_charge.from),
      to: timeOnly(d.next_charge.to),
    });
  return d.ready_by ? t("energy.heating.dhw.ready_for", { time: timeOnly(d.ready_by) }) : hubText(d, "reason");
}

function HotWaterTile(props: { cylinder: DhwStatus; compact?: boolean }) {
  const d = computed(() => props.cylinder);
  const busy = signal(false);
  const now = async () => {
    busy.set(true);
    await heatingCall("hot_water_now", { id: d().id });
    busy.set(false);
  };
  const level = computed(() => Math.round((d().charge_level ?? 0) * 100));
  return (
    <div
      role="group"
      aria-label={t("energy.heating.tile.aria", {
        name: d().name,
        reading: d().temperature === null ? t("energy.heating.tile.no_reading") : t("energy.heating.tile.degrees", { temp: formatNumber(d().temperature!, 0) }),
        state: dhwLabel(d().state),
      })}
      class={[
        "relative flex min-w-0 flex-col gap-2 overflow-hidden rounded-3xl border bg-surface/70 shadow-sm backdrop-blur",
        props.compact ? "p-3" : "p-4 sm:p-5",
        d().charging ? "border-orange-400/40" : "border-separator",
      ]}
    >
      <div class="flex items-start justify-between gap-2">
        <div class="min-w-0">
          <p class="truncate text-sm font-semibold text-foreground">{d().name}</p>
          <p class={["text-xs font-medium", d().charging ? "text-orange-500" : d().state === "ready" ? "text-success" : "text-muted"]}>
            {dhwLabel(d().state)}
            {d().sensor_failed && ` · ${t("energy.heating.dhw.sensor_offline")}`}
          </p>
        </div>
        <Icon icon={ShowerHead} size={props.compact ? 12 : 14} class="text-muted" />
      </div>
      <div class="flex items-end justify-between gap-3">
        <p
          class={["font-display font-extralight leading-none tracking-tighter tabular-nums text-foreground", props.compact ? "text-3xl" : "text-5xl"]}
          title={d().estimated ? t("energy.heating.dhw.estimated") : undefined}
        >
          {d().estimated && d().temperature !== null && <span class="align-top text-base text-muted">≈</span>}
          {d().temperature === null ? "–" : formatNumber(d().temperature!, 0)}
          <span class={["align-top text-muted", props.compact ? "text-base" : "text-2xl"]}>°</span>
        </p>
        {/* Charge gauge: a vertical tank filling with hot water. */}
        <div
          class="relative h-12 w-5 overflow-hidden rounded-md border border-separator bg-surface"
          role="meter"
          aria-label={t("energy.heating.dhw.charge")}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={level()}
        >
          <div
            class="absolute inset-x-0 bottom-0 bg-gradient-to-t from-orange-500/70 to-orange-300/60 transition-[height] duration-500"
            style={{ height: `${level()}%` }}
          />
        </div>
      </div>
      <p class="truncate text-[11px] text-muted tabular-nums">{dhwNext(d())}</p>
      <div class="flex items-center justify-between gap-2 text-[11px] text-muted tabular-nums">
        <span class={d().power_w > 0 ? "text-orange-500" : ""}>
          {`${d().power_w > 0 ? fmtPower(d().power_w) : `${formatNumber(d().volume_l, 0)} L`} · ${formatNumber(d().today_kwh, 1)} kWh`}
        </span>
        <Button size="sm" variant="secondary" class="rounded-full" isPending={busy()} isDisabled={d().state === "charging"} onPress={() => void now()}>
          {t("energy.heating.dhw.now")}
        </Button>
      </div>
    </div>
  );
}

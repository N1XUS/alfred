// i18n: strict
// Mode / preset / fan / swing choices for climate entities: a wrapping row of toggle buttons (aria-pressed).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { ArrowLeftRight, Briefcase, CalendarClock, Droplets, Fan, Flame, House, Leaf, Moon, Plane, Power, Snowflake, Sparkles, Zap } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { modeWord } from "../parts.tsx";
import type { IconData } from "../../lib/icons.ts";
import { climateFanModes, climateHvacModes, climatePresets, climateSwingModes } from "../caps.ts";
import { t } from "../../lib/i18n.ts";

const MODE_ICONS: Record<string, IconData> = {
  off: Power,
  heat: Flame,
  cool: Snowflake,
  heat_cool: ArrowLeftRight,
  auto: Sparkles,
  dry: Droplets,
  fan_only: Fan,
  eco: Leaf,
  away: Plane,
  home: House,
  sleep: Moon,
  boost: Zap,
  comfort: House,
  activity: Briefcase,
  schedule: CalendarClock,
};

/** Mode / preset / fan / swing value in words: a widget key when the catalog has one, else the shared state word. */
const modeLabel = (m: string) => modeWord(m);

function ChoiceRow(props: {
  label: string;
  items: string[];
  current: string | undefined;
  compact?: boolean;
  disabled?: boolean;
  icons?: boolean;
  onPick: (v: string) => void;
}) {
  return (
    <div role="group" aria-label={props.label} class={["flex flex-wrap gap-1.5", props.compact && "justify-center"]}>
      {props.items.map((m) => (
        <Button
          size="sm"
          variant={props.current === m ? "primary" : "tertiary"}
          aria-pressed={props.current === m ? "true" : "false"}
          isDisabled={props.disabled}
          class={props.compact ? "h-7 px-2.5 text-xs" : undefined}
          onPress={() => props.current !== m && props.onPick(m)}
        >
          {props.icons !== false && MODE_ICONS[m] && <Icon icon={MODE_ICONS[m]} size={props.compact ? 12 : 14} />}
          {modeLabel(m)}
        </Button>
      ))}
    </div>
  );
}

function call(entityId: string, service: string, data: Record<string, unknown>) {
  void callService("climate", service, { entity_id: entityId, ...data });
}

export function HvacModeButtons(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const modes = computed(() => climateHvacModes(st()));
  return (
    <>
      {() =>
        modes().length > 1 ? (
          <ChoiceRow
            label={t("dashboards.widget.climate.mode_group")}
            items={modes()}
            current={st()?.state}
            compact={props.compact}
            disabled={isUnavailable(st())}
            onPick={(m) => call(props.entityId, "set_hvac_mode", { hvac_mode: m })}
          />
        ) : null
      }
    </>
  );
}

export function PresetButtons(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const presets = computed(() => climatePresets(st()));
  return (
    <>
      {() =>
        presets().length ? (
          <ChoiceRow
            label={t("dashboards.widget.climate.preset_group")}
            items={presets()}
            current={String(st()?.attributes.preset_mode ?? "")}
            compact={props.compact}
            disabled={isUnavailable(st())}
            onPick={(m) => call(props.entityId, "set_preset_mode", { preset_mode: m })}
          />
        ) : null
      }
    </>
  );
}

export function FanModeButtons(props: { entityId: string }) {
  const st = entity(props.entityId);
  const modes = computed(() => climateFanModes(st()));
  return (
    <>
      {() =>
        modes().length ? (
          <ChoiceRow
            label={t("dashboards.widget.climate.fan_group")}
            items={modes()}
            icons={false}
            current={String(st()?.attributes.fan_mode ?? "")}
            disabled={isUnavailable(st())}
            onPick={(m) => call(props.entityId, "set_fan_mode", { fan_mode: m })}
          />
        ) : null
      }
    </>
  );
}

export function SwingModeButtons(props: { entityId: string }) {
  const st = entity(props.entityId);
  const modes = computed(() => climateSwingModes(st()));
  return (
    <>
      {() =>
        modes().length ? (
          <ChoiceRow
            label={t("dashboards.widget.climate.swing_group")}
            items={modes()}
            icons={false}
            current={String(st()?.attributes.swing_mode ?? "")}
            disabled={isUnavailable(st())}
            onPick={(m) => call(props.entityId, "set_swing_mode", { swing_mode: m })}
          />
        ) : null
      }
    </>
  );
}

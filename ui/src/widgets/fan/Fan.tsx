// i18n: strict
// fan.full: speed, preset modes, oscillation and direction (each only when the fan supports it). Also the detail panel.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { RotateCcw, RotateCw } from "lucide";
import { CHIP_ROW, CHIP_SOLID, SAME_LIST, firstKey } from "../../components/toggleClasses.ts";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { FanSpeedSlider } from "../../components/controls.tsx";
import { fanHasDirection, fanHasOscillate, fanHasSpeed, fanPresets } from "../caps.ts";
import { modeWord, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

function call(entityId: string, service: string, data: Record<string, unknown> = {}) {
  void callService("fan", service, { entity_id: entityId, ...data });
}

export function FanControls(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const presets = computed(() => fanPresets(st()), SAME_LIST);
  const disabled = () => isUnavailable(st());
  return (
    <div class="flex flex-col gap-3">
      {fanHasSpeed(st()) && <FanSpeedSlider state={st} showOutput={!props.compact} />}
      {presets().length > 0 && (
        <ToggleButtonGroup
          aria-label={t("dashboards.widget.fan.preset_group")}
          selectionMode="single"
          disallowEmptySelection
          isDetached
          size="sm"
          selectedKey={String(st()?.attributes.preset_mode ?? "")}
          isDisabled={disabled()}
          class={CHIP_ROW}
          onSelectionChange={(keys) => {
            const p = firstKey(keys);
            if (p !== undefined && p !== st()?.attributes.preset_mode) call(props.entityId, "set_preset_mode", { preset_mode: p });
          }}
        >
          {presets().map((p) => (
            <ToggleButton id={p} class={props.compact ? `${CHIP_SOLID} h-7 px-2.5 text-xs` : CHIP_SOLID}>
              {modeWord(p)}
            </ToggleButton>
          ))}
        </ToggleButtonGroup>
      )}
      {(fanHasOscillate(st()) || fanHasDirection(st())) && (
        <div class="flex flex-wrap items-center justify-between gap-3">
          {fanHasOscillate(st()) && (
            <Switch
              size="sm"
              label={t("dashboards.widget.fan.oscillate")}
              isSelected={() => st()?.attributes.oscillating === true}
              isDisabled={() => disabled()}
              onChange={(v: boolean) => call(props.entityId, "oscillate", { oscillating: v })}
            />
          )}
          {fanHasDirection(st()) && (
            <Button
              size="sm"
              variant="tertiary"
              isDisabled={disabled()}
              aria-label={st()?.attributes.direction === "reverse" ? t("dashboards.widget.fan.direction_reverse_switch") : t("dashboards.widget.fan.direction_forward_switch")}
              onPress={() =>
                call(props.entityId, "set_direction", {
                  direction: st()?.attributes.direction === "reverse" ? "forward" : "reverse",
                })
              }
            >
              <Icon icon={st()?.attributes.direction === "reverse" ? RotateCcw : RotateCw} size={14} />
              {st()?.attributes.direction === "reverse" ? t("dashboards.widget.fan.reverse") : t("dashboards.widget.fan.forward")}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

export function FanFull(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="fan.full">
      <WidgetHeader entityId={props.entityId} />
      <div class="mt-auto">
        <FanControls entityId={props.entityId} compact={props.size === "small"} />
      </div>
    </WidgetFrame>
  );
}

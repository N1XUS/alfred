// fan.full: speed, preset modes, oscillation and direction (each only when the fan supports it). Also the detail panel.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { RotateCcw, RotateCw } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { FanSpeedSlider } from "../../components/controls.tsx";
import { cap } from "../../lib/format.ts";
import { fanHasDirection, fanHasOscillate, fanHasSpeed, fanPresets } from "../caps.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

function call(entityId: string, service: string, data: Record<string, unknown> = {}) {
  void callService("fan", service, { entity_id: entityId, ...data });
}

export function FanControls(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const presets = computed(() => fanPresets(st()));
  const disabled = () => isUnavailable(st());
  return (
    <div class="flex flex-col gap-3">
      {fanHasSpeed(st()) && <FanSpeedSlider state={st} showOutput={!props.compact} />}
      {presets().length > 0 && (
        <div role="group" aria-label="Preset mode" class="flex flex-wrap gap-1.5">
          {presets().map((p) => (
            <Button
              size="sm"
              class={props.compact ? "h-7 px-2.5 text-xs" : undefined}
              variant={st()?.attributes.preset_mode === p ? "primary" : "tertiary"}
              aria-pressed={st()?.attributes.preset_mode === p ? "true" : "false"}
              isDisabled={disabled()}
              onPress={() => call(props.entityId, "set_preset_mode", { preset_mode: p })}
            >
              {cap(p.replace(/_/g, " "))}
            </Button>
          ))}
        </div>
      )}
      {(fanHasOscillate(st()) || fanHasDirection(st())) && (
        <div class="flex flex-wrap items-center justify-between gap-3">
          {fanHasOscillate(st()) && (
            <Switch
              size="sm"
              label="Oscillate"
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
              aria-label={`Direction: ${st()?.attributes.direction === "reverse" ? "reverse" : "forward"}. Switch direction`}
              onPress={() =>
                call(props.entityId, "set_direction", {
                  direction: st()?.attributes.direction === "reverse" ? "forward" : "reverse",
                })
              }
            >
              <Icon icon={st()?.attributes.direction === "reverse" ? RotateCcw : RotateCw} size={14} />
              {st()?.attributes.direction === "reverse" ? "Reverse" : "Forward"}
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

// Full thermostat panel for the detail dialog: dial, modes, presets, fan / swing modes, humidity and the weekly schedule.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Tabs } from "@rivetjs/ui/tabs";
import { Droplets, Thermometer } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { EntitySlider } from "../../components/controls.tsx";
import { formatNumber } from "../../lib/format.ts";
import { CLIMATE, climateFanModes, climateLimits, climatePresets, climateSwingModes, feature, num } from "../caps.ts";
import { ThermostatDial } from "./Dial.tsx";
import { FanModeButtons, HvacModeButtons, PresetButtons, SwingModeButtons } from "./ModeButtons.tsx";
import { ScheduleEditor } from "./Schedule.tsx";

function Section(props: { title: string; children?: Content }) {
  return (
    <section class="flex flex-col gap-2">
      <h4 class="text-xs font-semibold uppercase tracking-wide text-muted">{props.title}</h4>
      {props.children}
    </section>
  );
}

export function ThermostatPanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const limits = computed(() => climateLimits(st()));
  const humidity = computed(() => num(st()?.attributes.current_humidity));
  const targetHumidity = computed(() => num(st()?.attributes.humidity));
  const canHumidity = computed(() => feature(st(), "target_humidity", CLIMATE.TARGET_HUMIDITY) || targetHumidity() !== undefined);
  return (
    <div class="flex flex-col gap-4">
      <div class="flex justify-center">
        <ThermostatDial entityId={props.entityId} class="w-full max-w-[18rem]" />
      </div>
      <Tabs class="w-full">
        <Tabs.List aria-label="Thermostat sections">
          <Tabs.Tab id="modes">Modes</Tabs.Tab>
          <Tabs.Tab id="schedule">Schedule</Tabs.Tab>
        </Tabs.List>
        <Tabs.Panel id="modes" class="flex flex-col gap-5 pt-4">
          <Section title="Mode">
            <HvacModeButtons entityId={props.entityId} />
          </Section>
          {climatePresets(st()).length > 0 && (
            <Section title="Preset">
              <PresetButtons entityId={props.entityId} />
            </Section>
          )}
          {climateFanModes(st()).length > 0 && (
            <Section title="Fan">
              <FanModeButtons entityId={props.entityId} />
            </Section>
          )}
          {climateSwingModes(st()).length > 0 && (
            <Section title="Swing">
              <SwingModeButtons entityId={props.entityId} />
            </Section>
          )}
          {canHumidity() && (
            <Section title="Target humidity">
              <EntitySlider
                label="Target humidity"
                value={() => targetHumidity() ?? 50}
                min={num(st()?.attributes.min_humidity) ?? 30}
                max={num(st()?.attributes.max_humidity) ?? 99}
                showOutput
                format={(n) => `${n}%`}
                disabled={() => isUnavailable(st())}
                onCommit={(v) =>
                  void callService("climate", "set_humidity", {
                    entity_id: props.entityId,
                    humidity: v,
                  })
                }
              />
            </Section>
          )}
          <div class="flex flex-wrap gap-x-5 gap-y-1 text-xs text-muted">
            <span class="flex items-center gap-1">
              <Icon icon={Thermometer} size={12} />
              Range {formatNumber(limits().min)}–{formatNumber(limits().max)}° · step {formatNumber(limits().step, 2)}°
            </span>
            {humidity() !== undefined && (
              <span class="flex items-center gap-1">
                <Icon icon={Droplets} size={12} />
                Humidity {formatNumber(humidity()!)}%
              </span>
            )}
          </div>
        </Tabs.Panel>
        <Tabs.Panel id="schedule" class="pt-4">
          {() => <ScheduleEditor entityId={props.entityId} />}
        </Tabs.Panel>
      </Tabs>
    </div>
  );
}

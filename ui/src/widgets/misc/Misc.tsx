// i18n: strict
// Small alternative widgets: lock.button, select.buttons, number.stepper, number.input.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { NumberField } from "@rivetjs/ui/number-field";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { Lock, LockOpen } from "lucide";
import { CHIP_ROW, CHIP_SOLID, SAME_LIST, firstKey } from "../../components/toggleClasses.ts";
import { callService, domainOf, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { formatNumber, formatState } from "../../lib/format.ts";
import { list, num } from "../caps.ts";
import { EntityTitle, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { FIELD_CLASS } from "../../components/common.tsx";
import { t } from "../../lib/i18n.ts";

export function LockButtonWidget(props: WidgetProps) {
  const st = entity(props.entityId);
  const locked = () => st()?.state === "locked";
  const busy = () => st()?.state === "locking" || st()?.state === "unlocking";
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="lock.button">
      <EntityTitle entityId={props.entityId} />
      <div class="flex flex-1 items-center justify-center">
        <button
          type="button"
          class={[
            "flex size-20 items-center justify-center rounded-full border-2 outline-none transition-[transform,background-color,border-color] duration-200 focus-visible:ring-4 focus-visible:ring-focus active:scale-95 disabled:opacity-50",
            locked() ? "border-success/40 bg-success-soft text-success-soft-foreground" : "border-danger/40 bg-danger-soft text-danger-soft-foreground",
            busy() && "animate-pulse",
          ]}
          aria-label={locked() ? t("dashboards.widget.lock.unlock") : t("dashboards.widget.lock.lock")}
          disabled={isUnavailable(st()) || busy()}
          onClick={() =>
            void callService("lock", locked() ? "unlock" : "lock", {
              entity_id: props.entityId,
            })
          }
        >
          <Icon icon={locked() ? Lock : LockOpen} size={34} />
        </button>
      </div>
      <p class="text-center text-xs text-muted" aria-live="polite">
        {busy() ? formatState(st()) : locked() ? t("dashboards.widget.lock.tap_unlock") : t("dashboards.widget.lock.tap_lock")}
      </p>
    </WidgetFrame>
  );
}

export function SelectButtons(props: WidgetProps) {
  const st = entity(props.entityId);
  const options = computed(() => list(st()?.attributes.options), SAME_LIST);
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="select.buttons">
      <WidgetHeader entityId={props.entityId} />
      <ToggleButtonGroup
        aria-label={t("dashboards.widget.select.options")}
        selectionMode="single"
        disallowEmptySelection
        isDetached
        size="sm"
        selectedKey={st()?.state ?? null}
        isDisabled={isUnavailable(st())}
        class={`${CHIP_ROW} mt-auto`}
        onSelectionChange={(keys) => {
          const o = firstKey(keys);
          if (o !== undefined && o !== st()?.state)
            void callService(domainOf(props.entityId), "select_option", {
              entity_id: props.entityId,
              option: o,
            });
        }}
      >
        {options().map((o) => (
          <ToggleButton id={o} class={CHIP_SOLID}>
            {o}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
    </WidgetFrame>
  );
}

function NumberWidget(props: WidgetProps & { variant: "stepper" | "input" }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const value = computed(() => num(st()?.state));
  const set = (v: number) => {
    if (!Number.isFinite(v) || v === value()) return;
    void callService(domainOf(props.entityId), "set_value", {
      entity_id: props.entityId,
      value: v,
    });
  };
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget={`number.${props.variant}`}>
      <WidgetHeader
        entityId={props.entityId}
        subtitle={value() !== undefined ? `${formatNumber(value()!, 2)} ${a().unit_of_measurement ?? ""}` : formatState(st())}
      />
      <div class="mt-auto">
        <NumberField
          class={FIELD_CLASS.numberField}
          aria-label={t("dashboards.widget.number.value")}
          value={value() ?? 0}
          minValue={num(a().min) ?? 0}
          maxValue={num(a().max) ?? 100}
          step={num(a().step) ?? 1}
          isDisabled={isUnavailable(st())}
          onChange={set}
        >
          <NumberField.Group class="w-full">
            {props.variant === "stepper" && <NumberField.DecrementButton />}
            <NumberField.Input class="w-full min-w-0 text-center" />
            {props.variant === "stepper" && <NumberField.IncrementButton />}
          </NumberField.Group>
        </NumberField>
      </div>
    </WidgetFrame>
  );
}

export const NumberStepper = (props: WidgetProps) => <NumberWidget {...props} variant="stepper" />;
export const NumberInputWidget = (props: WidgetProps) => <NumberWidget {...props} variant="input" />;

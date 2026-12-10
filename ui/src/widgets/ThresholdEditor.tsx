// i18n: strict
// Editor for sensor.big_icon threshold rules: "below X → color + icon", ending with an "otherwise" rule.
import { Icon } from "@rivetjs/kit/icon";
import { Button } from "@rivetjs/ui/button";
import { Pick } from "../components/Pick.tsx";
import { NumberField } from "@rivetjs/ui/number-field";
import { Plus, RotateCcw, Trash2 } from "lucide";
import { FIELD, FIELD_CLASS } from "../components/common.tsx";
import { RULE_ICON_NAMES, RULE_ICONS, TONE_NAMES, TONES, type ThresholdRule, type ToneName } from "./sensor/thresholds.ts";
import { Tip } from "../components/Tip.tsx";
import { t } from "../lib/i18n.ts";

export function ThresholdEditor(props: { rules: () => ThresholdRule[]; preset: ThresholdRule[]; unit?: string; onChange: (rules: ThresholdRule[]) => void }) {
  /** Bounded rules ascending, then the open-ended one. */
  const ordered = () => {
    const r = props.rules();
    const bounded = r.filter((x) => x.below !== null).sort((a, b) => a.below! - b.below!);
    const open = r.find((x) => x.below === null) ?? {
      below: null,
      color: "blue" as ToneName,
      icon: "gauge",
    };
    return [...bounded, open];
  };
  const set = (i: number, p: Partial<ThresholdRule>) => props.onChange(ordered().map((r, j) => (j === i ? { ...r, ...p } : r)));
  const remove = (i: number) => props.onChange(ordered().filter((_, j) => j !== i));
  const add = () => {
    const list = ordered();
    const bounded = list.filter((x) => x.below !== null);
    const lastBound = bounded.length ? bounded[bounded.length - 1].below! : 0;
    props.onChange([...bounded, { below: lastBound + 10, color: "green", icon: "gauge" }, list[list.length - 1]]);
  };
  return (
    <fieldset class="flex flex-col gap-2">
      <legend class="mb-1 text-sm font-medium">
        {props.unit ? t("dashboards.widget.threshold.title_unit", { unit: props.unit }) : t("dashboards.widget.threshold.title")}
      </legend>
      {() =>
        ordered().map((rule, i, all) => (
          <div class="grid grid-cols-[6.5rem_minmax(0,1fr)_minmax(0,1fr)_2rem] items-center gap-2">
            {rule.below === null ? (
              <span class="text-sm text-muted">{all.length > 1 ? t("dashboards.widget.threshold.otherwise") : t("dashboards.widget.threshold.always")}</span>
            ) : (
              <div class="flex min-w-0 items-center gap-1">
                <span class="text-sm text-muted" aria-hidden="true">
                  {/* i18n-ignore */}
                  &lt;
                </span>
                <NumberField
                  class={`${FIELD_CLASS.numberField} min-w-0 flex-1`}
                  aria-label={props.unit ? t("dashboards.widget.threshold.below_unit", { n: i + 1, unit: props.unit }) : t("dashboards.widget.threshold.below", { n: i + 1 })}
                  value={rule.below}
                  formatOptions={{ maximumFractionDigits: 2 }}
                  onChange={(v: number) => Number.isFinite(v) && set(i, { below: v })}
                >
                  <NumberField.Group>
                    <NumberField.Input class="w-full min-w-0" />
                  </NumberField.Group>
                </NumberField>
              </div>
            )}
            <div class="flex min-w-0 items-center gap-1.5">
              <span aria-hidden="true" class="size-4 shrink-0 rounded-full" style={{ background: TONES[rule.color] }} />
              <Pick
                variant={FIELD}
                class="pick-fluid min-w-0 flex-1"
                aria-label={t("dashboards.widget.threshold.color", { n: i + 1 })}
                items={TONE_NAMES.map((tone) => ({ value: tone, label: t(`dashboards.widget.threshold.tone.${tone}`) }))}
                value={rule.color}
                onChange={(v: string) => set(i, { color: v as ToneName })}
              />
            </div>
            <div class="flex min-w-0 items-center gap-1.5">
              <Icon icon={RULE_ICONS[rule.icon] ?? RULE_ICONS.gauge} size={16} class="shrink-0" style={{ color: TONES[rule.color] }} />
              <Pick
                variant={FIELD}
                class="pick-fluid min-w-0 flex-1"
                aria-label={t("dashboards.widget.threshold.icon", { n: i + 1 })}
                items={RULE_ICON_NAMES.map((n) => ({
                  value: n,
                  label: t(`dashboards.widget.threshold.icon_name.${n.replace(/-/g, "_")}`),
                }))}
                value={rule.icon}
                onChange={(v: string) => set(i, { icon: v })}
              />
            </div>
            {rule.below === null ? (
              <span class="size-8" />
            ) : (
              <Tip label={t("dashboards.widget.threshold.remove")}>
                <Button isIconOnly size="sm" variant="ghost" aria-label={t("dashboards.widget.threshold.remove_n", { n: i + 1 })} onPress={() => remove(i)}>
                  <Icon icon={Trash2} size={14} />
                </Button>
              </Tip>
            )}
          </div>
        ))
      }
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="secondary" onPress={add}>
          <Icon icon={Plus} size={14} />
          {t("dashboards.widget.threshold.add")}
        </Button>
        <Button size="sm" variant="ghost" onPress={() => props.onChange(props.preset)}>
          <Icon icon={RotateCcw} size={14} />
          {t("dashboards.widget.threshold.reset")}
        </Button>
      </div>
    </fieldset>
  );
}

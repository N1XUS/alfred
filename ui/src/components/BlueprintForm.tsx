// i18n: strict
// Blueprint input form: one control per input, chosen from its HA selector (entity, device, area, number, boolean,
// text, select, time, duration, action, trigger, condition, target, template, object). Values are plain JSON, sent
// as `use_blueprint.input`; empty values are dropped so the hub applies the blueprint defaults.
import { NumInput, TimeInput } from "./DateTimeInputs.tsx";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { Chip } from "@rivetjs/ui/chip";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { Pick } from "./Pick.tsx";
import { SuggestInput } from "./SuggestInput.tsx";
import { Slider } from "@rivetjs/ui/slider";
import { Switch } from "@rivetjs/ui/switch";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { TextArea } from "@rivetjs/ui/textarea";
import { ChevronDown, ChevronRight, X } from "lucide";
import { areas, devices } from "../api/store.ts";
import type { Blueprint, BlueprintInput, Dict, Selector } from "../api/types.ts";
import { entity, entityIds } from "../api/ws.ts";
import { FIELD } from "./common.tsx";
import { CHIP_ROW, CHIP_SOLID } from "./toggleClasses.ts";
import { JsonField, StepList, TemplateField, type StepKind } from "./StepEditor.tsx";
import { parseDuration } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { EntityField } from "./EntityField.tsx";

type Opts = Dict;

/** Selector type and its options (`{ entity: {...} }` → ["entity", {...}]). */
function selectorType(s: Selector): [string, Opts] {
  if (!s || typeof s !== "object") return ["", {}];
  const [k] = Object.keys(s);
  if (!k) return ["", {}];
  return [k, (s[k] as Opts | null) ?? {}];
}

const isEmpty = (v: unknown) => v === undefined || v === null || v === "" || (Array.isArray(v) && v.length === 0);

/** Drop empty values (the hub then uses the blueprint default). */
export function cleanInputs(values: Dict): Dict {
  const out: Dict = {};
  for (const [k, v] of Object.entries(values)) if (!isEmpty(v)) out[k] = v;
  return out;
}

/** Required inputs without a value → message per input key. Selector checks happen on the hub. */
export function validateInputs(bp: { inputs: BlueprintInput[] }, values: Dict): Record<string, string> {
  const errors: Record<string, string> = {};
  for (const i of bp.inputs) if (i.required && isEmpty(values[i.key])) errors[i.key] = t("automations.bpf.required");
  return errors;
}

const asList = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : isEmpty(v) ? [] : [String(v)]);
const strList = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : typeof v === "string" && v ? [v] : []);

/** Entity filters of an entity selector: top-level domain/device_class plus `filter:` (any may match). */
function entityFilters(o: Opts): { domains: string[]; classes: string[] }[] {
  const out: { domains: string[]; classes: string[] }[] = [];
  const top = { domains: strList(o.domain), classes: strList(o.device_class) };
  if (top.domains.length || top.classes.length) out.push(top);
  const f = o.filter;
  for (const x of (Array.isArray(f) ? f : f && typeof f === "object" ? [f] : []) as Dict[]) {
    const e = { domains: strList(x.domain), classes: strList(x.device_class) };
    if (e.domains.length || e.classes.length) out.push(e);
  }
  return out;
}

function matchingEntities(o: Opts): string[] {
  const filters = entityFilters(o);
  if (!filters.length) return entityIds();
  return entityIds().filter((id) => {
    const domain = id.split(".")[0];
    const cls = entity(id)()?.attributes?.device_class as string | undefined;
    return filters.some((f) => (!f.domains.length || f.domains.includes(domain)) && (!f.classes.length || !cls || f.classes.includes(cls)));
  });
}

export function BlueprintForm(props: { blueprint: Blueprint; values: Signal<Dict>; errors?: () => Record<string, string>; idPrefix: string }) {
  const bp = untrack(() => props.blueprint);
  const loose = bp.inputs.filter((i) => !i.section);
  const set = (k: string, v: unknown) => props.values.update((o) => ({ ...o, [k]: v }));
  const field = (i: BlueprintInput) => (
    <InputField input={i} value={() => props.values()[i.key]} onChange={(v) => set(i.key, v)} error={() => props.errors?.()[i.key]} idPrefix={props.idPrefix} />
  );
  if (!bp.inputs.length) return <p class="text-sm text-muted">{t("automations.bpf.no_inputs")}</p>;
  return (
    <div class="flex flex-col gap-5">
      {loose.map(field)}
      {bp.sections.map((s) => (
        <InputSectionBox section={s.name} description={s.description} collapsed={s.collapsed}>
          {bp.inputs.filter((i) => i.section === s.key).map(field)}
        </InputSectionBox>
      ))}
    </div>
  );
}

function InputSectionBox(props: { section: string; description?: string; collapsed: boolean; children?: unknown }) {
  const open = signal(untrack(() => !props.collapsed));
  return (
    <section class="rounded-xl border border-separator">
      <button
        type="button"
        class="flex w-full items-center gap-2 px-3 py-2 text-start text-sm font-medium outline-none hover:bg-surface-secondary/60 focus-visible:ring-2 focus-visible:ring-focus"
        aria-expanded={open()}
        onClick={() => open.update((v) => !v)}
      >
        <Icon icon={open() ? ChevronDown : ChevronRight} size={16} class={open() ? "" : "rtl:-scale-x-100"} />
        {props.section}
      </button>
      {open() && (
        <div class="flex flex-col gap-5 border-t border-separator px-3 py-3">
          {props.description && <p class="text-xs text-muted">{props.description}</p>}
          {props.children as never}
        </div>
      )}
    </section>
  );
}

/** One input: label, the control for its selector, then its error or description. */
export function InputField(props: { input: BlueprintInput; value: () => unknown; onChange: (v: unknown) => void; error: () => string | undefined; idPrefix: string }) {
  const i = untrack(() => props.input);
  const id = `${props.idPrefix}-${i.key}`;
  const [type, opts] = selectorType(i.selector);
  const label = i.name + (i.required ? " *" : "");
  const placeholder = i.default !== undefined && i.default !== null && typeof i.default !== "object" ? t("automations.bpf.default", { value: String(i.default) }) : "";
  return (
    <div class="flex flex-col gap-1.5">
      {type !== "boolean" && (
        <Label for={id} class="text-sm">
          {label}
        </Label>
      )}
      <SelectorControl id={id} type={type} opts={opts} label={label} placeholder={placeholder} value={props.value} onChange={props.onChange} input={i} />
      {props.error() ? <p class="text-xs text-danger">{props.error()}</p> : i.description ? <p class="text-xs text-muted">{i.description}</p> : null}
    </div>
  );
}

/** The native control for an HA selector (entity, device, area, number, time, select, …; JSON for the rest). */
export function SelectorControl(props: {
  id: string;
  type: string;
  opts: Opts;
  label: string;
  placeholder: string;
  value: () => unknown;
  onChange: (v: unknown) => void;
  input: BlueprintInput;
}) {
  const o = props.opts;
  const multiple = !!o.multiple;
  switch (props.type) {
    case "entity":
      return <EntityPicker id={props.id} opts={o} multiple={multiple} value={props.value} onChange={props.onChange} placeholder={props.placeholder} />;
    case "device":
      return (
        <IdPicker
          id={props.id}
          multiple={multiple}
          items={() => devices().map((d) => ({ value: d.id, label: d.name || d.id }))}
          value={props.value}
          onChange={props.onChange}
          noun="device"
        />
      );
    case "area":
      return (
        <IdPicker
          id={props.id}
          multiple={multiple}
          items={() => areas().map((a) => ({ value: a.id, label: a.name }))}
          value={props.value}
          onChange={props.onChange}
          noun="area"
        />
      );
    case "number":
      return <NumberControl id={props.id} opts={o} value={props.value} onChange={props.onChange} placeholder={props.placeholder} label={props.label} />;
    case "boolean":
      return (
        <Switch
          isSelected={() => (props.value() === undefined ? props.input.default === true : props.value() === true)}
          onChange={(v: boolean) => props.onChange(v)}
          label={props.label}
        />
      );
    case "select":
      return <SelectControl id={props.id} opts={o} multiple={multiple} value={props.value} onChange={props.onChange} placeholder={props.placeholder} label={props.label} />;
    case "time":
      return <TimeInput id={props.id} seconds value={() => String(props.value() ?? "")} onChange={(s) => props.onChange(s)} />;
    case "duration":
      return <DurationControl id={props.id} value={props.value} onChange={props.onChange} fallback={props.input.default} />;
    case "action":
    case "trigger":
    case "condition":
      return (
        <StepList
          kind={props.type as StepKind}
          nested
          value={() => (Array.isArray(props.value()) ? (props.value() as Dict[]) : props.value() ? [props.value() as Dict] : [])}
          onChange={(l) => props.onChange(l)}
          emptyText={t("automations.bpf.none")}
        />
      );
    case "target":
      return <TargetControl id={props.id} opts={o} value={props.value} onChange={props.onChange} />;
    case "template":
      return <TemplateField label={props.label} value={String(props.value() ?? "")} onChange={(v) => props.onChange(v)} />;
    case "text":
    case "icon":
    case "":
      if (props.type === "" || o.multiline) {
        return props.type === "" ? (
          <JsonField label={props.label} value={props.value() ?? props.input.default ?? ""} onChange={(v) => props.onChange(v)} rows={2} />
        ) : (
          <TextArea
            variant={FIELD}
            id={props.id}
            class="min-h-[4.5rem] w-full"
            placeholder={props.placeholder}
            value={() => String(props.value() ?? "")}
            onInput={(e) => props.onChange(e.currentTarget.value)}
          />
        );
      }
      return (
        <Input
          variant={FIELD}
          id={props.id}
          type={o.type === "password" ? "password" : "text"}
          autoComplete="off"
          placeholder={props.placeholder}
          value={() => String(props.value() ?? "")}
          onInput={(e) => props.onChange(e.currentTarget.value)}
        />
      );
    default:
      // object and anything we do not render specially: JSON.
      return <JsonField label={props.label} value={props.value() ?? props.input.default ?? {}} onChange={(v) => props.onChange(v)} rows={4} />;
  }
}

/** Chips for the chosen values with a remove button each. */
function Chosen(props: { values: string[]; label: (v: string) => string; onRemove: (v: string) => void }) {
  return (
    <div class="flex flex-wrap gap-1.5">
      {props.values.map((v) => (
        <Chip size="sm" variant="soft">
          <span class="font-mono text-xs">{props.label(v)}</span>
          <button
            type="button"
            class="ms-1 rounded outline-none focus-visible:ring-2 focus-visible:ring-focus"
            aria-label={t("automations.entity.remove", { name: props.label(v) })}
            onClick={() => props.onRemove(v)}
          >
            <Icon icon={X} size={12} />
          </button>
        </Chip>
      ))}
    </div>
  );
}

function EntityPicker(props: { id: string; opts: Opts; multiple: boolean; value: () => unknown; onChange: (v: unknown) => void; placeholder?: string }) {
  const options = computed(() => matchingEntities(props.opts));
  const suggestions = computed(() => options().map((id) => ({ id })));
  if (!props.multiple) {
    return (
      <SuggestInput
        id={props.id}
        aria-label={t("automations.entity.label")}
        options={suggestions()}
        placeholder={props.placeholder || "domain.object_id"}
        value={String(props.value() ?? "")}
        onChange={(v) => props.onChange(v.trim())}
      />
    );
  }
  const matching = computed(() => new Set(options()));
  return (
    <EntityField
      id={props.id}
      multiple
      placeholder={t("automations.bpf.add_entity")}
      filter={(id) => matching().has(id)}
      value={() => asList(props.value())}
      onChange={(v) => props.onChange(v ?? [])}
    />
  );
}

function IdPicker(props: {
  id: string;
  multiple: boolean;
  items: () => { value: string; label: string }[];
  value: () => unknown;
  onChange: (v: unknown) => void;
  noun: "area" | "device";
}) {
  const labelOf = (v: string) => props.items().find((x) => x.value === v)?.label ?? v;
  if (!props.multiple) {
    return (
      <Pick
        variant={FIELD}
        aria-label={t("automations.bpf.noun", { noun: props.noun })}
        items={[{ value: "", label: t("automations.bpf.choose_noun", { noun: props.noun }) }, ...props.items()]}
        value={String(props.value() ?? "")}
        onChange={(v: string) => props.onChange(v || undefined)}
      />
    );
  }
  return (
    <div class="flex flex-col gap-2">
      <Chosen values={asList(props.value())} label={labelOf} onRemove={(v) => props.onChange(asList(props.value()).filter((x) => x !== v))} />
      <Pick
        variant={FIELD}
        aria-label={t("automations.bpf.add_noun", { noun: props.noun })}
        items={[
          { value: "", label: t("automations.bpf.add_noun_placeholder", { noun: props.noun }) },
          ...props.items().filter((x) => !asList(props.value()).includes(x.value)),
        ]}
        value=""
        onChange={(v: string) => v && props.onChange([...asList(props.value()), v])}
      />
    </div>
  );
}

function NumberControl(props: { id: string; opts: Opts; value: () => unknown; onChange: (v: unknown) => void; placeholder: string; label: string }) {
  const min = typeof props.opts.min === "number" ? props.opts.min : undefined;
  const max = typeof props.opts.max === "number" ? props.opts.max : undefined;
  const step = typeof props.opts.step === "number" ? props.opts.step : props.opts.step === "any" ? "any" : 1;
  const unit = typeof props.opts.unit_of_measurement === "string" ? props.opts.unit_of_measurement : "";
  const current = () => (props.value() === undefined || props.value() === "" ? undefined : Number(props.value()));
  if (props.opts.mode === "slider" && min !== undefined && max !== undefined) {
    const local = signal(untrack(current) ?? min);
    return (
      <Slider
        class="w-full"
        aria-label={props.label}
        minValue={min}
        maxValue={max}
        step={typeof step === "number" ? step : 1}
        value={local}
        onChangeEnd={(v: number | number[]) => props.onChange(Array.isArray(v) ? v[0] : v)}
      >
        <div class="mb-1 flex justify-end text-xs text-muted">
          <span class="tabular-nums">
            {local()} {unit}
          </span>
        </div>
        <Slider.Track>
          <Slider.Fill />
          <Slider.Thumb />
        </Slider.Track>
      </Slider>
    );
  }
  return (
    <div class="flex items-center gap-2">
      <NumInput
        id={props.id}
        class="max-w-48"
        min={min}
        max={max}
        step={step === "any" ? undefined : step}
        placeholder={props.placeholder}
        value={() => current()}
        onChange={(n) => props.onChange(n ?? undefined)}
      />
      {unit && <span class="text-sm text-muted">{unit}</span>}
    </div>
  );
}

function SelectControl(props: { id: string; opts: Opts; multiple: boolean; value: () => unknown; onChange: (v: unknown) => void; placeholder: string; label?: string }) {
  const raw = (Array.isArray(props.opts.options) ? props.opts.options : []) as unknown[];
  const items = raw.map((x) =>
    x && typeof x === "object"
      ? { value: String((x as Dict).value), label: String((x as Dict).label ?? (x as Dict).value) }
      : { value: String(x), label: String(x) },
  );
  if (props.multiple) {
    const chosen = () => asList(props.value());
    return (
      <ToggleButtonGroup
        id={props.id}
        aria-label={props.label ?? t("automations.bpf.option")}
        selectionMode="multiple"
        isDetached
        size="sm"
        selectedKeys={chosen()}
        class={CHIP_ROW}
        onSelectionChange={(keys) => {
          // Keep the order already chosen, newly picked options last (as before).
          const kept = chosen().filter((x) => keys.has(x));
          props.onChange([...kept, ...items.map((it) => it.value).filter((v) => keys.has(v) && !kept.includes(v))]);
        }}
      >
        {items.map((it) => (
          <ToggleButton id={it.value} class={CHIP_SOLID}>
            {it.label}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
    );
  }
  if (props.opts.custom_value) {
    return (
      <SuggestInput
        id={props.id}
        aria-label={t("automations.bpf.option")}
        mono={false}
        options={items.map((it) => ({ id: it.value, label: it.label }))}
        value={String(props.value() ?? "")}
        onChange={(v) => props.onChange(v)}
      />
    );
  }
  return (
    <Pick
      variant={FIELD}
      aria-label={t("automations.bpf.option")}
      items={[{ value: "", label: props.placeholder || t("automations.bpf.choose") }, ...items]}
      value={String(props.value() ?? "")}
      onChange={(v: string) => props.onChange(v || undefined)}
    />
  );
}

/** Duration as editable {hours, minutes, seconds}; an object is kept as typed. */
function toParts(v: unknown): Dict {
  if (v && typeof v === "object") return v as Dict;
  const s = parseDuration(v);
  return s === null ? {} : { hours: Math.floor(s / 3600), minutes: Math.floor((s % 3600) / 60), seconds: s % 60 };
}

function DurationControl(props: { id: string; value: () => unknown; onChange: (v: unknown) => void; fallback?: unknown }) {
  const defaults = toParts(untrack(() => props.fallback));
  const parts = (): Dict => toParts(props.value());
  const set = (k: string, raw: string) => props.onChange({ hours: 0, minutes: 0, seconds: 0, ...parts(), [k]: raw === "" ? 0 : Number(raw) });
  return (
    <div class="flex flex-wrap items-center gap-2">
      {(["hours", "minutes", "seconds"] as const).map((k) => (
        <label class="flex items-center gap-1 text-sm text-muted">
          <NumInput
            id={k === "hours" ? props.id : undefined}
            class="w-20"
            min={0}
            step={1}
            aria-label={t(`automations.bpf.unit_${k}`)}
            placeholder={defaults[k] !== undefined ? String(defaults[k]) : ""}
            value={() => (typeof parts()[k] === "number" ? (parts()[k] as number) : undefined)}
            onChange={(n) => set(k, n === null ? "" : String(n))}
          />
          {t(`automations.bpf.unit_${k}`)}
        </label>
      ))}
    </div>
  );
}

function TargetControl(props: { id: string; opts: Opts; value: () => unknown; onChange: (v: unknown) => void }) {
  const obj = (): Dict => (props.value() && typeof props.value() === "object" && !Array.isArray(props.value()) ? (props.value() as Dict) : {});
  const set = (k: string, v: unknown) => {
    const next: Dict = { ...obj(), [k]: v };
    if (isEmpty(v)) delete next[k];
    props.onChange(Object.keys(next).length ? next : undefined);
  };
  const entityOpts = (props.opts.entity && typeof props.opts.entity === "object" ? props.opts.entity : {}) as Opts;
  return (
    <div class="grid gap-3 rounded-xl border border-separator p-3">
      <div class="flex flex-col gap-1">
        <span class="text-xs font-medium text-muted">{t("automations.bpf.entities")}</span>
        <EntityPicker id={props.id} opts={entityOpts} multiple value={() => obj().entity_id} onChange={(v) => set("entity_id", v)} />
      </div>
      <div class="flex flex-col gap-1">
        <span class="text-xs font-medium text-muted">{t("automations.bpf.areas")}</span>
        <IdPicker
          id={`${props.id}-areas`}
          multiple
          items={() => areas().map((a) => ({ value: a.id, label: a.name }))}
          value={() => obj().area_id}
          onChange={(v) => set("area_id", v)}
          noun="area"
        />
      </div>
      <div class="flex flex-col gap-1">
        <span class="text-xs font-medium text-muted">{t("automations.bpf.devices")}</span>
        <IdPicker
          id={`${props.id}-devices`}
          multiple
          items={() => devices().map((d) => ({ value: d.id, label: d.name || d.id }))}
          value={() => obj().device_id}
          onChange={(v) => set("device_id", v)}
          noun="device"
        />
      </div>
    </div>
  );
}

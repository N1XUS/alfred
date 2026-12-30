// Form generated from a JSON Schema object (string / number / integer / boolean / enum / password).
// Extensions: `format: "entity"` / `"entities"` (entity id picker; `x-domains` limits domains, `x-domain-from` takes
// the domain from another field's value), `x-visible: { field: [values] }` (show only for those values), and string
// arrays: `items.enum` (checkbox group) or `format: "areas"` (checkbox group of the hub's areas, by id), and
// `format: "panel-layout"` (screens of a touch panel; `x-automatic`: Alfred's own arrangement), `x-above: <field>` (a
// number that is 0 or greater than another field's), and `format: "user"` (one of the hub's users, by id; admin forms).
// i18n: strict
import type { Signal } from "@rivetjs/reactivity";
import { Pick } from "./Pick.tsx";
import { Switch } from "@rivetjs/ui/switch";
import { CheckboxGroup } from "@rivetjs/ui/checkbox-group";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { TextArea } from "@rivetjs/ui/textarea";
import type { Dict, JSONSchema } from "../api/types.ts";
import { FIELD, useLoad } from "./common.tsx";
import { api } from "../api/client.ts";
import { EntityField } from "./EntityField.tsx";
import { PanelLayoutField } from "./PanelLayoutField.tsx";
import { areas } from "../api/store.ts";
import { formatNumber } from "../lib/format.ts";
import { t, tOr } from "../lib/i18n.ts";

/** Hub message keys of a field's texts (`properties.<p>.i18n`, sent for built-in integrations; plugins send plain text). */
type FieldKeys = { title?: string; description?: string; enumNames?: (string | null)[] };
const keysOf = (p: JSONSchema) => p.i18n as FieldKeys | undefined;
/** A field's label / hint in the reader's language: `hub.<key>` when the hub sent one, else the schema's English. */
function fieldText(p: JSONSchema, field: "title" | "description"): string {
  const key = keysOf(p)?.[field];
  const english = p[field] ?? "";
  return key ? tOr(`hub.${key}`, english) : english;
}

const typeOf = (s: JSONSchema): string => (Array.isArray(s.type) ? (s.type.find((x) => x !== "null") ?? "string") : (s.type ?? (s.enum ? "string" : "string")));

/** Initial values: given options, else schema defaults. */
export function schemaDefaults(schema: JSONSchema | null, options: Dict = {}): Dict {
  const out: Dict = {};
  for (const [k, p] of Object.entries(schema?.properties ?? {})) {
    if (options[k] !== undefined) out[k] = options[k];
    else if (p.default !== undefined) out[k] = p.default;
    else if (typeOf(p) === "boolean") out[k] = false;
  }
  for (const [k, v] of Object.entries(options)) if (!(k in out)) out[k] = v;
  return out;
}

/** `x-visible: { field: [values] }`: whether the field is shown for these values (hidden fields are not validated). */
function fieldVisible(schema: JSONSchema | null, key: string, values: Dict): boolean {
  const rule = schema?.properties?.[key]?.["x-visible"] as Record<string, unknown[]> | undefined;
  return (
    !rule ||
    Object.entries(rule).every(([f, vals]) => {
      const v = values[f] ?? schema?.properties?.[f]?.default;
      return vals.map(String).includes(String(v ?? ""));
    })
  );
}

/** Validate against the subset we render; returns field → message. */
export function validateSchema(schema: JSONSchema | null, values: Dict): Record<string, string> {
  const errors: Record<string, string> = {};
  const props = schema?.properties ?? {};
  for (const k of schema?.required ?? []) {
    if (!fieldVisible(schema, k, values)) continue;
    const v = values[k];
    if (v === undefined || v === null || v === "") errors[k] = t("devices.form.required");
  }
  for (const [k, p] of Object.entries(props)) {
    const v = values[k];
    if (v === undefined || v === "" || errors[k] || !fieldVisible(schema, k, values)) continue;
    const kind = typeOf(p);
    if (kind === "integer" || kind === "number") {
      if (typeof v !== "number" || Number.isNaN(v)) errors[k] = t("devices.form.not_number");
      else if (kind === "integer" && !Number.isInteger(v)) errors[k] = t("devices.form.not_integer");
      else if (p.minimum !== undefined && v < p.minimum) errors[k] = t("devices.form.minimum", { min: formatNumber(p.minimum, 6) });
      else if (p.maximum !== undefined && v > p.maximum) errors[k] = t("devices.form.maximum", { max: formatNumber(p.maximum, 6) });
      else if (typeof p["x-above"] === "string" && v !== 0) {
        const other = props[p["x-above"]];
        const than = values[p["x-above"]] ?? other?.default;
        if (other && typeof than === "number" && v <= than) errors[k] = t("devices.form.above", { field: fieldText(other, "title") });
      }
    }
  }
  return errors;
}

/** Placeholder the hub sends instead of a secret option value (secrets are write-only). Omit it on save: the hub keeps the stored secret. */
const REDACTED = "********";

/** Drop empty strings (optional fields are omitted) and redacted placeholders (the hub keeps the stored secret). */
export function cleanValues(values: Dict): Dict {
  const out: Dict = {};
  for (const [k, v] of Object.entries(values)) if (v !== "" && v !== undefined && v !== REDACTED) out[k] = v;
  return out;
}

/** Option label of an `enum` field: translated `enumNames` entry, else the English one, else the value. */
function enumLabel(p: JSONSchema, i: number, v: unknown): string {
  const english = p.enumNames?.[i] ?? String(v);
  const key = keysOf(p)?.enumNames?.[i];
  return key ? tOr(`hub.${key}`, english) : english;
}

export function SchemaForm(props: { schema: JSONSchema | null; values: Signal<Dict>; errors?: Record<string, string>; idPrefix: string; emptyText?: string | null }) {
  const entries = Object.entries(props.schema?.properties ?? {});
  const required = new Set(props.schema?.required ?? []);
  const set = (k: string, v: unknown) => props.values.update((o) => ({ ...o, [k]: v }));

  if (!entries.length) {
    // Setup-flow steps with no fields (e.g. "press the link button") pass null: their description says it all.
    const text = props.emptyText === undefined ? t("devices.form.no_options") : props.emptyText;
    return text ? <p class="text-sm text-muted">{text}</p> : null;
  }

  return (
    <div class="flex flex-col gap-4">
      {entries.map(([key, p]) => {
        const visible = () => fieldVisible(props.schema, key, props.values());
        return <div class={visible() ? "contents" : "hidden"}>{renderField(key, p)}</div>;
      })}
    </div>
  );

  function renderField(key: string, p: JSONSchema) {
    const kind = typeOf(p);
    const label = p.title ? fieldText(p, "title") : key;
    const id = `${props.idPrefix}-${key}`;
    const err = () => props.errors?.[key];
    if (p.format === "entity" || p.format === "entities") {
      const from = p["x-domain-from"] as string | undefined;
      const domains = () =>
        from
          ? [String(props.values()[from] ?? props.schema?.properties?.[from]?.default ?? "")].filter(Boolean)
          : ((p["x-domains"] as string[] | undefined) ?? []);
      return (
        <div class="flex flex-col gap-1">
          <Label for={id} isRequired={required.has(key)} class="text-sm">
            {label}
          </Label>
          <EntityField
            id={id}
            domains={domains()}
            multiple={p.format === "entities"}
            value={() => props.values()[key]}
            onChange={(v) => set(key, v)}
            invalid={!!err()}
          />
          {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
        </div>
      );
    }
    if (p.format === "panel-layout") {
      return (
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">{label}</span>
          {p.description && <p class="text-xs text-muted">{fieldText(p, "description")}</p>}
          <PanelLayoutField
            label={label}
            value={() => props.values()[key]}
            automatic={p["x-automatic"]}
            area={() => String(props.values().area ?? props.schema?.properties?.area?.default ?? "")}
            onChange={(v) => set(key, v)}
          />
          {err() && <p class="text-xs text-danger">{err()}</p>}
        </div>
      );
    }
    if (p.format === "user") {
      return (
        <div class="flex flex-col gap-1">
          <UserPick label={label} required={required.has(key)} value={String(props.values()[key] ?? "")} onChange={(v) => set(key, v === "" ? undefined : v)} />
          {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
        </div>
      );
    }
    if (kind === "array" && (p.format === "areas" || Array.isArray(p.items?.enum))) {
      const items = () =>
        p.format === "areas"
          ? areas().map((a) => ({ value: a.id, label: a.name }))
          : (p.items?.enum ?? []).map((v) => ({ value: String(v), label: String(v) }));
      return (
        <div class="flex flex-col gap-1">
          <CheckboxGroup
            variant={FIELD}
            label={label}
            class="grid grid-cols-2 gap-x-4 [&>*:first-child]:col-span-2"
            items={items()}
            value={() => (Array.isArray(props.values()[key]) ? (props.values()[key] as unknown[]).map(String) : [])}
            onChange={(v: string[]) => set(key, v.length ? v : undefined)}
          />
          {err() ? (
            <p class="text-xs text-danger">{err()}</p>
          ) : p.format === "areas" && !areas().length ? (
            <p class="text-xs text-muted">{t("devices.form.no_areas")}</p>
          ) : p.description ? (
            <p class="text-xs text-muted">{fieldText(p, "description")}</p>
          ) : null}
        </div>
      );
    }
    if (kind === "boolean") {
      return (
        <div class="flex flex-col gap-1">
          <Switch isSelected={() => !!props.values()[key]} onChange={(v: boolean) => set(key, v)} label={label} />
          {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
        </div>
      );
    }
    if (Array.isArray(p.enum)) {
      const items = [...(required.has(key) ? [] : [{ value: "", label: "–" }]), ...p.enum.map((v, i) => ({ value: String(v), label: enumLabel(p, i, v) }))];
      return (
        <div class="flex flex-col gap-1">
          <Pick
            variant={FIELD}
            label={label + (required.has(key) ? " *" : "")}
            items={items}
            value={String(props.values()[key] ?? "")}
            onChange={(v: string) => {
              const orig = p.enum!.find((x) => String(x) === v);
              set(key, v === "" ? undefined : orig);
            }}
          />
          {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
        </div>
      );
    }
    const numeric = kind === "integer" || kind === "number";
    const example = Array.isArray(p.examples) && p.examples.length ? String(p.examples[0]) : undefined;
    if (p.format === "template" || p.format === "textarea") {
      return (
        <div class="flex flex-col gap-1">
          <Label for={id} isRequired={required.has(key)} class="text-sm">
            {label}
          </Label>
          <TextArea
            variant={FIELD}
            id={id}
            class="min-h-[4.5rem] w-full font-mono text-xs"
            spellCheck={false}
            placeholder={example ?? (p.default !== undefined ? String(p.default) : "")}
            value={() => String(props.values()[key] ?? "")}
            onInput={(e) => set(key, e.currentTarget.value)}
          />
          {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
        </div>
      );
    }
    return (
      <div class="flex flex-col gap-1">
        <Label for={id} isRequired={required.has(key)} class="text-sm">
          {label}
        </Label>
        <Input
          variant={FIELD}
          id={id}
          type={p.format === "password" ? "password" : numeric ? "number" : p.format === "uri" ? "url" : "text"}
          autoComplete={p.format === "password" ? "new-password" : "off"}
          inputMode={numeric ? (kind === "integer" ? "numeric" : "decimal") : undefined}
          min={p.minimum}
          max={p.maximum}
          step={kind === "integer" ? 1 : "any"}
          placeholder={
            props.values()[key] === REDACTED ? t("devices.form.secret_saved") : p.default !== undefined ? String(p.default) : (example ?? "")
          }
          value={() =>
            props.values()[key] === undefined || props.values()[key] === null || props.values()[key] === REDACTED ? "" : String(props.values()[key])
          }
          aria-invalid={err() ? true : undefined}
          onInput={(e) => {
            const raw = e.currentTarget.value;
            set(key, numeric ? (raw === "" ? undefined : Number(raw)) : raw);
          }}
        />
        {err() ? <p class="text-xs text-danger">{err()}</p> : p.description ? <p class="text-xs text-muted">{fieldText(p, "description")}</p> : null}
      </div>
    );
  }
}

/** `format: "user"`: pick one of the hub's users (by id). A stored id the list no longer has stays shown as the id. */
function UserPick(props: { label: string; required: boolean; value: string; onChange: (v: string) => void }) {
  const { data: users } = useLoad(() => api.users());
  const items = () => {
    const list = (users() ?? []).map((u) => ({ value: u.id, label: u.name || u.username }));
    const known = !props.value || list.some((u) => u.value === props.value);
    return [...(props.required ? [] : [{ value: "", label: "–" }]), ...(known ? [] : [{ value: props.value, label: props.value }]), ...list];
  };
  return <Pick variant={FIELD} label={props.label + (props.required ? " *" : "")} items={items()} value={props.value} onChange={props.onChange} />;
}

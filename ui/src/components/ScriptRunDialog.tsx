// Run dialog for scripts with `fields:`: one input per field (from its HA-style selector), then
// `script.turn_on` with the values as `variables`. Scripts without fields run straight away.
import { signal, type Signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import type { Dict, JSONSchema, Script } from "../api/types.ts";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "./SchemaForm.tsx";

type Field = { name?: string; description?: string; required?: boolean; default?: unknown; example?: unknown; selector?: Dict };

/** HA script `fields` → JSON Schema for SchemaForm. Unknown selectors become text inputs. */
export function fieldsSchema(fields: Dict | undefined): JSONSchema {
  const properties: Record<string, JSONSchema> = {};
  const required: string[] = [];
  for (const [key, raw] of Object.entries(fields ?? {})) {
    const f = (raw ?? {}) as Field;
    const sel = (f.selector ?? {}) as Dict;
    const kind = Object.keys(sel)[0];
    const opts = (sel[kind ?? ""] ?? {}) as Dict;
    const hint = f.description ?? (f.example !== undefined ? `e.g. ${String(f.example)}` : undefined);
    const p: JSONSchema = { title: f.name ?? key, description: hint, default: f.default };
    if (kind === "number") Object.assign(p, { type: "number", minimum: opts.min, maximum: opts.max });
    else if (kind === "boolean") p.type = "boolean";
    else if (kind === "select" && Array.isArray(opts.options)) {
      const o = opts.options as (string | { value: string; label?: string })[];
      Object.assign(p, {
        type: "string",
        enum: o.map((x) => (typeof x === "string" ? x : x.value)),
        enumNames: o.map((x) => (typeof x === "string" ? x : (x.label ?? x.value))),
      });
    } else if (kind === "entity") {
      const d = opts.domain;
      Object.assign(p, { type: "string", format: opts.multiple ? "entities" : "entity", "x-domains": d === undefined ? undefined : Array.isArray(d) ? d : [d] });
    } else p.type = "string";
    properties[key] = p;
    if (f.required) required.push(key);
  }
  return { type: "object", properties, required };
}

export const hasFields = (s: Script) => Object.keys(s.fields ?? {}).length > 0;

export function ScriptRunDialog(props: { script: Script; isOpen: Signal<boolean>; onRun: (variables: Dict) => Promise<boolean> }) {
  const schema = fieldsSchema(props.script.fields);
  const values = signal<Dict>(schemaDefaults(schema));
  const errors = signal<Record<string, string>>({});
  const busy = signal(false);
  const run = async () => {
    const errs = validateSchema(schema, values());
    errors.set(errs);
    if (Object.keys(errs).length) return;
    busy.set(true);
    const ok = await props.onRun(cleanValues(values()));
    busy.set(false);
    if (ok) props.isOpen.set(false);
  };
  return (
    <Modal.Content isOpen={props.isOpen} size="md" scroll="inside">
      <Modal.Header>
        <Modal.Heading>Run “{props.script.alias}”</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e: Event) => {
            e.preventDefault();
            void run();
          }}
        >
          {props.script.description && <p class="text-sm text-muted">{props.script.description}</p>}
          {() => <SchemaForm schema={schema} values={values} errors={errors()} idPrefix={`run-${props.script.id}`} />}
          <button type="submit" class="hidden" />
        </form>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={busy()} onPress={() => void run()}>
          Run
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

// Run dialog for scripts with `fields:`: one control per field (from its HA selector, the same controls as blueprint
// inputs), then `script.turn_on` with the values as `variables`. Scripts without fields run straight away.
import { signal, type Signal } from "@rivetjs/reactivity";
import type { BlueprintInput, Dict, Script, Selector } from "../api/types.ts";
import { cleanInputs, InputField, validateInputs } from "./BlueprintForm.tsx";
import { FormDialog } from "./common.tsx";

type Field = { name?: string; description?: string; required?: boolean; default?: unknown; example?: unknown; selector?: Selector };

/** Selectors with their own control (see SelectorControl); `object` edits JSON. */
const NATIVE = new Set(["entity", "device", "area", "number", "boolean", "select", "time", "duration", "action", "trigger", "condition", "target", "template", "text", "icon", "object"]);

/** HA script `fields` → blueprint-style inputs. A field without a selector, or with one we do not render, is a text input. */
function fieldInputs(fields: Dict | undefined): BlueprintInput[] {
  return Object.entries(fields ?? {}).map(([key, raw]) => {
    const f = (raw ?? {}) as Field;
    return {
      key,
      name: f.name ?? key,
      description: f.description ?? (f.example !== undefined ? `e.g. ${String(f.example)}` : undefined),
      default: f.default,
      selector: f.selector && NATIVE.has(Object.keys(f.selector)[0] ?? "") ? f.selector : { text: {} },
      required: !!f.required,
    };
  });
}

export const hasFields = (s: Script) => Object.keys(s.fields ?? {}).length > 0;

export function ScriptRunDialog(props: { script: Script; isOpen: Signal<boolean>; onRun: (variables: Dict) => Promise<boolean> }) {
  const inputs = fieldInputs(props.script.fields);
  // Field defaults start filled in (HA only shows them; the script gets what the form sends).
  const values = signal<Dict>(Object.fromEntries(inputs.filter((i) => i.default !== undefined).map((i) => [i.key, i.default])));
  const errors = signal<Record<string, string>>({});
  const busy = signal(false);
  const run = async () => {
    const errs = validateInputs({ inputs }, values());
    errors.set(errs);
    if (Object.keys(errs).length) return;
    busy.set(true);
    const ok = await props.onRun(cleanInputs(values()));
    busy.set(false);
    if (ok) props.isOpen.set(false);
  };
  return (
    <FormDialog open={props.isOpen} title={`Run “${props.script.alias}”`} size="md" scroll="inside" saveLabel="Run" pending={busy()} onSave={() => void run()}>
      <form
        class="flex flex-col gap-4"
        onSubmit={(e: Event) => {
          e.preventDefault();
          void run();
        }}
      >
        {props.script.description && <p class="text-sm text-muted">{props.script.description}</p>}
        {inputs.map((i) => (
          <InputField
            input={i}
            value={() => values()[i.key]}
            onChange={(v) => values.update((o) => ({ ...o, [i.key]: v }))}
            error={() => errors()[i.key]}
            idPrefix={`run-${props.script.id}`}
          />
        ))}
        <button type="submit" class="hidden" />
      </form>
    </FormDialog>
  );
}

// "Device" step in the automation editor: pick a device, then one of the ready-made triggers / conditions / actions it
// offers ("Hall sensor detects motion", "Turn on Lamp"), then fill the few fields that step needs. The saved step is the
// HA-style `{platform|condition: device, device_id, domain, entity_id, type, ...}` the hub expands itself.
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { api, errorMessage } from "../api/client.ts";
import type { Device, DeviceAutomations, DeviceStepField, DeviceStepOption, Dict } from "../api/types.ts";
import { deviceStepLabels } from "../pages/automationText.ts";
import { FIELD } from "./common.tsx";
import { Pick } from "./Pick.tsx";
import { Field } from "./StepEditor.tsx";
import { durationText } from "../lib/format.ts";

type Kind = "trigger" | "condition" | "action";
const LIST: Record<Kind, "triggers" | "conditions" | "actions"> = { trigger: "triggers", condition: "conditions", action: "actions" };

const devices = signal<Device[] | null>(null);
let devicesRequested = false;
const catalogs = new Map<string, Promise<DeviceAutomations>>();

/** Key that identifies which option a saved step is. */
export function deviceStepKey(v: Dict): string {
  return [v.entity_id ?? "", v.domain ?? "", v.type ?? "", v.subtype ?? ""].join("|");
}

function remember(c: DeviceAutomations) {
  for (const k of ["triggers", "conditions", "actions"] as const) for (const o of c[k]) deviceStepLabels.set(deviceStepKey(o.config), o.label);
}

function loadCatalog(id: string): Promise<DeviceAutomations> {
  let p = catalogs.get(id);
  if (!p) {
    p = api.deviceAutomations(id).then((c) => {
      remember(c);
      return c;
    });
    p.catch(() => catalogs.delete(id));
    catalogs.set(id, p);
  }
  return p;
}

/** Keys the step keeps when another option is picked (trigger id, alias, enabled flag). */
const KEEP = ["id", "alias", "enabled", "continue_on_error"];

export function DeviceStep(props: { kind: Kind; value: () => Dict; replace: (v: Dict) => void; patch: (p: Dict) => void }) {
  const v = props.value;
  const deviceId = computed(() => String(v().device_id ?? ""));
  const catalog = signal<DeviceAutomations | null>(null);
  const error = signal("");

  clientEffect(() => {
    if (devicesRequested) return;
    devicesRequested = true;
    api.devices().then(
      (d) => devices.set([...d].sort((a, b) => a.name.localeCompare(b.name))),
      (e) => {
        // Let the next device step (or a reopened editor) try again instead of leaving the picker empty all session.
        devicesRequested = false;
        error.set(errorMessage(e));
      },
    );
  });
  clientEffect(() => {
    const id = deviceId();
    catalog.set(null);
    if (!id) return;
    loadCatalog(id).then(
      (c) => {
        if (untrack(deviceId) === id) catalog.set(c);
      },
      (e) => error.set(errorMessage(e)),
    );
  });

  const options = computed<DeviceStepOption[]>(() => catalog()?.[LIST[props.kind]] ?? []);
  const current = computed(() => {
    const key = deviceStepKey(v());
    return options().findIndex((o) => deviceStepKey(o.config) === key);
  });
  const deviceItems = computed(() => [
    { value: "", label: "Pick a device" },
    ...(devices() ?? []).map((d) => ({ value: d.id, label: d.name })),
  ]);
  const head = (): Dict => {
    const keep: Dict = {};
    for (const k of KEEP) if (k in v()) keep[k] = v()[k];
    if (props.kind === "trigger") keep[("trigger" in v() ? "trigger" : "platform") as string] = "device";
    if (props.kind === "condition") keep.condition = "device";
    return keep;
  };
  const pickDevice = (id: string) => props.replace({ ...head(), device_id: id });
  const pickOption = (i: string) => {
    const o = options()[Number(i)];
    if (!o) return;
    const { platform: _p, condition: _c, ...cfg } = o.config;
    // A required select shows its first option as chosen: store it too, or the saved step has no value for it.
    const defaults: Dict = {};
    for (const f of o.fields ?? []) {
      const have = cfg[f.name];
      if (f.kind === "select" && f.required && f.options?.length && (have === undefined || have === null || have === "")) defaults[f.name] = f.options[0];
    }
    props.replace({ ...head(), ...cfg, ...defaults });
  };

  const what = props.kind === "trigger" ? "When" : props.kind === "condition" ? "Only if" : "Do";
  return (
    <div class="flex flex-col gap-3">
      <div class="grid gap-3 sm:grid-cols-2">
        <Pick variant={FIELD} label="Device" items={deviceItems()} value={deviceId()} onChange={pickDevice} />
        {() =>
          deviceId() ? (
            <Pick
              variant={FIELD}
              label={what}
              isDisabled={!catalog()}
              items={[
                { value: "", label: "Pick one" },
                ...options().map((o, i) => ({ value: String(i), label: o.option || o.label })),
              ]}
              value={current() < 0 ? "" : String(current())}
              onChange={pickOption}
            />
          ) : null
        }
      </div>
      {() => {
        const i = current();
        const fields = i < 0 ? [] : (options()[i]?.fields ?? []);
        deviceId();
        // Re-create the inputs only when the picked option changes (keeps focus while typing).
        return untrack(() => (fields.length ? <StepFieldInputs fields={fields} value={v} patch={props.patch} /> : null));
      }}
      {() => (error() ? <p class="text-xs text-danger">{error()}</p> : null)}
      {() =>
        deviceId() && catalog() && !options().length ? (
          <p class="text-xs text-muted">This device has nothing to offer here. Try another step type, or the entity state step.</p>
        ) : null
      }
      {() =>
        deviceId() && catalog() && current() < 0 && v().type ? (
          <p class="text-xs text-muted">
            This step ({String(v().type)}) is not offered by the device any more. Pick another one, or remove the step.
          </p>
        ) : null
      }
    </div>
  );
}

let uid = 0;

function StepFieldInputs(props: { fields: DeviceStepField[]; value: () => Dict; patch: (p: Dict) => void }) {
  const base = `dev${++uid}`;
  const text = (k: string) => () => {
    const x = props.value()[k];
    if (x && typeof x === "object" && !Array.isArray(x)) return durationText(x);
    return x === undefined || x === null ? "" : String(x);
  };
  const num = (k: string) => (s: string) => props.patch({ [k]: s.trim() === "" || Number.isNaN(Number(s)) ? undefined : Number(s) });
  const str = (k: string) => (s: string) => props.patch({ [k]: s.trim() === "" ? undefined : s });
  return (
    <div class="grid gap-3 sm:grid-cols-2">
      {props.fields.map((f) => {
        const label = f.unit && f.kind !== "percent" ? `${f.label} (${f.unit})` : f.kind === "percent" ? `${f.label} (%)` : f.label;
        switch (f.kind) {
          case "select":
            return (
              <Pick
                variant={FIELD}
                label={f.label}
                items={[...(f.required ? [] : [{ value: "", label: "Any" }]), ...(f.options ?? []).map((o) => ({ value: o, label: o.replace(/_/g, " ") }))]}
                value={text(f.name)() || (f.required ? (f.options?.[0] ?? "") : "")}
                onChange={str(f.name)}
              />
            );
          case "number":
          case "percent":
            return <Field id={`${base}-${f.name}`} label={label} type="number" value={text(f.name)} onChange={num(f.name)} />;
          case "duration":
            return <Field id={`${base}-${f.name}`} label={`${f.label} (optional)`} placeholder="00:01:00" value={text(f.name)} onChange={str(f.name)} />;
          default:
            return <Field id={`${base}-${f.name}`} label={f.required ? f.label : `${f.label} (optional)`} value={text(f.name)} onChange={str(f.name)} wide />;
        }
      })}
    </div>
  );
}

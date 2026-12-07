// Discovery config flow outside the Integrations page (e.g. "Set up" on the Bluetooth page): POST
// /api/discovery/{id}/flow → pre-filled integration form → the normal entry (or plugin options) endpoint.
// Also exports BindkeyNotice, shown above the form for devices that encrypt their advertisements (discovery property
// `encrypted: "yes"`); the Integrations page's own discovery dialog uses it too.
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { api } from "../api/client.ts";
import { discovered, discoveryApi, refreshDiscovered } from "../api/discovery.ts";
import { attempt } from "../api/store.ts";
import type { Dict, Integration } from "../api/types.ts";
import { FIELD } from "./common.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "./SchemaForm.tsx";

/** True when a discovery says the device encrypts its advertisements (BTHome / Xiaomi bindkey). */
export function needsBindkey(properties: Record<string, string> | null | undefined): boolean {
  return String(properties?.encrypted ?? "").toLowerCase() === "yes";
}

/** Short alert for encrypted BLE devices; renders nothing otherwise. */
export function BindkeyNotice(props: { properties?: Record<string, string> | null }) {
  return (
    <>
      {needsBindkey(props.properties) && (
        <Alert status="warning">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Title>Bindkey required</Alert.Title>
            <Alert.Description>
              This device encrypts its advertisements: enter its bindkey (32 hex characters; 24 for older Xiaomi devices) in the Bindkey field. Without
              it Alfred receives the advertisements but cannot read the values.
            </Alert.Description>
          </Alert.Content>
        </Alert>
      )}
    </>
  );
}

export interface DiscoveryFlowState {
  open: Signal<boolean>;
  integration: Signal<Integration | null>;
  entryId: Signal<string | null>;
  properties: Signal<Record<string, string>>;
  title: Signal<string>;
  values: Signal<Dict>;
  errors: Signal<Record<string, string>>;
  saving: Signal<boolean>;
  /** Fetches the flow and opens the dialog. */
  start: (discoveryId: string, label?: string) => Promise<void>;
}

/** Create once per page (component body); render `<DiscoveryFlowDialog flow={…} />` and call `flow.start(id)`. */
export function createDiscoveryFlow(): DiscoveryFlowState {
  const state: DiscoveryFlowState = {
    open: signal(false),
    integration: signal<Integration | null>(null),
    entryId: signal<string | null>(null),
    properties: signal<Record<string, string>>({}),
    title: signal(""),
    values: signal<Dict>({}),
    errors: signal<Record<string, string>>({}),
    saving: signal(false),
    start: async (discoveryId, label) => {
      const [flow, integrations] = await Promise.all([
        attempt(() => discoveryApi.flow(discoveryId), `Could not set up ${label ?? discoveryId}`),
        attempt(() => api.integrations(), "Could not load integrations"),
        refreshDiscovered(),
      ]);
      if (!flow || !integrations) return;
      const integration = integrations.find((i) => i.domain === flow.domain);
      if (!integration) {
        toast.danger(`${flow.domain} is not available`);
        return;
      }
      state.integration.set(integration);
      state.entryId.set(flow.entry_id);
      state.properties.set((discovered() ?? []).find((d) => d.id === discoveryId)?.properties ?? {});
      state.title.set(flow.title);
      state.values.set(schemaDefaults(integration.config_schema, flow.options));
      state.errors.set({});
      state.open.set(true);
    },
  };
  return state;
}

export function DiscoveryFlowDialog(props: { flow: DiscoveryFlowState; onSaved?: () => void }) {
  const f = props.flow;

  const save = async () => {
    const integration = f.integration();
    if (!integration) return;
    const errs = validateSchema(integration.config_schema, f.values());
    f.errors.set(errs);
    if (Object.keys(errs).length) return;
    f.saving.set(true);
    let ok: unknown;
    if (integration.kind === "plugin") {
      ok = await attempt(() => discoveryApi.setPluginOptions(integration.domain, cleanValues(f.values())), "Could not save the plugin options", "Plugin options saved");
    } else {
      const body = { title: f.title().trim() || integration.name, options: cleanValues(f.values()) };
      const entryId = f.entryId();
      const saved = await attempt(
        () => (entryId ? api.updateEntry(entryId, body) : api.createEntry(integration.domain, body)),
        "Could not save the integration",
        entryId ? "Integration updated" : "Integration added",
      );
      if (saved?.state === "failed") toast.warning(`${body.title} failed to load`, { description: saved.error ?? undefined, timeout: 8000 });
      ok = saved;
    }
    f.saving.set(false);
    if (!ok) return;
    f.open.set(false);
    void refreshDiscovered();
    props.onSaved?.();
  };

  return (
    <Modal.Content isOpen={f.open} size="md" scroll="inside">
      <Modal.Header>
        <Modal.Heading>
          {f.entryId() ? "Configure" : "Set up"} {f.integration()?.name ?? ""}
        </Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        {() => {
          const integration = f.integration();
          return integration && f.open()
            ? untrack(() => (
                <form
                  class="flex flex-col gap-4"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void save();
                  }}
                >
                  <BindkeyNotice properties={f.properties()} />
                  <TextField variant={FIELD} label="Name" value={f.title} description="Shown in lists and the logbook." />
                  <SchemaForm schema={integration.config_schema} values={f.values} errors={f.errors()} idPrefix={`flow-${integration.domain}`} />
                  <button type="submit" class="hidden" />
                </form>
              ))
            : null;
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={f.saving()} onPress={() => void save()}>
          {f.entryId() ? "Save" : "Add"}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

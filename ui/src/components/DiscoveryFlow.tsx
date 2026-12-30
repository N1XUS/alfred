// Discovery config flow outside the Integrations page (e.g. "Set up" on the Bluetooth page): POST
// /api/discovery/{id}/flow → pre-filled integration form → the normal entry (or plugin options) endpoint.
// Integrations with their own steps (`config_flow`) get those instead (SetupFlow).
// Also exports BindkeyNotice, shown above the form for devices that encrypt their advertisements (discovery property
// `encrypted: "yes"`); the Integrations page's own discovery dialog uses it too.
// i18n: strict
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
import { t } from "../lib/i18n.ts";
import { FIELD } from "./common.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "./SchemaForm.tsx";
import { SetupFlow } from "./SetupFlow.tsx";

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
            <Alert.Title>{t("devices.bindkey.title")}</Alert.Title>
            <Alert.Description>{t("devices.bindkey.text")}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
    </>
  );
}

interface DiscoveryFlowState {
  open: Signal<boolean>;
  integration: Signal<Integration | null>;
  entryId: Signal<string | null>;
  properties: Signal<Record<string, string>>;
  title: Signal<string>;
  values: Signal<Dict>;
  errors: Signal<Record<string, string>>;
  saving: Signal<boolean>;
  /** Values for the integration's own setup steps; null: the plain form. */
  steps: Signal<Dict | null>;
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
    steps: signal<Dict | null>(null),
    start: async (discoveryId, label) => {
      const [flow, integrations] = await Promise.all([
        attempt(() => discoveryApi.flow(discoveryId), t("devices.discovery.setup_failed", { name: label ?? discoveryId })),
        attempt(() => api.integrations(), t("devices.integrations.load_failed")),
        refreshDiscovered(),
      ]);
      if (!flow || !integrations) return;
      const integration = integrations.find((i) => i.domain === flow.domain);
      if (!integration) {
        toast.danger(t("devices.discovery.unavailable", { domain: flow.domain }));
        return;
      }
      state.integration.set(integration);
      state.entryId.set(flow.entry_id);
      state.properties.set((discovered() ?? []).find((d) => d.id === discoveryId)?.properties ?? {});
      state.title.set(flow.title);
      state.values.set(schemaDefaults(integration.config_schema, flow.options));
      state.errors.set({});
      state.steps.set(integration.config_flow && !flow.entry_id ? flow.options : null);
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
      ok = await attempt(
        () => discoveryApi.setPluginOptions(integration.domain, cleanValues(f.values())),
        t("devices.plugin.options_failed"),
        t("devices.plugin.options_saved"),
      );
    } else {
      const body = { title: f.title().trim() || integration.name, options: cleanValues(f.values()) };
      const entryId = f.entryId();
      const saved = await attempt(
        () => (entryId ? api.updateEntry(entryId, body) : api.createEntry(integration.domain, body)),
        t("devices.integration.save_failed"),
        entryId ? t("devices.integration.updated") : t("devices.integration.added"),
      );
      if (saved?.state === "failed") toast.warning(t("devices.integration.load_failed", { name: body.title }), { description: saved.error ?? undefined, timeout: 8000 });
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
          {f.entryId() ? t("devices.discovery.configure_title", { name: f.integration()?.name ?? "" }) : t("devices.discovery.setup_title", { name: f.integration()?.name ?? "" })}
        </Modal.Heading>
      </Modal.Header>
      {() => {
        const integration = f.integration();
        const prefill = f.steps();
        return integration && prefill && f.open()
          ? untrack(() => (
              <SetupFlow
                handler={integration.domain}
                prefill={prefill}
                onDone={(entry) => {
                  f.open.set(false);
                  if (!entry) return;
                  void refreshDiscovered();
                  props.onSaved?.();
                }}
              />
            ))
          : null;
      }}
      <Modal.Body class={f.steps() ? "hidden" : ""}>
        {() => {
          const integration = f.steps() ? null : f.integration();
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
                  <TextField variant={FIELD} label={t("devices.integration.name")} value={f.title} description={t("devices.integration.name_hint")} />
                  <SchemaForm schema={integration.config_schema} values={f.values} errors={f.errors()} idPrefix={`flow-${integration.domain}`} />
                  <button type="submit" class="hidden" />
                </form>
              ))
            : null;
        }}
      </Modal.Body>
      <Modal.Footer class={f.steps() ? "hidden" : ""}>
        <Button slot="close" variant="secondary">
          {t("common.action.cancel")}
        </Button>
        <Button variant="primary" isPending={f.saving()} onPress={() => void save()}>
          {f.entryId() ? t("common.action.save") : t("common.action.add")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

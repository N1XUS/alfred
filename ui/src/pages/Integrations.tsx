// Integrations (config entries via JSON-Schema forms) and Plugins (process status, lifecycle, logs, install).
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Modal } from "@rivetjs/ui/modal";
import { SearchField } from "@rivetjs/ui/search-field";
import { Status } from "@rivetjs/ui/status";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import {
  Download,
  LogIn,
  Ellipsis,
  ExternalLink,
  FileText,
  Stethoscope,
  Pencil,
  Play,
  Plug,
  Plus,
  Power,
  PowerOff,
  Puzzle,
  QrCode,
  RefreshCw,
  RotateCw,
  Settings2,
  ShieldCheck,
  Square,
  Store,
  Trash2,
} from "lucide";
import { HomeKitPanel } from "../components/HomeKitPanel.tsx";
import { Network as NetworkIcon } from "lucide";
import { navigate, route } from "../router.ts";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin, isOwner } from "../api/store.ts";
import type { ConfigEntry, Dict, Integration, Plugin, PluginLogLine, PluginScope } from "../api/types.ts";
import { Empty, lazyOptions, LoadError, Loading, PageHeader, Panel, FIELD_CLASS, FIELD, Loaded, useLoad, FormDialog, StatusChip, toneOf, type StatusMap } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { confirm } from "../components/confirm.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "../components/SchemaForm.tsx";
import { formatNumber, timeOnly } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { DiscoveredSection } from "../components/Discovered.tsx";
import { BindkeyNotice } from "../components/DiscoveryFlow.tsx";
import { discovered, discoveryApi, refreshDiscovered, type Discovered } from "../api/discovery.ts";
import { Tip } from "../components/Tip.tsx";
import { OAuthConnect } from "../components/OAuthConnect.tsx";
import { SetupFlow } from "../components/SetupFlow.tsx";
import { downloadDiagnostics, downloadEntryDiagnostics, flowsApi, type EntryFlowSource } from "../api/flows.ts";
import { integrationIcon } from "../lib/domainIcon.ts";
import { IntegrationPicker } from "../components/IntegrationPicker.tsx";
import { Snippet } from "../components/Snippet.tsx";
import { openAddDevice } from "../lib/addDevice.ts";
import { webUrl } from "../lib/links.ts";

export function Integrations(props: { tab: "integrations" | "plugins" }) {
  const tab = signal<string | number | null>(untrack(() => props.tab));
  return (
    <div>
      <PageHeader title={t("devices.integrations.title")} subtitle={t("devices.integrations.subtitle")} />
      {!isAdmin() && (
        <Alert status="warning" class="mb-4">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Title>{t("devices.integrations.read_only")}</Alert.Title>
            <Alert.Description>{t("devices.integrations.read_only_hint")}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      <Tabs class="w-full" selectedKey={tab}>
        <Tabs.List aria-label={t("devices.integrations.tabs")}>
          <Tabs.Tab id="integrations">{t("devices.integrations.tab_integrations")}</Tabs.Tab>
          <Tabs.Tab id="plugins">{t("devices.integrations.tab_plugins")}</Tabs.Tab>
        </Tabs.List>
        <Tabs.Panel id="integrations" class="pt-5">
          {() => <IntegrationsView />}
        </Tabs.Panel>
        <Tabs.Panel id="plugins" class="pt-5">
          {() => <PluginsView />}
        </Tabs.Panel>
      </Tabs>
    </div>
  );
}

// ---------------- integrations ----------------

/** Entry state → status colour; its label is `devices.integration.state.<state>`. */
const ENTRY_STATE: Record<ConfigEntry["state"], "success" | "danger" | "warning" | "default"> = {
  loaded: "success",
  failed: "danger",
  not_loaded: "default",
  reauth_required: "warning",
  disabled: "default",
};
const entryStateLabel = (state: string): string => (state in ENTRY_STATE ? t(`devices.integration.state.${state}`) : state);

function IntegrationsView() {
  const list = signal<Integration[] | null>(null);
  const error = signal("");
  const query = signal("");

  // Entry dialog
  const open = signal(false);
  const current = signal<{
    integration: Integration;
    entry: ConfigEntry | null;
    /** Set when opened from a discovery (pre-filled; plugins save their options instead of an entry). */
    fromDiscovery?: boolean;
    /** Discovery properties (e.g. `encrypted: "yes"` → bindkey notice). */
    properties?: Record<string, string>;
  } | null>(null);
  const title = signal("");
  const values = signal<Dict>({});
  const errors = signal<Record<string, string>>({});
  const saving = signal(false);

  const load = async () => {
    error.set("");
    try {
      list.set(await api.integrations());
    } catch (err) {
      error.set(errorMessage(err));
      list.set(list() ?? []);
    }
  };
  clientEffect(() => {
    void load();
  });

  // Connected = one row per config entry (what is actually running); the catalogue lives in the "Add integration" picker.
  const connected = computed(() => {
    const q = query().trim().toLowerCase();
    const rows = (list() ?? []).flatMap((integration) => integration.entries.map((entry) => ({ integration, entry })));
    rows.sort((a, b) => Number(b.entry.state === "failed") - Number(a.entry.state === "failed") || a.entry.title.localeCompare(b.entry.title));
    return q ? rows.filter((r) => `${r.entry.title} ${r.integration.name} ${r.integration.domain}`.toLowerCase().includes(q)) : rows;
  });
  const pickerOpen = signal(false);
  const pickQuery = signal("");
  const openPicker = () => {
    pickQuery.set("");
    pickerOpen.set(true);
  };
  /** Installed entries, whatever the search. */
  const total = computed(() => (list() ?? []).reduce((n, i) => n + i.entries.length, 0));
  // Step-by-step setup (Hue link button, SDK v2 plugins…) and entry flows (Reconnect / Reconfigure / Options).
  const flowOpen = signal(false);
  const flowFor = signal<{ integration: Integration; prefill?: Dict; entry?: ConfigEntry; source?: EntryFlowSource; key: number } | null>(null);
  let flowKey = 0;
  const startFlow = (integration: Integration, prefill?: Dict) => {
    flowFor.set({ integration, prefill, key: ++flowKey });
    flowOpen.set(true);
  };
  const startEntryFlow = (integration: Integration, entry: ConfigEntry, source: EntryFlowSource) => {
    flowFor.set({ integration, entry, source, key: ++flowKey });
    flowOpen.set(true);
  };
  const flowDone = (entry: ConfigEntry | null) => {
    flowOpen.set(false);
    const source = flowFor()?.source;
    if (entry) {
      if (entry.state === "failed" || entry.state === "reauth_required")
        toast.warning(t("devices.integration.load_failed", { name: entry.title }), { description: entry.error ?? undefined, timeout: 8000 });
      else toast.success(t("devices.integration.flow_done", { name: entry.title, source: source ?? "new" }));
    }
    void load();
    if (flowFor()?.prefill) void refreshDiscovered();
  };

  // Repairs / inbox "Reconnect" links here with `?reauth=<entry_id>`: open that entry's reauth flow once loaded.
  clientEffect(() => {
    const id = route().query.get("reauth");
    const all = list();
    if (!id || !all) return;
    navigate("/integrations", { replace: true });
    const integration = all.find((i) => i.entries.some((e) => e.entry_id === id));
    const entry = integration?.entries.find((e) => e.entry_id === id);
    if (!integration || !entry) {
      toast.warning(t("devices.integration.gone"));
      return;
    }
    reconnect(integration, entry);
  });

  // The Add device sheet hands over here: `?configure=<discovery id>` (a found device: its pre-filled form),
  // `?add=<domain>` (that integration's form / flow), `?add` (the picker). Once the list is loaded; the query is dropped.
  clientEffect(() => {
    const q = route().query;
    const all = list();
    if (!all || !isAdmin() || (!q.has("configure") && !q.has("add"))) return;
    const configure = q.get("configure");
    const add = q.get("add");
    navigate("/integrations", { replace: true });
    untrack(() => {
      if (configure) {
        const d = (discovered() ?? []).find((x) => x.id === configure);
        if (d) void configureDiscovered(d);
        else void refreshDiscovered().then(() => {
          const found = (discovered() ?? []).find((x) => x.id === configure);
          if (found) void configureDiscovered(found);
          else toast.warning(t("devices.integration.gone"));
        });
      } else if (add) {
        const i = all.find((x) => x.domain === add);
        if (i) edit(i, null);
        else pickerOpen.set(true);
      } else pickerOpen.set(true);
    });
  });

  // Reconnect: the entry's reauth flow (password form, or the hub's OAuth sign-in for Spotify / Google / Netatmo /
  // OAuth plugins). Device-code sign-ins (tado°) have no reauth flow and keep their Sign in again in Configure.
  const reconnect = (integration: Integration, entry: ConfigEntry) => {
    if (integration.flows?.reauth) startEntryFlow(integration, entry, "reauth");
    else edit(integration, entry);
  };

  const edit = (integration: Integration, entry: ConfigEntry | null) => {
    if (!entry && integration.config_flow) {
      startFlow(integration);
      return;
    }
    current.set({ integration, entry });
    title.set(entry?.title ?? integration.name);
    values.set(schemaDefaults(integration.config_schema, entry?.options ?? {}));
    errors.set({});
    open.set(true);
  };

  // Discovery → pre-filled form; nothing is created until the admin presses Add / Save.
  const configureDiscovered = async (d: Discovered) => {
    const flow = await attempt(() => discoveryApi.flow(d.id), t("devices.discovery.setup_failed", { name: d.name }));
    if (!flow) return;
    const integration = list()?.find((i) => i.domain === flow.domain || i.plugin?.id === flow.domain);
    if (!integration) {
      toast.danger(t("devices.discovery.unavailable", { domain: d.integration }));
      return;
    }
    const entry = flow.entry_id ? (integration.entries.find((e) => e.entry_id === flow.entry_id) ?? null) : null;
    if (!entry && integration.config_flow) {
      startFlow(integration, flow.options);
      return;
    }
    current.set({ integration, entry, fromDiscovery: true, properties: d.properties });
    title.set(flow.title);
    values.set(schemaDefaults(integration.config_schema, flow.options));
    errors.set({});
    open.set(true);
  };

  const save = async () => {
    const c = current();
    if (!c) return;
    if (c.fromDiscovery && c.integration.kind === "plugin" && !c.integration.multi_entry) {
      const errs = validateSchema(c.integration.config_schema, values());
      errors.set(errs);
      if (Object.keys(errs).length) return;
      const ok = await attempt(
        () => discoveryApi.setPluginOptions(c.integration.domain, cleanValues(values())),
        t("devices.plugin.options_failed"),
        t("devices.plugin.options_saved"),
        saving,
      );
      if (!ok) return;
      open.set(false);
      void refreshDiscovered();
      void load();
      return;
    }
    // New cloud-account entries are created by signing in (OAuthConnect).
    if (c.integration.oauth2 && !c.entry) return;
    const errs = validateSchema(c.integration.config_schema, values());
    errors.set(errs);
    if (Object.keys(errs).length) return;
    saving.set(true);
    const body = {
      title: title().trim() || c.integration.name,
      options: cleanValues(values()),
    };
    const saved = await attempt(
      () =>
        c.integration.multi_entry && c.entry
          ? flowsApi.updatePluginEntry(c.entry.entry_id, body)
          : c.entry
            ? api.updateEntry(c.entry.entry_id, body)
            : api.createEntry(c.integration.domain, body),
      t("devices.integration.save_failed"),
      c.entry ? t("devices.integration.updated") : t("devices.integration.added"),
    );
    saving.set(false);
    if (!saved) return;
    open.set(false);
    if (saved.state === "failed")
      toast.warning(t("devices.integration.load_failed", { name: body.title }), {
        description: saved.error ?? undefined,
        timeout: 8000,
      });
    void load();
    if (c.fromDiscovery) void refreshDiscovered();
  };

  // HomeKit Bridge entries: pairing QR / code, controllers, exposed accessories.
  const homekitOpen = signal(false);
  const homekitEntry = signal<ConfigEntry | null>(null);
  const showHomeKit = (entry: ConfigEntry) => {
    homekitEntry.set(entry);
    homekitOpen.set(true);
  };

  const remove = async (entry: ConfigEntry, integration: Integration) => {
    const yes = await confirm({
      title: t("devices.integration.remove_q", { name: entry.title }),
      body: t("devices.integration.remove_body"),
      confirmLabel: t("common.action.remove"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => (integration.multi_entry ? flowsApi.deletePluginEntry(entry.entry_id) : api.deleteEntry(entry.entry_id)),
      t("devices.integration.remove_failed"),
      t("devices.integration.removed"),
    );
    if (ok) void load();
  };

  // With a settings form of its own (an ESPHome board), the entry's name and address must not look like it.
  const connectionLabel = (integration: Integration) => t(integration.flows?.options ? "devices.integration.connection" : "devices.integration.configure");

  const entryAction = (key: string, integration: Integration, entry: ConfigEntry) => {
    if (key === "configure") edit(integration, entry);
    else if (key === "add") edit(integration, null);
    else if (key === "homekit") showHomeKit(entry);
    else if (key === "reconnect") reconnect(integration, entry);
    else if (key === "reconfigure") startEntryFlow(integration, entry, "reconfigure");
    else if (key === "options") startEntryFlow(integration, entry, "options");
    else if (key === "network") navigate(`/${entry.domain === "zwave_js" ? "zwave" : "matter"}/${encodeURIComponent(entry.entry_id)}`);
    else if (key === "diagnostics")
      void attempt(
        () => (integration.plugin && !integration.multi_entry ? downloadDiagnostics(integration.plugin.id) : downloadEntryDiagnostics(entry)),
        t("devices.integration.diagnostics_failed"),
      );
    else if (key === "remove") void remove(entry, integration);
  };

  return (
    <div class="flex flex-col gap-6">
      <DiscoveredSection onConfigure={(d) => void configureDiscovered(d)} />
      <section aria-labelledby="integrations-installed-title" class="flex flex-col gap-3">
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="min-w-0 flex-1 basis-64">
            <h2 id="integrations-installed-title" class="font-semibold">
              {t("devices.integrations.installed")}
              {() => (list()?.length ? <span class="ms-1.5 font-normal text-muted">{total()}</span> : null)}
            </h2>
            <p class="text-sm text-muted">{t("devices.integrations.installed_hint")}</p>
          </div>
          {isAdmin() && (
            <div class="flex flex-wrap gap-2">
              <Button id="integrations-add-device" variant="secondary" onPress={() => openAddDevice()}>
                {t("shell.add_device.title")}
              </Button>
              <Button id="integrations-add" variant="primary" onPress={openPicker}>
                <Icon icon={Plus} size={16} />
                {t("devices.integrations.add")}
              </Button>
            </div>
          )}
        </div>
        {/* Hidden (not re-created) while there is nothing to search: re-creating it would drop focus mid-typing. */}
        <SearchField
          value={query}
          aria-label={t("devices.integrations.search_installed")}
          class={`${FIELD_CLASS.searchField} w-full sm:max-w-sm${total() === 0 ? " hidden" : ""}`}
        >
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={t("devices.integrations.search_placeholder")} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        {() =>
        list() === null ? (
          <Loading label={t("devices.integrations.loading")} />
        ) : error() && !list()!.length ? (
          <LoadError message={error()} onRetry={load} />
        ) : !connected().length ? (
          query() ? (
            <Empty icon={Puzzle} title={t("devices.integrations.no_match")} />
          ) : (
            <Empty
              icon={Puzzle}
              title={t("devices.integrations.none")}
              description={t("devices.integrations.none_hint")}
              action={
                isAdmin() ? (
                  <Button variant="primary" onPress={openPicker}>
                    <Icon icon={Plus} size={16} />
                    {t("devices.integrations.add")}
                  </Button>
                ) : undefined
              }
            />
          )
        ) : (
            <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
              <For each={connected()} by={(r) => r.entry.entry_id}>
                {(r) => (
                  <li class="flex min-w-0 items-center gap-3 px-4 py-3">
                    <div
                      class={[
                        "flex size-9 shrink-0 items-center justify-center rounded-xl",
                        r().entry.state === "failed" ? "bg-danger-soft text-danger" : "bg-accent-soft text-accent-soft-foreground",
                      ]}
                    >
                      <Icon icon={integrationIcon(r().integration.domain, r().integration.kind === "plugin")} size={18} />
                    </div>
                    <div class="min-w-0 flex-1">
                      <p class="truncate text-sm font-medium text-foreground">{r().entry.title}</p>
                      <p class="truncate text-xs text-muted">{r().entry.title === r().integration.name ? r().integration.description : r().integration.name}</p>
                      {r().entry.error && <p class="mt-0.5 line-clamp-2 text-xs text-danger">{r().entry.error}</p>}
                    </div>
                    {r().entry.link_state === "reauth_required" || r().entry.state === "reauth_required" ? (
                      <span class="flex shrink-0 items-center gap-1.5 text-xs text-muted">
                        <Status color="warning" size="sm" />
                        {t("devices.integration.state.reauth_required")}
                      </span>
                    ) : r().entry.state !== "loaded" && (
                      <span class="flex shrink-0 items-center gap-1.5 text-xs text-muted">
                        <Status color={ENTRY_STATE[r().entry.state] ?? "default"} size="sm" />
                        {entryStateLabel(r().entry.state)}
                      </span>
                    )}
                    {isAdmin() && (
                      <Dropdown>
                        <Button isIconOnly size="sm" variant="ghost" aria-label={t("devices.integration.actions_for", { name: r().entry.title })}>
                          <Icon icon={Ellipsis} size={16} />
                        </Button>
                        <Dropdown.Popover placement="bottom end">
                          <Dropdown.Menu
                            aria-label={t("devices.integration.actions_for", { name: r().entry.title })}
                            onAction={(k: string | number) => entryAction(String(k), r().integration, r().entry)}
                          >
                            {r().integration.flows?.options && (
                              <Dropdown.Item id="options" textValue={t("devices.integration.options")}>
                                <Icon icon={Settings2} size={16} />
                                <Label>{t("devices.integration.options")}</Label>
                              </Dropdown.Item>
                            )}
                            <Dropdown.Item id="configure" textValue={connectionLabel(r().integration)}>
                              <Icon icon={Pencil} size={16} />
                              <Label>{connectionLabel(r().integration)}</Label>
                            </Dropdown.Item>
                            {(r().integration.oauth2 || r().integration.flows?.reauth) && (
                              <Dropdown.Item id="reconnect" textValue={t("devices.flow.reconnect")}>
                                <Icon icon={LogIn} size={16} class="rtl:-scale-x-100" />
                                <Label>{t("devices.flow.reconnect")}</Label>
                              </Dropdown.Item>
                            )}
                            {r().integration.flows?.reconfigure && (
                              <Dropdown.Item id="reconfigure" textValue={t("devices.integration.reconfigure")}>
                                <Icon icon={RefreshCw} size={16} />
                                <Label>{t("devices.integration.reconfigure")}</Label>
                              </Dropdown.Item>
                            )}
                            {r().entry.domain === "homekit" && r().entry.state === "loaded" && (
                              <Dropdown.Item id="homekit" textValue={t("devices.integration.homekit_pairing")}>
                                <Icon icon={QrCode} size={16} />
                                <Label>{t("devices.integration.homekit_pairing")}</Label>
                              </Dropdown.Item>
                            )}
                            {(r().entry.domain === "zwave_js" || r().entry.domain === "matter") && r().entry.state === "loaded" && (
                              <Dropdown.Item id="network" textValue={t("devices.integration.manage_network")}>
                                <Icon icon={NetworkIcon} size={16} />
                                <Label>{t("devices.integration.manage_network")}</Label>
                              </Dropdown.Item>
                            )}
                            <Dropdown.Item id="diagnostics" textValue={t("devices.integration.diagnostics")}>
                              <Icon icon={Stethoscope} size={16} />
                              <Label>{t("devices.integration.diagnostics")}</Label>
                            </Dropdown.Item>
                            <Dropdown.Item id="add" textValue={t("devices.integration.add_another_of", { name: r().integration.name })}>
                              <Icon icon={Plus} size={16} />
                              <Label>{t("devices.integration.add_another")}</Label>
                            </Dropdown.Item>
                            <Dropdown.Item id="remove" textValue={t("common.action.remove")} variant="danger">
                              <Icon icon={Trash2} size={16} />
                              <Label>{t("common.action.remove")}</Label>
                            </Dropdown.Item>
                          </Dropdown.Menu>
                        </Dropdown.Popover>
                      </Dropdown>
                    )}
                  </li>
                )}
              </For>
            </ul>
        )
        }
      </section>

      <Modal.Content isOpen={pickerOpen} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{t("devices.integrations.add")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-3">
          <IntegrationPicker
            integrations={() => list() ?? []}
            query={pickQuery}
            autoFocus
            onPick={(i) => {
              pickerOpen.set(false);
              edit(i, null);
            }}
          />
        </Modal.Body>
      </Modal.Content>

      <Modal.Content isOpen={flowOpen} size="md" scroll="inside" isDismissable={false} isKeyboardDismissDisabled closeButton={false}>
        <Modal.Header>
          <Modal.Heading>
            {flowFor()?.source
              ? t("devices.integration.flow_heading", { source: flowFor()!.source!, name: flowFor()?.entry?.title ?? "" })
              : t("devices.discovery.setup_title", { name: flowFor()?.integration.name ?? "" })}
          </Modal.Heading>
        </Modal.Header>
        {() => {
          const f = flowFor();
          return f && flowOpen()
            ? untrack(() => <SetupFlow handler={f.entry?.domain ?? f.integration.domain} prefill={f.prefill} entryId={f.entry?.entry_id} source={f.source} onDone={flowDone} />)
            : null;
        }}
      </Modal.Content>

      <Modal.Content isOpen={homekitOpen} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{`HomeKit · ${homekitEntry()?.title ?? ""}` /* i18n-ignore */}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() => {
            const e = homekitEntry();
            return e && homekitOpen() ? untrack(() => <HomeKitPanel entryId={e.entry_id} onEntriesChanged={() => void load()} />) : null;
          }}
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            {t("common.action.close")}
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <Modal.Content isOpen={open} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>
            {current()?.entry
              ? current()?.integration.flows?.options
                ? `${t("devices.integration.connection")} · ${current()?.entry?.title ?? ""}`
                : t("devices.discovery.configure_title", { name: current()?.integration.name ?? "" })
              : t("devices.discovery.setup_title", { name: current()?.integration.name ?? "" })}
          </Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() => {
            const c = current();
            return c
              ? untrack(() => (
                  <form
                    class="flex flex-col gap-4"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void save();
                    }}
                  >
                    <BindkeyNotice properties={c.properties} />
                    <TextField variant={FIELD} label={t("devices.integration.name")} value={title} description={t("devices.integration.name_hint")} />
                    <SchemaForm schema={c.integration.config_schema} values={values} errors={errors()} idPrefix={`cfg-${c.integration.domain}`} />
                    {c.integration.oauth2 && c.entry && c.integration.flows?.reauth ? (
                      <div class="flex items-center gap-3 rounded-xl border border-separator p-3">
                        <Icon icon={LogIn} size={16} class="shrink-0 text-muted rtl:-scale-x-100" />
                        <p class="min-w-0 flex-1 text-sm text-muted">{t("devices.integration.signed_in", { name: c.integration.name })}</p>
                        <Button
                          size="sm"
                          variant="secondary"
                          onPress={() => {
                            const entry = c.entry!;
                            open.set(false);
                            reconnect(c.integration, entry);
                          }}
                        >
                          {t("devices.flow.reconnect")}
                        </Button>
                      </div>
                    ) : c.integration.oauth2 && (
                      <OAuthConnect
                        integration={c.integration}
                        entry={c.entry}
                        title={() => title().trim() || c.integration.name}
                        options={() => {
                          const errs = validateSchema(c.integration.config_schema, values());
                          errors.set(errs);
                          return Object.keys(errs).length ? null : cleanValues(values());
                        }}
                        onDone={() => {
                          open.set(false);
                          void load();
                        }}
                      />
                    )}
                    <button type="submit" class="hidden" />
                  </form>
                ))
              : null;
          }}
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            {t("common.action.cancel")}
          </Button>
          {!(current()?.integration.oauth2 && !current()?.entry) && (
            <Button variant="primary" isPending={saving()} onPress={save}>
              {current()?.entry ? t("common.action.save") : t("common.action.add")}
            </Button>
          )}
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

// ---------------- plugins ----------------

/** Plugin status chip entry; the label is a getter (read while rendering). */
const pluginStatus = (key: string, tone: "success" | "default" | "danger" | "warning") => ({
  get label() {
    return t(`devices.plugin.status.${key}`);
  },
  tone,
});
const PLUGIN_STATUS: StatusMap = {
  running: pluginStatus("running", "success"),
  stopped: pluginStatus("stopped", "default"),
  crashed: pluginStatus("crashed", "danger"),
  disabled: pluginStatus("disabled", "warning"),
  incompatible: pluginStatus("incompatible", "danger"),
};

const PluginStore = lazyComponent(
  () => import("./PluginStore.tsx"),
  (m) => chunkLoaded(m).PluginStore,
  lazyOptions(() => <Loading label={t("devices.store.loading_store")} />, "the plugin store"),
);

function PluginsView() {
  const browsing = signal(false);
  return (
    <div>
      {() =>
        browsing()
          ? untrack(() => <PluginStore onBack={() => browsing.set(false)} onInstalled={() => undefined} />)
          : untrack(() => <InstalledPlugins onBrowse={() => browsing.set(true)} />)
      }
    </div>
  );
}

function InstalledPlugins(props: { onBrowse: () => void }) {
  const loader = useLoad(() => api.plugins());
  const { data: list, reload: load } = loader;
  const installOpen = signal(false);
  const source = signal("");
  const installing = signal(false);
  const logsOpen = signal(false);
  const logsFor = signal<Plugin | null>(null);
  const logs = signal<PluginLogLine[] | null>(null);

  const replace = (p: Plugin) => list.update((l) => (l ?? []).map((x) => (x.id === p.id ? p : x)));

  const install = async () => {
    const src = source().trim();
    if (!src) return;
    const p = await attempt(() => api.installPlugin(src), t("devices.plugin.install_failed"), undefined, installing);
    if (!p) return;
    toast.success(t("devices.store.installed", { name: p.name, version: p.version }));
    installOpen.set(false);
    source.set("");
    list.update((l) => [...(l ?? []).filter((x) => x.id !== p.id), p]);
  };

  const loadLogs = async () => {
    const p = logsFor();
    if (!p) return;
    logs.set(null);
    const ok = await attempt(async () => {
      logs.set(await api.pluginLogs(p.id));
      return true;
    }, t("devices.plugin.logs_failed"));
    if (!ok) logs.set([]);
  };
  const showLogs = (p: Plugin) => {
    logsFor.set(p);
    logsOpen.set(true);
    void loadLogs();
  };

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <p class="text-sm text-muted">{t("devices.plugin.hint")}</p>
        <div class="flex gap-2">
          <Button variant="ghost" size="sm" onPress={load}>
            <Icon icon={RefreshCw} size={14} />
            {t("devices.store.refresh")}
          </Button>
          <Button variant="primary" size="sm" onPress={() => props.onBrowse()}>
            <Icon icon={Store} size={14} />
            {t("devices.plugin.browse")}
          </Button>
          {isOwner() && (
            <Button variant="secondary" size="sm" onPress={() => installOpen.set(true)}>
              <Icon icon={Download} size={14} />
              {t("devices.plugin.install_url")}
            </Button>
          )}
        </div>
      </div>
      <Loaded
        of={loader}
        label={t("devices.plugin.loading")}
        keepData
        empty={() => (
          <Empty
            icon={Plug}
            title={t("devices.plugin.none")}
            description={t("devices.plugin.none_hint")}
            action={
              <Button variant="primary" size="sm" onPress={() => props.onBrowse()}>
                <Icon icon={Store} size={14} />
                {t("devices.plugin.browse_plugins")}
              </Button>
            }
          />
        )}
      >
        {(plugins) => (
          <div class="grid gap-3 lg:grid-cols-2">
            <For each={plugins()} by={(p) => p.id}>
              {(p) => (
                <PluginCard
                  plugin={p()}
                  onChanged={replace}
                  onRemoved={(id) => list.update((l) => (l ?? []).filter((x) => x.id !== id))}
                  onLogs={() => showLogs(p())}
                />
              )}
            </For>
          </div>
        )}
      </Loaded>


      <FormDialog open={installOpen} title={t("devices.plugin.install_title")} size="md" saveLabel={t("devices.store.install")} pending={installing()} isDisabled={!source().trim()} onSave={install}>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void install();
          }}
        >
          <TextField
            variant={FIELD}
            label={t("devices.plugin.source")}
            value={source}
            placeholder="https://github.com/user/alfred-plugin-foo.git"
            description={t("devices.plugin.source_hint")}
            autoComplete="off"
          />
        </form>
      </FormDialog>

      <Modal.Content isOpen={logsOpen} size="lg" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{t("devices.plugin.logs_title", { name: logsFor()?.name ?? t("devices.plugin.plugin") })}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() =>
            logs() === null ? (
              <Loading />
            ) : !logs()!.length ? (
              <Empty size="sm" icon={FileText} title={t("devices.plugin.no_logs")} />
            ) : (
              <Snippet
                code={() => (logs() ?? []).map((l) => [timeOnly(l.time), l.level.toUpperCase().padEnd(5), l.message].join(" ")).join("\n")}
                language="log"
                label={t("devices.plugin.logs_title", { name: logsFor()?.name ?? t("devices.plugin.plugin") })}
                maxHeight="28rem"
                copy
              />
            )
          }
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={loadLogs}>
            <Icon icon={RefreshCw} size={14} />
            {t("devices.store.refresh")}
          </Button>
          <Button slot="close" variant="secondary">
            {t("common.action.close")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

/** What the plugin may do beyond its own entities (its plugin.toml declarations). */
function PluginScopeList(props: { scope: PluginScope | undefined }) {
  const rows = computed(() => {
    const s = props.scope;
    if (!s) return [];
    const list = (v: string[], all: string) => v.map((x) => (x === "*" ? all : x)).join(", ");
    return [
      { key: "calls", label: t("devices.plugin.scope_calls"), value: s.call_services.join(", ") },
      { key: "fires", label: t("devices.plugin.scope_fires"), value: s.fire_events.join(", ") },
      { key: "listens", label: t("devices.plugin.scope_listens"), value: list(s.subscribe_events, t("devices.plugin.scope_all_events")) },
      { key: "reads", label: t("devices.plugin.scope_reads"), value: list(s.read_states, t("devices.plugin.scope_all_states")) },
    ].filter((r) => r.value);
  });
  return (
    <div class="rounded-lg bg-default px-3 py-2 text-xs">
      <p class="mb-1 flex items-center gap-1.5 font-medium">
        <Icon icon={ShieldCheck} size={12} />
        {t("devices.plugin.scope_title")}
      </p>
      {rows().length === 0 ? (
        <p class="text-muted">{t("devices.plugin.scope_own_only")}</p>
      ) : (
        <dl class="flex flex-col gap-0.5">
          <For each={rows()} by={(r) => r.key}>
            {(r) => (
              <div class="flex gap-2">
                <dt class="shrink-0 text-muted">{r().label}</dt>
                <dd class="min-w-0 break-all font-mono">{r().value}</dd>
              </div>
            )}
          </For>
        </dl>
      )}
    </div>
  );
}

function PluginCard(props: { plugin: Plugin; onChanged: (p: Plugin) => void; onRemoved: (id: string) => void; onLogs: () => void }) {
  const busy = signal<string | null>(null);

  const act = async (action: "start" | "stop" | "restart" | "enable" | "disable") => {
    busy.set(action);
    const p = await attempt(() => api.pluginAction(props.plugin.id, action), t("devices.plugin.action_failed", { action, name: props.plugin.name }));
    busy.set(null);
    if (p) props.onChanged(p);
  };
  const remove = async () => {
    const yes = await confirm({
      title: t("devices.plugin.uninstall_q", { name: props.plugin.name }),
      body: t("devices.plugin.uninstall_body"),
      confirmLabel: t("devices.plugin.uninstall"),
    });
    if (!yes) return;
    const ok = await attempt(() => api.deletePlugin(props.plugin.id), t("devices.plugin.uninstall_failed"), t("devices.plugin.uninstalled"));
    if (ok) props.onRemoved(props.plugin.id);
  };

  const running = computed(() => props.plugin.status === "running");
  const disabled = computed(() => props.plugin.status === "disabled");

  return (
    <Panel class="flex flex-col gap-3 sm:p-4">
      <div class="flex items-start gap-3">
        <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-default text-muted">
          <Icon icon={Plug} size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <div class="flex flex-wrap items-center gap-2">
            <p class="truncate font-medium">{props.plugin.name}</p>
            <span class="text-xs text-muted">{t("devices.store.version", { version: props.plugin.version })}</span>
          </div>
          <p class="line-clamp-2 text-xs text-muted">{props.plugin.description}</p>
        </div>
        <StatusChip map={PLUGIN_STATUS} value={props.plugin.status}>
          <Status color={toneOf(PLUGIN_STATUS, props.plugin.status)} size="sm" pulse={running()} />
        </StatusChip>
      </div>
      <dl class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs sm:grid-cols-4">
        <div>
          <dt class="text-muted">{t("devices.plugin.author")}</dt>
          <dd class="truncate">{props.plugin.author || "–"}</dd>
        </div>
        <div>
          <dt class="text-muted">{"PID" /* i18n-ignore */}</dt>
          <dd class="tabular-nums">{props.plugin.pid ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-muted">{t("devices.plugin.restarts")}</dt>
          <dd class="tabular-nums">{formatNumber(props.plugin.restarts)}</dd>
        </div>
        <div>
          <dt class="text-muted">{t("devices.entities.title")}</dt>
          <dd class="tabular-nums">{formatNumber(props.plugin.entities)}</dd>
        </div>
      </dl>
      <PluginScopeList scope={props.plugin.scope} />
      {props.plugin.last_error && (
        <Alert status="danger">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Title>{t("devices.plugin.last_error")}</Alert.Title>
            <Alert.Description class="break-all font-mono text-xs" dir="ltr">
              {props.plugin.last_error}
            </Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      <div class="mt-auto flex flex-wrap items-center gap-1.5">
        {isAdmin() && (
          <>
            {running() ? (
              <Button size="sm" variant="secondary" isPending={busy() === "stop"} onPress={() => act("stop")}>
                <Icon icon={Square} size={14} />
                {t("devices.plugin.stop")}
              </Button>
            ) : (
              <Button size="sm" variant="secondary" isDisabled={disabled()} isPending={busy() === "start"} onPress={() => act("start")}>
                <Icon icon={Play} size={14} />
                {t("devices.plugin.start")}
              </Button>
            )}
            <Button size="sm" variant="secondary" isDisabled={disabled()} isPending={busy() === "restart"} onPress={() => act("restart")}>
              <Icon icon={RotateCw} size={14} />
              {t("devices.plugin.restart")}
            </Button>
            {disabled() ? (
              <Button size="sm" variant="ghost" isPending={busy() === "enable"} onPress={() => act("enable")}>
                <Icon icon={Power} size={14} />
                {t("devices.plugin.enable")}
              </Button>
            ) : (
              <Button size="sm" variant="ghost" isPending={busy() === "disable"} onPress={() => act("disable")}>
                <Icon icon={PowerOff} size={14} />
                {t("devices.plugin.disable")}
              </Button>
            )}
          </>
        )}
        <Button size="sm" variant="ghost" onPress={props.onLogs}>
          <Icon icon={FileText} size={14} />
          {t("devices.plugin.logs")}
        </Button>
        {webUrl(props.plugin.homepage) && (
          <a
            href={webUrl(props.plugin.homepage)!}
            target="_blank"
            rel="noopener noreferrer"
            class="inline-flex items-center gap-1 px-2 text-xs text-accent hover:underline"
          >
            <Icon icon={ExternalLink} size={12} />
            {t("devices.plugin.homepage")}
          </a>
        )}
        {isAdmin() && (
          <Tip label={t("devices.plugin.uninstall_tip")}>
            <Button size="sm" variant="ghost" isIconOnly class="ms-auto" aria-label={t("devices.plugin.uninstall_named", { name: props.plugin.name })} onPress={remove}>
              <Icon icon={Trash2} size={14} />
            </Button>
          </Tip>
        )}
      </div>
    </Panel>
  );
}

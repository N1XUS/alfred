// Integrations (config entries via JSON-Schema forms) and Plugins (process status, lifecycle, logs, install).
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
  ChevronRight,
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
  Square,
  Store,
  Trash2,
} from "lucide";
import { HomeKitPanel } from "../components/HomeKitPanel.tsx";
import { Network as NetworkIcon } from "lucide";
import { navigate, route } from "../router.ts";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { ConfigEntry, Dict, Integration, Plugin, PluginLogLine } from "../api/types.ts";
import { Empty, lazyOptions, LoadError, Loading, PageHeader, FIELD_CLASS, FIELD, Loaded, useLoad, FormDialog, StatusChip, toneOf, type StatusMap } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { confirm } from "../components/confirm.tsx";
import { cleanValues, SchemaForm, schemaDefaults, validateSchema } from "../components/SchemaForm.tsx";
import { timeOnly } from "../lib/format.ts";
import { DiscoveredSection } from "../components/Discovered.tsx";
import { BindkeyNotice } from "../components/DiscoveryFlow.tsx";
import { discoveryApi, refreshDiscovered, type Discovered } from "../api/discovery.ts";
import { Tip } from "../components/Tip.tsx";
import { OAuthConnect } from "../components/OAuthConnect.tsx";
import { SetupFlow } from "../components/SetupFlow.tsx";
import { downloadDiagnostics, downloadEntryDiagnostics, flowsApi, type EntryFlowSource } from "../api/flows.ts";
import { integrationIcon } from "../lib/domainIcon.ts";

export function Integrations(props: { tab: "integrations" | "plugins" }) {
  const tab = signal<string | number | null>(untrack(() => props.tab));
  return (
    <div>
      <PageHeader title="Integrations & Plugins" subtitle="Connect devices and services, and manage plugin processes." />
      {!isAdmin() && (
        <Alert status="warning" class="mb-4">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Title>Read-only</Alert.Title>
            <Alert.Description>Only administrators can change integrations and plugins.</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      <Tabs class="w-full" selectedKey={tab}>
        <Tabs.List aria-label="Integrations or plugins">
          <Tabs.Tab id="integrations">Integrations</Tabs.Tab>
          <Tabs.Tab id="plugins">Plugins</Tabs.Tab>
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

const ENTRY_STATE: Record<ConfigEntry["state"], { label: string; color: "success" | "danger" | "warning" | "default" }> = {
  loaded: { label: "Loaded", color: "success" },
  failed: { label: "Failed", color: "danger" },
  not_loaded: { label: "Not loaded", color: "default" },
  reauth_required: { label: "Sign in again", color: "warning" },
  disabled: { label: "Disabled", color: "default" },
};

/** Modal heading of an entry flow. */
const FLOW_HEADING: Record<EntryFlowSource, string> = { reauth: "Reconnect", reconfigure: "Reconfigure", options: "Options" };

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
  const available = computed(() => {
    const q = pickQuery().trim().toLowerCase();
    const all = [...(list() ?? [])].sort((a, b) => a.name.localeCompare(b.name));
    if (!q) return all;
    // Name hits first (prefix, then anywhere), description hits last.
    const rank = (i: Integration) => {
      const n = `${i.name} ${i.domain}`.toLowerCase();
      return n.startsWith(q) ? 0 : n.split(/[\s_-]+/).some((w) => w.startsWith(q)) ? 1 : n.includes(q) ? 2 : i.description.toLowerCase().includes(q) ? 3 : 9;
    };
    return all
      .map((i) => ({ i, r: rank(i) }))
      .filter((x) => x.r < 9)
      .sort((a, b) => a.r - b.r)
      .map((x) => x.i);
  });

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
        toast.warning(`${entry.title} failed to load`, { description: entry.error ?? undefined, timeout: 8000 });
      else toast.success(`${entry.title} ${source === "reauth" ? "reconnected" : source ? "saved" : "added"}`);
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
      toast.warning("That integration no longer exists");
      return;
    }
    reconnect(integration, entry);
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
    const flow = await attempt(() => discoveryApi.flow(d.id), `Could not set up ${d.name}`);
    if (!flow) return;
    const integration = list()?.find((i) => i.domain === flow.domain || i.plugin?.id === flow.domain);
    if (!integration) {
      toast.danger(`${d.integration} is not available`);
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
        "Could not save the plugin options",
        "Plugin options saved",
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
      "Could not save the integration",
      c.entry ? "Integration updated" : "Integration added",
    );
    saving.set(false);
    if (!saved) return;
    open.set(false);
    if (saved.state === "failed")
      toast.warning(`${body.title} failed to load`, {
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
      title: `Remove “${entry.title}”?`,
      body: "Its entities and devices are removed too.",
      confirmLabel: "Remove",
    });
    if (!yes) return;
    const ok = await attempt(
      () => (integration.multi_entry ? flowsApi.deletePluginEntry(entry.entry_id) : api.deleteEntry(entry.entry_id)),
      "Could not remove",
      "Integration removed",
    );
    if (ok) void load();
  };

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
        "Could not download diagnostics",
      );
    else if (key === "remove") void remove(entry, integration);
  };

  return (
    <div class="flex flex-col gap-6">
      <DiscoveredSection onConfigure={(d) => void configureDiscovered(d)} />
      <div class="flex flex-wrap items-center gap-3">
        <SearchField value={query} aria-label="Search connected integrations" class={`${FIELD_CLASS.searchField} min-w-0 flex-1 sm:max-w-sm`}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder="Search…" />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        {isAdmin() && (
          <Button variant="primary" class="ms-auto" onPress={() => pickerOpen.set(true)}>
            <Icon icon={Plus} size={16} />
            Add integration
          </Button>
        )}
      </div>
      {() =>
        list() === null ? (
          <Loading label="Loading integrations…" />
        ) : error() && !list()!.length ? (
          <LoadError message={error()} onRetry={load} />
        ) : !connected().length ? (
          <Empty
            icon={Puzzle}
            title={query() ? "Nothing matches" : "No integrations yet"}
            description={query() ? undefined : "Add one to connect your devices and services."}
          />
        ) : (
          <section aria-label="Connected integrations" class="overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <ul class="divide-y divide-separator">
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
                        Sign in again
                      </span>
                    ) : r().entry.state !== "loaded" && (
                      <span class="flex shrink-0 items-center gap-1.5 text-xs text-muted">
                        <Status color={ENTRY_STATE[r().entry.state]?.color ?? "default"} size="sm" />
                        {ENTRY_STATE[r().entry.state]?.label ?? r().entry.state}
                      </span>
                    )}
                    {isAdmin() && (
                      <Dropdown>
                        <Button isIconOnly size="sm" variant="ghost" aria-label={`Actions for ${r().entry.title}`}>
                          <Icon icon={Ellipsis} size={16} />
                        </Button>
                        <Dropdown.Popover placement="bottom end">
                          <Dropdown.Menu
                            aria-label={`${r().entry.title} actions`}
                            onAction={(k: string | number) => entryAction(String(k), r().integration, r().entry)}
                          >
                            <Dropdown.Item id="configure" textValue="Configure">
                              <Icon icon={Pencil} size={16} />
                              <Label>Configure</Label>
                            </Dropdown.Item>
                            {(r().integration.oauth2 || r().integration.flows?.reauth) && (
                              <Dropdown.Item id="reconnect" textValue="Reconnect">
                                <Icon icon={LogIn} size={16} />
                                <Label>Reconnect</Label>
                              </Dropdown.Item>
                            )}
                            {r().integration.flows?.reconfigure && (
                              <Dropdown.Item id="reconfigure" textValue="Reconfigure">
                                <Icon icon={RefreshCw} size={16} />
                                <Label>Reconfigure</Label>
                              </Dropdown.Item>
                            )}
                            {r().integration.flows?.options && (
                              <Dropdown.Item id="options" textValue="Options">
                                <Icon icon={Settings2} size={16} />
                                <Label>Options</Label>
                              </Dropdown.Item>
                            )}
                            {r().entry.domain === "homekit" && r().entry.state === "loaded" && (
                              <Dropdown.Item id="homekit" textValue="HomeKit pairing">
                                <Icon icon={QrCode} size={16} />
                                <Label>HomeKit pairing</Label>
                              </Dropdown.Item>
                            )}
                            {(r().entry.domain === "zwave_js" || r().entry.domain === "matter") && r().entry.state === "loaded" && (
                              <Dropdown.Item id="network" textValue="Manage network">
                                <Icon icon={NetworkIcon} size={16} />
                                <Label>Manage network</Label>
                              </Dropdown.Item>
                            )}
                            <Dropdown.Item id="diagnostics" textValue="Download diagnostics">
                              <Icon icon={Stethoscope} size={16} />
                              <Label>Download diagnostics</Label>
                            </Dropdown.Item>
                            <Dropdown.Item id="add" textValue={`Add another ${r().integration.name}`}>
                              <Icon icon={Plus} size={16} />
                              <Label>Add another</Label>
                            </Dropdown.Item>
                            <Dropdown.Item id="remove" textValue="Remove" variant="danger">
                              <Icon icon={Trash2} size={16} />
                              <Label>Remove</Label>
                            </Dropdown.Item>
                          </Dropdown.Menu>
                        </Dropdown.Popover>
                      </Dropdown>
                    )}
                  </li>
                )}
              </For>
            </ul>
          </section>
        )
      }

      <Modal.Content isOpen={pickerOpen} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>Add integration</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-3">
          <SearchField value={pickQuery} aria-label="Search integrations" class={FIELD_CLASS.searchField} autoFocus>
            <SearchField.Group>
              <SearchField.SearchIcon />
              <SearchField.Input placeholder="Hue, Shelly, Zigbee…" />
              <SearchField.ClearButton />
            </SearchField.Group>
          </SearchField>
          {() =>
            !available().length ? (
              <p class="py-6 text-center text-sm text-muted">Nothing matches “{pickQuery()}”.</p>
            ) : (
              <ul class="-mx-2 flex flex-col">
                <For each={available()} by={(i) => i.domain}>
                  {(i) => (
                    <li>
                      <button
                        type="button"
                        class="flex w-full min-w-0 items-center gap-3 rounded-xl px-2 py-2.5 text-left transition-colors hover:bg-default focus-visible:bg-default focus-visible:outline-none"
                        onClick={() => {
                          pickerOpen.set(false);
                          edit(i(), null);
                        }}
                      >
                        <div class="flex size-9 shrink-0 items-center justify-center rounded-xl bg-default text-muted">
                          <Icon icon={integrationIcon(i().domain, i().kind === "plugin")} size={18} />
                        </div>
                        <div class="min-w-0 flex-1">
                          <p class="flex items-center gap-2 truncate text-sm font-medium text-foreground">
                            {i().name}
                            {i().entries.length > 0 && <span class="text-xs font-normal text-muted">· {i().entries.length} set up</span>}
                          </p>
                          <p class="line-clamp-1 text-xs text-muted">{i().description}</p>
                        </div>
                        <Icon icon={ChevronRight} size={16} class="shrink-0 text-muted" />
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            )
          }
        </Modal.Body>
      </Modal.Content>

      <Modal.Content isOpen={flowOpen} size="md" scroll="inside" isDismissable={false} isKeyboardDismissDisabled closeButton={false}>
        <Modal.Header>
          <Modal.Heading>
            {flowFor()?.source ? `${FLOW_HEADING[flowFor()!.source!]} · ${flowFor()?.entry?.title ?? ""}` : `Set up ${flowFor()?.integration.name ?? ""}`}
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
          <Modal.Heading>HomeKit · {homekitEntry()?.title ?? ""}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() => {
            const e = homekitEntry();
            return e && homekitOpen() ? untrack(() => <HomeKitPanel entryId={e.entry_id} onEntriesChanged={() => void load()} />) : null;
          }}
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Close
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <Modal.Content isOpen={open} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>
            {current()?.entry ? "Configure" : "Set up"} {current()?.integration.name ?? ""}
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
                    <TextField variant={FIELD} label="Name" value={title} description="Shown in lists and the logbook." />
                    <SchemaForm schema={c.integration.config_schema} values={values} errors={errors()} idPrefix={`cfg-${c.integration.domain}`} />
                    {c.integration.oauth2 && c.entry && c.integration.flows?.reauth ? (
                      <div class="flex items-center gap-3 rounded-xl border border-separator p-3">
                        <Icon icon={LogIn} size={16} class="shrink-0 text-muted" />
                        <p class="min-w-0 flex-1 text-sm text-muted">Signed in with a {c.integration.name} account.</p>
                        <Button
                          size="sm"
                          variant="secondary"
                          onPress={() => {
                            const entry = c.entry!;
                            open.set(false);
                            reconnect(c.integration, entry);
                          }}
                        >
                          Reconnect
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
            Cancel
          </Button>
          {!(current()?.integration.oauth2 && !current()?.entry) && (
            <Button variant="primary" isPending={saving()} onPress={save}>
              {current()?.entry ? "Save" : "Add"}
            </Button>
          )}
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

// ---------------- plugins ----------------

const PLUGIN_STATUS: StatusMap = {
  running: { label: "Running", tone: "success" },
  stopped: { label: "Stopped", tone: "default" },
  crashed: { label: "Crashed", tone: "danger" },
  disabled: { label: "Disabled", tone: "warning" },
  incompatible: { label: "Incompatible", tone: "danger" },
};

const PluginStore = lazyComponent(
  () => import("./PluginStore.tsx"),
  (m) => chunkLoaded(m).PluginStore,
  lazyOptions(() => <Loading label="Loading plugin store…" />, "the plugin store"),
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
    const p = await attempt(() => api.installPlugin(src), "Install failed", undefined, installing);
    if (!p) return;
    toast.success(`Installed ${p.name} ${p.version}`);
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
    }, "Could not load logs");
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
        <p class="text-sm text-muted">Plugins run as separate processes and talk to the hub over a local socket.</p>
        <div class="flex gap-2">
          <Button variant="ghost" size="sm" onPress={load}>
            <Icon icon={RefreshCw} size={14} />
            Refresh
          </Button>
          <Button variant="primary" size="sm" onPress={() => props.onBrowse()}>
            <Icon icon={Store} size={14} />
            Browse
          </Button>
          {isAdmin() && (
            <Button variant="secondary" size="sm" onPress={() => installOpen.set(true)}>
              <Icon icon={Download} size={14} />
              Install from URL
            </Button>
          )}
        </div>
      </div>
      <Loaded
        of={loader}
        label="Loading plugins…"
        keepData
        empty={() => (
          <Empty
            icon={Plug}
            title="No plugins installed"
            description="Browse the plugin store, or install one from a git URL or a local path."
            action={
              <Button variant="primary" size="sm" onPress={() => props.onBrowse()}>
                <Icon icon={Store} size={14} />
                Browse plugins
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


      <FormDialog open={installOpen} title="Install plugin" size="md" saveLabel="Install" pending={installing()} isDisabled={!source().trim()} onSave={install}>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void install();
          }}
        >
          <TextField
            variant={FIELD}
            label="Source"
            value={source}
            placeholder="https://github.com/user/alfred-plugin-foo.git"
            description="A git URL or a path on the hub's machine. Only install plugins you trust: they run with the hub's permissions."
            autoComplete="off"
          />
        </form>
      </FormDialog>

      <Modal.Content isOpen={logsOpen} size="lg" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{logsFor()?.name ?? "Plugin"} logs</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() =>
            logs() === null ? (
              <Loading />
            ) : !logs()!.length ? (
              <p class="py-6 text-center text-sm text-muted">No log lines.</p>
            ) : (
              <div class="overflow-x-auto rounded-xl bg-surface-secondary p-3 font-mono text-xs leading-relaxed">
                {logs()!.map((l) => (
                  <div class="flex gap-3 whitespace-pre">
                    <span class="shrink-0 text-muted">{timeOnly(l.time)}</span>
                    <span
                      class={[
                        "w-12 shrink-0 uppercase",
                        /err|fatal|panic/i.test(l.level) ? "text-danger" : /warn/i.test(l.level) ? "text-warning" : "text-muted",
                      ]}
                    >
                      {l.level}
                    </span>
                    <span class="whitespace-pre-wrap break-all">{l.message}</span>
                  </div>
                ))}
              </div>
            )
          }
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={loadLogs}>
            <Icon icon={RefreshCw} size={14} />
            Refresh
          </Button>
          <Button slot="close" variant="secondary">
            Close
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

function PluginCard(props: { plugin: Plugin; onChanged: (p: Plugin) => void; onRemoved: (id: string) => void; onLogs: () => void }) {
  const busy = signal<string | null>(null);

  const act = async (action: "start" | "stop" | "restart" | "enable" | "disable") => {
    busy.set(action);
    const p = await attempt(() => api.pluginAction(props.plugin.id, action), `Could not ${action} ${props.plugin.name}`);
    busy.set(null);
    if (p) props.onChanged(p);
  };
  const remove = async () => {
    const yes = await confirm({
      title: `Uninstall ${props.plugin.name}?`,
      body: "The plugin is stopped and removed with its entities.",
      confirmLabel: "Uninstall",
    });
    if (!yes) return;
    const ok = await attempt(() => api.deletePlugin(props.plugin.id), "Could not uninstall", "Plugin uninstalled");
    if (ok) props.onRemoved(props.plugin.id);
  };

  const running = computed(() => props.plugin.status === "running");
  const disabled = computed(() => props.plugin.status === "disabled");

  return (
    <div class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="flex items-start gap-3">
        <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-default text-muted">
          <Icon icon={Plug} size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <div class="flex flex-wrap items-center gap-2">
            <p class="truncate font-medium">{props.plugin.name}</p>
            <span class="text-xs text-muted">v{props.plugin.version}</span>
          </div>
          <p class="line-clamp-2 text-xs text-muted">{props.plugin.description}</p>
        </div>
        <StatusChip map={PLUGIN_STATUS} value={props.plugin.status}>
          <Status color={toneOf(PLUGIN_STATUS, props.plugin.status)} size="sm" pulse={running()} />
        </StatusChip>
      </div>
      <dl class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs sm:grid-cols-4">
        <div>
          <dt class="text-muted">Author</dt>
          <dd class="truncate">{props.plugin.author || "–"}</dd>
        </div>
        <div>
          <dt class="text-muted">PID</dt>
          <dd class="tabular-nums">{props.plugin.pid ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-muted">Restarts</dt>
          <dd class="tabular-nums">{props.plugin.restarts}</dd>
        </div>
        <div>
          <dt class="text-muted">Entities</dt>
          <dd class="tabular-nums">{props.plugin.entities}</dd>
        </div>
      </dl>
      {props.plugin.last_error && <p class="rounded-lg bg-danger-soft px-3 py-2 font-mono text-xs text-danger-soft-foreground">{props.plugin.last_error}</p>}
      <div class="mt-auto flex flex-wrap items-center gap-1.5">
        {isAdmin() && (
          <>
            {running() ? (
              <Button size="sm" variant="secondary" isPending={busy() === "stop"} onPress={() => act("stop")}>
                <Icon icon={Square} size={14} />
                Stop
              </Button>
            ) : (
              <Button size="sm" variant="secondary" isDisabled={disabled()} isPending={busy() === "start"} onPress={() => act("start")}>
                <Icon icon={Play} size={14} />
                Start
              </Button>
            )}
            <Button size="sm" variant="secondary" isDisabled={disabled()} isPending={busy() === "restart"} onPress={() => act("restart")}>
              <Icon icon={RotateCw} size={14} />
              Restart
            </Button>
            {disabled() ? (
              <Button size="sm" variant="ghost" isPending={busy() === "enable"} onPress={() => act("enable")}>
                <Icon icon={Power} size={14} />
                Enable
              </Button>
            ) : (
              <Button size="sm" variant="ghost" isPending={busy() === "disable"} onPress={() => act("disable")}>
                <Icon icon={PowerOff} size={14} />
                Disable
              </Button>
            )}
          </>
        )}
        <Button size="sm" variant="ghost" onPress={props.onLogs}>
          <Icon icon={FileText} size={14} />
          Logs
        </Button>
        {props.plugin.homepage && (
          <a
            href={props.plugin.homepage}
            target="_blank"
            rel="noopener noreferrer"
            class="inline-flex items-center gap-1 px-2 text-xs text-accent hover:underline"
          >
            <Icon icon={ExternalLink} size={12} />
            Homepage
          </a>
        )}
        {isAdmin() && (
          <Tip label="Uninstall plugin">
            <Button size="sm" variant="ghost" isIconOnly class="ml-auto" aria-label={`Uninstall ${props.plugin.name}`} onPress={remove}>
              <Icon icon={Trash2} size={14} />
            </Button>
          </Tip>
        )}
      </div>
    </div>
  );
}

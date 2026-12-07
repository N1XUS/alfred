// Blueprints: list, import (URL or pasted YAML), re-import from source, delete, create automation / script from one.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Modal } from "@rivetjs/ui/modal";
import { Switch } from "@rivetjs/ui/switch";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Download, EllipsisVertical, ExternalLink, LayoutTemplate, Plus } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { Blueprint, BlueprintSummary, Dict } from "../api/types.ts";
import { BlueprintForm, cleanInputs, validateInputs } from "../components/BlueprintForm.tsx";
import { Empty, FIELD, LoadError, Loading, PageHeader, SectionTitle } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { StepDatalists } from "../components/StepEditor.tsx";
import { navigate } from "../router.ts";
import { Tip } from "../components/Tip.tsx";

export function Blueprints(_props: Record<string, never> = {}) {
  const list = signal<BlueprintSummary[] | null>(null);
  const error = signal("");
  const importOpen = signal(false);
  const yamlOpen = signal(false);
  const yamlOf = signal<Blueprint | null>(null);
  const scriptOpen = signal(false);
  const scriptBp = signal<Blueprint | null>(null);

  const load = async () => {
    error.set("");
    try {
      list.set(await api.blueprints());
    } catch (err) {
      error.set(errorMessage(err));
      if (!list()) list.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

  const automations = computed(() => (list() ?? []).filter((b) => b.domain === "automation"));
  const scripts = computed(() => (list() ?? []).filter((b) => b.domain === "script"));

  const use = async (b: BlueprintSummary) => {
    if (b.domain === "automation") {
      navigate(`/automations/new?blueprint=${encodeURIComponent(b.path)}`);
      return;
    }
    const full = await attempt(() => api.blueprint(b.domain, b.path), "Could not load blueprint");
    if (!full) return;
    scriptBp.set(full);
    scriptOpen.set(true);
  };

  const showYaml = async (b: BlueprintSummary) => {
    const full = await attempt(() => api.blueprint(b.domain, b.path), "Could not load blueprint");
    if (!full) return;
    yamlOf.set(full);
    yamlOpen.set(true);
  };

  const reimport = async (b: BlueprintSummary) => {
    const r = await attempt(() => api.reimportBlueprint(b.domain, b.path), "Could not re-import blueprint");
    if (!r) return;
    if (r.errors?.length) toast.warning("Blueprint updated with problems", { description: r.errors.map((e) => `${e.id}: ${e.error}`).join("\n"), timeout: 10000 });
    else toast.success("Blueprint updated", { description: b.used_by.length ? `${b.used_by.length} user(s) reloaded.` : undefined });
    void load();
  };

  const remove = async (b: BlueprintSummary) => {
    const yes = await confirm({
      title: `Delete “${b.name}”?`,
      body: b.builtin ? "The imported copy is removed and the built-in version is used again." : "The blueprint file is removed. This cannot be undone.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteBlueprint(b.domain, b.path), "Could not delete blueprint", "Blueprint deleted");
    if (ok) void load();
  };

  const section = (title: string, items: () => BlueprintSummary[]) => (
    <section>
      <SectionTitle title={title} count={items().length} />
      {items().length ? (
        <ul class="flex flex-col divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
          <For each={items()} by={(b) => `${b.domain}/${b.path}`}>
            {(b) => <BlueprintRow bp={b()} onUse={use} onYaml={showYaml} onReimport={reimport} onDelete={remove} />}
          </For>
        </ul>
      ) : (
        <p class="rounded-2xl border border-dashed border-separator py-6 text-center text-sm text-muted">None yet.</p>
      )}
    </section>
  );

  return (
    <div>
      <StepDatalists />
      <PageHeader
        title="Blueprints"
        subtitle="Reusable automation and script templates, compatible with Home Assistant blueprints."
        actions={
          isAdmin() && (
            <Button variant="primary" onPress={() => importOpen.set(true)}>
              <Icon icon={Download} size={16} />
              Import blueprint
            </Button>
          )
        }
      />
      {() =>
        list() === null ? (
          <Loading label="Loading blueprints…" />
        ) : error() && !list()!.length ? (
          <LoadError message={error()} onRetry={load} />
        ) : !list()!.length ? (
          <Empty icon={LayoutTemplate} title="No blueprints" description="Import one from a URL or paste its YAML." />
        ) : (
          <div class="flex flex-col gap-6">
            {section("Automation blueprints", automations)}
            {section("Script blueprints", scripts)}
          </div>
        )
      }
      <ImportDialog open={importOpen} onImported={load} />
      <Modal.Content isOpen={yamlOpen} size="lg" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{yamlOf()?.name ?? "Blueprint"}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <p class="mb-2 font-mono text-xs text-muted">
            {yamlOf()?.domain}/{yamlOf()?.path}
          </p>
          <pre class="overflow-x-auto rounded-lg bg-surface-secondary p-3 font-mono text-xs leading-relaxed">{yamlOf()?.yaml ?? ""}</pre>
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Close
          </Button>
        </Modal.Footer>
      </Modal.Content>
      <ScriptFromBlueprint open={scriptOpen} blueprint={scriptBp} />
    </div>
  );
}

function BlueprintRow(props: {
  bp: BlueprintSummary;
  onUse: (b: BlueprintSummary) => void;
  onYaml: (b: BlueprintSummary) => void;
  onReimport: (b: BlueprintSummary) => void;
  onDelete: (b: BlueprintSummary) => void;
}) {
  const inUse = () => props.bp.used_by.length > 0;
  const deletable = () => props.bp.stored && !inUse();
  return (
    <li class="flex items-center gap-3 px-4 py-3">
      <div class="min-w-0 flex-1">
        <div class="flex flex-wrap items-center gap-2">
          <span class="truncate font-medium">{props.bp.name}</span>
          {props.bp.builtin && !props.bp.stored && (
            <Chip size="sm" variant="soft">
              Built-in
            </Chip>
          )}
          {inUse() && (
            <Chip size="sm" variant="soft" color="accent">
              Used by {props.bp.used_by.length}
            </Chip>
          )}
        </div>
        {props.bp.description && <p class="truncate text-xs text-muted">{props.bp.description}</p>}
        <p class="truncate font-mono text-[11px] text-muted/80">
          {props.bp.path}
          {props.bp.author ? ` · ${props.bp.author}` : ""}
        </p>
      </div>
      <Button size="sm" variant="secondary" onPress={() => props.onUse(props.bp)}>
        <Icon icon={Plus} size={14} />
        <span class="hidden sm:inline">{props.bp.domain === "automation" ? "Create automation" : "Create script"}</span>
      </Button>
      <Dropdown>
        <Tip label="More actions">
          <Button size="sm" variant="ghost" isIconOnly aria-label={`More actions for ${props.bp.name}`}>
            <Icon icon={EllipsisVertical} size={16} />
          </Button>
        </Tip>
        <Dropdown.Menu
          aria-label="Blueprint actions"
          disabledKeys={[...(props.bp.source_url && isAdmin() ? [] : ["reimport"]), ...(deletable() && isAdmin() ? [] : ["delete"]), ...(props.bp.source_url ? [] : ["source"])]}
          onAction={(key: string | number) => {
            if (key === "yaml") props.onYaml(props.bp);
            else if (key === "source" && props.bp.source_url) window.open(props.bp.source_url, "_blank", "noopener");
            else if (key === "reimport") props.onReimport(props.bp);
            else if (key === "delete") props.onDelete(props.bp);
          }}
        >
          <Dropdown.Item id="yaml" textValue="View YAML">
            View YAML
          </Dropdown.Item>
          <Dropdown.Item id="source" textValue="Open source">
            <span class="flex items-center gap-1.5">
              Open source <Icon icon={ExternalLink} size={12} />
            </span>
          </Dropdown.Item>
          <Dropdown.Item id="reimport" textValue="Re-import from source">
            Re-import from source
          </Dropdown.Item>
          <Dropdown.Item id="delete" textValue="Delete" variant="danger">
            {inUse() ? `Delete (in use by ${props.bp.used_by.join(", ")})` : "Delete"}
          </Dropdown.Item>
        </Dropdown.Menu>
      </Dropdown>
    </li>
  );
}

function ImportDialog(props: { open: Signal<boolean>; onImported: () => void }) {
  const mode = signal<string>("url");
  const url = signal("");
  const yaml = signal("");
  const path = signal("");
  const overwrite = signal(false);
  const preview = signal<Blueprint | null>(null);
  const busy = signal(false);
  const error = signal("");

  const reset = () => {
    preview.set(null);
    error.set("");
  };
  const request = (dry: boolean) => ({
    ...(mode() === "url" ? { url: url().trim() } : { yaml: yaml() }),
    ...(path().trim() ? { path: path().trim() } : {}),
    overwrite: overwrite(),
    dry_run: dry,
  });

  const doPreview = async () => {
    busy.set(true);
    error.set("");
    try {
      const r = await api.importBlueprint(request(true));
      preview.set(r.blueprint);
      if (!path().trim()) path.set(r.blueprint.path);
    } catch (err) {
      preview.set(null);
      error.set(errorMessage(err));
    }
    busy.set(false);
  };

  const doImport = async () => {
    busy.set(true);
    error.set("");
    try {
      const r = await api.importBlueprint(request(false));
      props.onImported();
      toast.success(`Imported “${r.blueprint.name}”`, { description: `${r.blueprint.domain}/${r.blueprint.path}` });
      if (r.errors?.length) toast.warning("Some users of this blueprint could not be reloaded", { description: r.errors.map((e) => `${e.id}: ${e.error}`).join("\n"), timeout: 10000 });
      props.open.set(false);
      url.set("");
      yaml.set("");
      path.set("");
      overwrite.set(false);
      reset();
    } catch (err) {
      error.set(errorMessage(err));
    }
    busy.set(false);
  };

  const canPreview = () => (mode() === "url" ? !!url().trim() : !!yaml().trim());

  return (
    <Modal.Content isOpen={props.open} size="lg" scroll="inside">
      <Modal.Header>
        <Modal.Heading>Import blueprint</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <div class="flex flex-col gap-4">
          <Tabs
            class="w-full"
            selectedKey={mode()}
            onSelectionChange={(k: string | number) => {
              mode.set(String(k));
              reset();
            }}
          >
            <Tabs.List aria-label="Import source">
              <Tabs.Tab id="url">From URL</Tabs.Tab>
              <Tabs.Tab id="yaml">Paste YAML</Tabs.Tab>
            </Tabs.List>
            <Tabs.Panel id="url" class="pt-4">
              <TextField
                variant={FIELD}
                label="Blueprint URL"
                value={url}
                inputMode="url"
                placeholder="https://github.com/…/motion_light.yaml"
                description="GitHub (file or gist), Home Assistant community topic, my.home-assistant.io link or any https URL of a YAML file."
                onChange={reset}
              />
            </Tabs.Panel>
            <Tabs.Panel id="yaml" class="pt-4">
              <TextArea
                variant={FIELD}
                aria-label="Blueprint YAML"
                class="min-h-[16rem] w-full font-mono text-xs"
                spellCheck={false}
                placeholder={"blueprint:\n  name: …\n  domain: automation\n  input: …"}
                value={() => yaml()}
                onInput={(e) => {
                  yaml.set(e.currentTarget.value);
                  reset();
                }}
              />
            </Tabs.Panel>
          </Tabs>
          <TextField variant={FIELD} label="Save as (optional)" value={path} placeholder="author/name.yaml" description="Path the automations refer to in use_blueprint." />
          {error() && (
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>Could not import</Alert.Title>
                <Alert.Description>{error()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
          {preview() && (
            <div class="rounded-xl border border-separator p-3">
              <p class="font-medium">{preview()!.name}</p>
              <p class="text-xs text-muted">
                {preview()!.domain} blueprint · {preview()!.inputs.length} input{preview()!.inputs.length === 1 ? "" : "s"}
                {preview()!.author ? ` · by ${preview()!.author}` : ""}
                {preview()!.min_version ? ` · HA ≥ ${preview()!.min_version}` : ""}
              </p>
              {preview()!.description && <p class="mt-2 whitespace-pre-line text-sm">{preview()!.description}</p>}
              <ul class="mt-2 list-inside list-disc text-xs text-muted">
                {preview()!.inputs.map((i) => (
                  <li>
                    {i.name}
                    {i.required ? " (required)" : ""}
                  </li>
                ))}
              </ul>
              {preview()!.exists && (
                <div class="mt-3 flex flex-col gap-1">
                  <p class="text-sm text-warning">A blueprint already exists at this path.</p>
                  <Switch isSelected={overwrite} label="Replace it (its automations are re-created)" />
                </div>
              )}
            </div>
          )}
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        {preview() ? (
          <Button variant="primary" isPending={busy()} isDisabled={!!preview()!.exists && !overwrite()} onPress={doImport}>
            Import
          </Button>
        ) : (
          <Button variant="primary" isPending={busy()} isDisabled={!canPreview()} onPress={doPreview}>
            Preview
          </Button>
        )}
      </Modal.Footer>
    </Modal.Content>
  );
}

function ScriptFromBlueprint(props: { open: Signal<boolean>; blueprint: () => Blueprint | null }) {
  const alias = signal("");
  const values = signal<Dict>({});
  const errors = signal<Record<string, string>>({});
  const saving = signal(false);
  clientEffect(() => {
    const bp = props.blueprint();
    if (bp) {
      alias.set(bp.name);
      values.set({});
      errors.set({});
    }
  });
  const save = async () => {
    const bp = props.blueprint();
    if (!bp) return;
    const errs = validateInputs(bp, values());
    errors.set(errs);
    if (Object.keys(errs).length || !alias().trim()) return;
    saving.set(true);
    const saved = await attempt(
      () => api.createScript({ id: "", alias: alias().trim(), sequence: [], use_blueprint: { path: bp.path, input: cleanInputs(values()) } }),
      "Could not create script",
      "Script created",
    );
    saving.set(false);
    if (saved) {
      props.open.set(false);
      navigate("/scripts");
    }
  };
  return (
    <Modal.Content isOpen={props.open} size="lg" scroll="inside">
      <Modal.Header>
        <Modal.Heading>New script from “{props.blueprint()?.name ?? ""}”</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        {() => {
          const bp = props.blueprint();
          return bp ? (
            <div class="flex flex-col gap-5">
              <TextField variant={FIELD} label="Name" value={alias} isRequired />
              <BlueprintForm blueprint={bp} values={values} errors={errors} idPrefix="script-bp" />
            </div>
          ) : null;
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={saving()} onPress={save}>
          Create script
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

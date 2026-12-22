// i18n: strict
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
import { Empty, FIELD, PageHeader, SectionTitle, Loaded, useLoad, FormDialog } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { StepDatalists } from "../components/StepEditor.tsx";
import { t } from "../lib/i18n.ts";
import { openExternal, webUrl } from "../lib/links.ts";
import { navigate } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { Snippet } from "../components/Snippet.tsx";

export function Blueprints(_props: Record<string, never> = {}) {
  const loader = useLoad(() => api.blueprints());
  const { data: list, reload: load } = loader;
  const importOpen = signal(false);
  const yamlOpen = signal(false);
  const yamlOf = signal<Blueprint | null>(null);
  const scriptOpen = signal(false);
  const scriptBp = signal<Blueprint | null>(null);


  const automations = computed(() => (list() ?? []).filter((b) => b.domain === "automation"));
  const scripts = computed(() => (list() ?? []).filter((b) => b.domain === "script"));

  const use = async (b: BlueprintSummary) => {
    if (b.domain === "automation") {
      navigate(`/automations/new?blueprint=${encodeURIComponent(b.path)}`);
      return;
    }
    const full = await attempt(() => api.blueprint(b.domain, b.path), t("automations.bp.load_failed"));
    if (!full) return;
    scriptBp.set(full);
    scriptOpen.set(true);
  };

  const showYaml = async (b: BlueprintSummary) => {
    const full = await attempt(() => api.blueprint(b.domain, b.path), t("automations.bp.load_failed"));
    if (!full) return;
    yamlOf.set(full);
    yamlOpen.set(true);
  };

  const reimport = async (b: BlueprintSummary) => {
    const r = await attempt(() => api.reimportBlueprint(b.domain, b.path), t("automations.bp.reimport_failed"));
    if (!r) return;
    if (r.errors?.length) toast.warning(t("automations.bp.updated_problems"), { description: r.errors.map((e) => `${e.id}: ${e.error}`).join("\n"), timeout: 10000 });
    else toast.success(t("automations.bp.updated"), { description: b.used_by.length ? t("automations.bp.users_reloaded", { n: b.used_by.length }) : undefined });
    void load();
  };

  const remove = async (b: BlueprintSummary) => {
    const yes = await confirm({
      title: t("automations.bp.delete_q", { name: b.name }),
      body: b.builtin ? t("automations.bp.delete_builtin_body") : t("automations.bp.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteBlueprint(b.domain, b.path), t("automations.bp.delete_failed"), t("automations.bp.deleted"));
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
        <p class="rounded-2xl border border-dashed border-separator py-6 text-center text-sm text-muted">{t("automations.bp.none_yet")}</p>
      )}
    </section>
  );

  return (
    <div>
      <StepDatalists />
      <PageHeader
        title={t("automations.bp.title")}
        subtitle={t("automations.bp.subtitle")}
        actions={
          isAdmin() && (
            <Button variant="primary" onPress={() => importOpen.set(true)}>
              <Icon icon={Download} size={16} />
              {t("automations.bp.import")}
            </Button>
          )
        }
      />
      <Loaded
        of={loader}
        label={t("automations.bp.loading")}
        keepData
        empty={() => <Empty icon={LayoutTemplate} title={t("automations.bp.empty_title")} description={t("automations.bp.empty_hint")} />}
      >
        {() => (
          <div class="flex flex-col gap-6">
            {section(t("automations.bp.automation_blueprints"), automations)}
            {section(t("automations.bp.script_blueprints"), scripts)}
          </div>
        )}
      </Loaded>

      <ImportDialog open={importOpen} onImported={load} />
      <Modal.Content isOpen={yamlOpen} size="lg" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{yamlOf()?.name ?? t("automations.list.blueprint")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <p class="mb-2 font-mono text-xs text-muted">
            {yamlOf()?.domain}/{yamlOf()?.path}
          </p>
          <Snippet code={() => yamlOf()?.yaml ?? ""} language="yaml" label={yamlOf()?.name ?? t("automations.list.blueprint")} copy />
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            {t("common.action.close")}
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
              {t("automations.bp.builtin")}
            </Chip>
          )}
          {inUse() && (
            <Chip size="sm" variant="soft" color="accent">
              {t("automations.bp.used_by", { n: props.bp.used_by.length })}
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
        <span class="hidden sm:inline">{props.bp.domain === "automation" ? t("automations.bp.create_automation") : t("automations.bp.create_script")}</span>
      </Button>
      <Dropdown>
        <Tip label={t("automations.list.more")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("automations.list.more_for", { name: props.bp.name })}>
            <Icon icon={EllipsisVertical} size={16} />
          </Button>
        </Tip>
        <Dropdown.Menu
          aria-label={t("automations.bp.actions")}
          disabledKeys={[...(props.bp.source_url && isAdmin() ? [] : ["reimport"]), ...(deletable() && isAdmin() ? [] : ["delete"]), ...(webUrl(props.bp.source_url) ? [] : ["source"])]}
          onAction={(key: string | number) => {
            if (key === "yaml") props.onYaml(props.bp);
            else if (key === "source") openExternal(props.bp.source_url);
            else if (key === "reimport") props.onReimport(props.bp);
            else if (key === "delete") props.onDelete(props.bp);
          }}
        >
          <Dropdown.Item id="yaml" textValue={t("automations.bp.view_yaml")}>
            {t("automations.bp.view_yaml")}
          </Dropdown.Item>
          <Dropdown.Item id="source" textValue={t("automations.bp.open_source")}>
            <span class="flex items-center gap-1.5">
              {t("automations.bp.open_source")} <Icon icon={ExternalLink} size={12} />
            </span>
          </Dropdown.Item>
          <Dropdown.Item id="reimport" textValue={t("automations.bp.reimport")}>
            {t("automations.bp.reimport")}
          </Dropdown.Item>
          <Dropdown.Item id="delete" textValue={t("common.action.delete")} variant="danger">
            {inUse() ? t("automations.bp.delete_in_use", { users: props.bp.used_by.join(", ") }) : t("common.action.delete")}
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
      toast.success(t("automations.bp.imported", { name: r.blueprint.name }), { description: `${r.blueprint.domain}/${r.blueprint.path}` });
      if (r.errors?.length) toast.warning(t("automations.bp.reload_users_failed"), { description: r.errors.map((e) => `${e.id}: ${e.error}`).join("\n"), timeout: 10000 });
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
        <Modal.Heading>{t("automations.bp.import")}</Modal.Heading>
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
            <Tabs.List aria-label={t("automations.bp.import_source")}>
              <Tabs.Tab id="url">{t("automations.bp.from_url")}</Tabs.Tab>
              <Tabs.Tab id="yaml">{t("automations.bp.paste_yaml")}</Tabs.Tab>
            </Tabs.List>
            <Tabs.Panel id="url" class="pt-4">
              <TextField
                variant={FIELD}
                label={t("automations.bp.url")}
                value={url}
                inputMode="url"
                placeholder="https://github.com/…/motion_light.yaml"
                description={t("automations.bp.url_hint")}
                onChange={reset}
              />
            </Tabs.Panel>
            <Tabs.Panel id="yaml" class="pt-4">
              <TextArea
                variant={FIELD}
                aria-label={t("automations.bp.yaml")}
                class="min-h-[16rem] w-full font-mono text-xs"
                spellCheck={false}
                // i18n-ignore: YAML example
                placeholder={"blueprint:\n  name: …\n  domain: automation\n  input: …"}
                value={() => yaml()}
                onInput={(e) => {
                  yaml.set(e.currentTarget.value);
                  reset();
                }}
              />
            </Tabs.Panel>
          </Tabs>
          {/* i18n-ignore: path example */}
          <TextField variant={FIELD} label={t("automations.bp.save_as")} value={path} placeholder="author/name.yaml" description={t("automations.bp.save_as_hint")} />
          {error() && (
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("automations.bp.import_failed")}</Alert.Title>
                <Alert.Description>{error()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
          {preview() && (
            <div class="rounded-xl border border-separator p-3">
              <p class="font-medium">{preview()!.name}</p>
              <p class="text-xs text-muted">
                {t("automations.bp.preview_meta", { domain: preview()!.domain, n: preview()!.inputs.length })}
                {preview()!.author ? ` · ${t("automations.bp.by_author", { author: preview()!.author })}` : ""}
                {preview()!.min_version ? ` · HA ≥ ${preview()!.min_version}` : ""}
              </p>
              {preview()!.description && <p class="mt-2 whitespace-pre-line text-sm">{preview()!.description}</p>}
              <ul class="mt-2 list-inside list-disc text-xs text-muted">
                {preview()!.inputs.map((i) => (
                  <li>
                    {i.name}
                    {i.required ? ` ${t("automations.bp.required")}` : ""}
                  </li>
                ))}
              </ul>
              {preview()!.exists && (
                <div class="mt-3 flex flex-col gap-1">
                  <p class="text-sm text-warning">{t("automations.bp.exists")}</p>
                  <Switch isSelected={overwrite} label={t("automations.bp.replace")} />
                </div>
              )}
            </div>
          )}
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          {t("common.action.cancel")}
        </Button>
        {preview() ? (
          <Button variant="primary" isPending={busy()} isDisabled={!!preview()!.exists && !overwrite()} onPress={doImport}>
            {t("automations.bp.import_action")}
          </Button>
        ) : (
          <Button variant="primary" isPending={busy()} isDisabled={!canPreview()} onPress={doPreview}>
            {t("automations.bp.preview")}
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
    const saved = await attempt(
      () => api.createScript({ id: "", alias: alias().trim(), sequence: [], use_blueprint: { path: bp.path, input: cleanInputs(values()) } }),
      t("automations.bp.create_script_failed"),
      t("automations.bp.script_created"),
      saving,
    );
    if (saved) {
      props.open.set(false);
      navigate("/scripts");
    }
  };
  return (
    <FormDialog open={props.open} title={t("automations.bp.new_script_from", { name: props.blueprint()?.name ?? "" })} size="lg" scroll="inside" saveLabel={t("automations.bp.create_script")} pending={saving()} onSave={save}>
      {() => {
        const bp = props.blueprint();
        return bp ? (
          <div class="flex flex-col gap-5">
            <TextField variant={FIELD} label={t("automations.bp.name")} value={alias} isRequired />
            <BlueprintForm blueprint={bp} values={values} errors={errors} idPrefix="script-bp" />
          </div>
        ) : null;
      }}
    </FormDialog>
  );
}

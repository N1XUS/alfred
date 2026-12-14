// i18n: strict
// Scripts & scenes: list, run, and a visual + JSON editor (create / edit / delete).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { Tabs } from "@rivetjs/ui/tabs";
import { toast } from "@rivetjs/ui/toast";
import { Camera, Clapperboard, Pencil, Play, Plus, ScrollText, Trash2 } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, callService, isAdmin } from "../api/store.ts";
import type { Dict, Scene, Script } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { Empty, LoadError, Loading, PageHeader, SectionTitle, FIELD } from "../components/common.tsx";
import { cleanStep, Field, JsonField, StepDatalists, StepList } from "../components/StepEditor.tsx";
import { confirm } from "../components/confirm.tsx";
import { relativeTime } from "../lib/format.ts";
import { t, tOr } from "../lib/i18n.ts";
import { guardLeave } from "../router.ts";
import { namedIcon } from "../lib/icons.ts";
import { describeAction } from "./automationText.ts";
import { Tip } from "../components/Tip.tsx";
import { hasFields, ScriptRunDialog } from "../components/ScriptRunDialog.tsx";
import { RecentRuns } from "../components/TraceTimeline.tsx";
import { JsonPane, createJsonMode } from "../components/JsonPane.tsx";

type Kind = "scripts" | "scenes";
type Item = Script | Scene;

/** Starting draft of a new script / scene (built when opened: the default name follows the language). */
const template = (kind: Kind): Dict => ({
  scripts: {
    id: "my_script",
    alias: t("automations.ss.my_script"),
    icon: "scroll-text",
    sequence: [
      {
        service: "light.turn_on",
        target: { entity_id: "light.living_ceiling" },
      },
      { delay: "00:00:05" },
    ],
  },
  scenes: {
    id: "my_scene",
    name: t("automations.ss.my_scene"),
    icon: "clapperboard",
    entities: { "light.living_ceiling": { state: "on", brightness: 120 } },
  },
})[kind];

// Editor dialog state (one dialog for both kinds). The draft is the full object, so unknown fields survive.
const editorOpen = signal(false);
const editorKind = signal<Kind>("scripts");
const editorId = signal<string | null>(null);
const editorDraft = signal<Dict>({});
const editorTab = signal<string>("visual");
const editorVersion = signal(0);
const json = createJsonMode<Dict>({
  build: () => cleanStep(editorDraft()),
  apply: (v) => {
    editorDraft.set(v);
    editorVersion.update((n) => n + 1);
  },
});
const editorText = json.text;
/** JSON parse errors and save-time validation errors. */
const editorError = json.error;
const editorSaving = signal(false);
let onEditorSaved: ((kind: Kind, item: Item, prevId: string | null) => void) | null = null;
/** The draft as opened: compared with the current one to tell unsaved changes. */
let editorBase = "";

/** The current draft as comparable text (JSON tab included); null when the JSON tab does not parse. */
function draftKey(): string | null {
  if (editorTab() !== "json") return JSON.stringify(cleanStep(editorDraft()));
  try {
    return JSON.stringify(cleanStep(JSON.parse(editorText()) as Dict));
  } catch {
    return null;
  }
}

function editorDirty(): boolean {
  return editorOpen() && draftKey() !== editorBase;
}

function confirmDiscard(): Promise<boolean> {
  return confirm({
    title: t("automations.ss.discard_q"),
    body: editorKind() === "scripts" ? t("automations.ss.discard_script_body") : t("automations.ss.discard_scene_body"),
    confirmLabel: t("automations.ss.discard"),
  });
}

/** Close the editor (Cancel, close button, Escape, outside click), asking first when there are unsaved changes. */
async function requestCloseEditor() {
  if (editorDirty() && !(await confirmDiscard())) return;
  editorOpen.set(false);
}

function openEditor(kind: Kind, item: Item | null) {
  editorKind.set(kind);
  editorId.set(item?.id ?? null);
  editorDraft.set(structuredClone((item ?? template(kind)) as Dict));
  editorBase = JSON.stringify(cleanStep(editorDraft()));
  editorTab.set("visual");
  editorVersion.update((n) => n + 1);
  editorError.set("");
  editorOpen.set(true);
}

function validate(v: Dict): Item | null {
  try {
    if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error(t("automations.ss.err_object"));
    if (!v.id || typeof v.id !== "string") throw new Error(t("automations.ss.err_id_required"));
    if (!/^[a-z0-9_]+$/.test(v.id)) throw new Error(t("automations.ss.err_id_chars"));
    if (editorKind() === "scripts" && !Array.isArray(v.sequence)) throw new Error(t("automations.ss.err_sequence"));
    if (editorKind() === "scenes" && (typeof v.entities !== "object" || !v.entities || Array.isArray(v.entities)))
      throw new Error(t("automations.ss.err_entities"));
    editorError.set("");
    return v as unknown as Item;
  } catch (err) {
    editorError.set(errorMessage(err));
    return null;
  }
}

/** The current draft, taking the JSON tab into account. */
function currentDraft(): Dict | null {
  if (editorTab() !== "json") return cleanStep(editorDraft());
  const v = json.parse();
  return v ? cleanStep(v) : null;
}

function selectEditorTab(key: string | number) {
  const next = String(key);
  if (next === editorTab()) return;
  if (next === "json") json.open();
  else if (!json.leave()) return;
  editorTab.set(next);
}

export function ScriptsScenes(props: { tab: Kind }) {
  const tab = signal<string | number | null>(untrack(() => props.tab));
  const scripts = signal<Script[] | null>(null);
  const scenes = signal<Scene[] | null>(null);
  const error = signal("");

  const load = async () => {
    error.set("");
    try {
      const [sc, sn] = await Promise.all([api.scripts(), api.scenes()]);
      scripts.set(sc);
      scenes.set(sn);
    } catch (err) {
      error.set(errorMessage(err));
      scripts.set(scripts() ?? []);
      scenes.set(scenes() ?? []);
    }
  };
  clientEffect(() => {
    void load();
  });

  onEditorSaved = (kind, item, prevId) => {
    const target = kind === "scripts" ? scripts : scenes;
    (target as typeof scripts).update((l) => {
      const list = (l ?? []) as Item[];
      const i = list.findIndex((x) => x.id === (prevId ?? item.id));
      return (i < 0 ? [...list, item] : list.map((x, j) => (j === i ? item : x))) as Script[];
    });
  };

  const remove = async (kind: Kind, item: Item) => {
    const label = "alias" in item ? item.alias : item.name;
    const yes = await confirm({
      title: t("automations.ss.delete_q", { name: label }),
      body: t("automations.ss.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(() => (kind === "scripts" ? api.deleteScript(item.id) : api.deleteScene(item.id)), t("automations.ss.delete_failed"), t("automations.ss.deleted"));
    if (!ok) return;
    if (kind === "scripts") scripts.update((l) => (l ?? []).filter((x) => x.id !== item.id));
    else scenes.update((l) => (l ?? []).filter((x) => x.id !== item.id));
  };

  return (
    <div>
      <PageHeader
        title={t("automations.ss.title")}
        subtitle={t("automations.ss.subtitle")}
        actions={
          // Creating, saving and deleting are admin-only on the hub; members run and read.
          isAdmin() ? (
            <Button variant="primary" onPress={() => openEditor(tab() === "scenes" ? "scenes" : "scripts", null)}>
              <Icon icon={Plus} size={16} />
              {tab() === "scenes" ? t("automations.ss.new_scene") : t("automations.ss.new_script")}
            </Button>
          ) : undefined
        }
      />
      <Tabs class="w-full" selectedKey={tab}>
        <Tabs.List aria-label={t("automations.ss.tabs_label")}>
          <Tabs.Tab id="scripts">{t("automations.ss.scripts")}</Tabs.Tab>
          <Tabs.Tab id="scenes">{t("automations.ss.scenes")}</Tabs.Tab>
        </Tabs.List>
        <Tabs.Panel id="scripts" class="pt-5">
          {() => (
            <div>
              {() =>
                scripts() === null ? (
                  <Loading />
                ) : error() && !scripts()!.length ? (
                  <LoadError message={error()} onRetry={load} />
                ) : !scripts()!.length ? (
                  <Empty
                    icon={ScrollText}
                    title={t("automations.ss.no_scripts")}
                    description={t("automations.ss.no_scripts_hint")}
                  />
                ) : (
                  <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                    <For each={scripts()!} by={(s) => s.id}>
                      {(s) => <ScriptCard script={s()} onEdit={() => openEditor("scripts", s())} onDelete={() => remove("scripts", s())} />}
                    </For>
                  </div>
                )
              }
            </div>
          )}
        </Tabs.Panel>
        <Tabs.Panel id="scenes" class="pt-5">
          {() => (
            <div>
              {() =>
                scenes() === null ? (
                  <Loading />
                ) : error() && !scenes()!.length ? (
                  <LoadError message={error()} onRetry={load} />
                ) : !scenes()!.length ? (
                  <Empty icon={Clapperboard} title={t("automations.ss.no_scenes")} description={t("automations.ss.no_scenes_hint")} />
                ) : (
                  <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                    <For each={scenes()!} by={(s) => s.id}>
                      {(s) => <SceneCard scene={s()} onEdit={() => openEditor("scenes", s())} onDelete={() => remove("scenes", s())} />}
                    </For>
                  </div>
                )
              }
            </div>
          )}
        </Tabs.Panel>
      </Tabs>
      <EditorDialog />
    </div>
  );
}

function CardShell(props: {
  icon: ReturnType<typeof namedIcon>;
  fallbackIcon: NonNullable<ReturnType<typeof namedIcon>>;
  title: string;
  subtitle: string;
  badge?: string;
  active?: boolean;
  lines: string[];
  running: boolean;
  onRun: () => void;
  onEdit: () => void;
  onDelete: () => void;
  runLabel: string;
}) {
  return (
    <div class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="flex items-start gap-3">
        <div
          class={[
            "flex size-10 shrink-0 items-center justify-center rounded-xl",
            props.active ? "bg-accent-soft text-accent-soft-foreground" : "bg-default text-muted",
          ]}
        >
          <Icon icon={props.icon ?? props.fallbackIcon} size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <p class="truncate font-medium">{props.title}</p>
          <p class="truncate font-mono text-xs text-muted">{props.subtitle}</p>
        </div>
        {props.badge && (
          <Chip size="sm" variant="soft" color={props.active ? "accent" : "default"}>
            {props.badge}
          </Chip>
        )}
      </div>
      <ul class="flex flex-col gap-1 text-xs text-muted">
        {props.lines.slice(0, 4).map((l) => (
          <li class="truncate">• {l}</li>
        ))}
        {props.lines.length > 4 && <li>{t("automations.ss.more_lines", { n: props.lines.length - 4 })}</li>}
        {!props.lines.length && <li>{t("automations.ss.empty")}</li>}
      </ul>
      <div class="mt-auto flex items-center gap-2">
        <Button size="sm" variant="primary" isPending={props.running} onPress={props.onRun}>
          <Icon icon={Play} size={14} />
          {props.runLabel}
        </Button>
        <Button size="sm" variant="secondary" onPress={props.onEdit}>
          <Icon icon={Pencil} size={14} />
          {t("common.action.edit")}
        </Button>
        {isAdmin() && (
          <Tip label={t("common.action.delete")}>
            <Button size="sm" variant="ghost" isIconOnly aria-label={t("automations.ss.delete_name", { name: props.title })} class="ms-auto" onPress={props.onDelete}>
              <Icon icon={Trash2} size={14} />
            </Button>
          </Tip>
        )}
      </div>
    </div>
  );
}

function ScriptCard(props: { script: Script; onEdit: () => void; onDelete: () => void }) {
  const st = entity(`script.${props.script.id}`);
  const busy = signal(false);
  const runOpen = signal(false);
  // Each script is entity `script.<id>`; `turn_on` passes `variables` (the script's fields) and does not wait.
  const start = async (variables: Dict = {}) => {
    busy.set(true);
    const ok = await callService("script", "turn_on", {
      entity_id: `script.${props.script.id}`,
      ...(Object.keys(variables).length ? { variables } : {}),
    });
    if (ok) toast.success(t("automations.ss.started", { name: props.script.alias }));
    busy.set(false);
    return ok;
  };
  const run = () => (hasFields(props.script) ? runOpen.set(true) : void start());
  const running = computed(() => st()?.state === "on");
  return (
    <>
    {hasFields(props.script) && <ScriptRunDialog script={props.script} isOpen={runOpen} onRun={start} />}
    <CardShell
      icon={namedIcon(props.script.icon)}
      fallbackIcon={ScrollText}
      title={props.script.alias}
      subtitle={`script.${props.script.id}`}
      badge={running() ? t("automations.ss.running") : undefined}
      active={running()}
      lines={props.script.sequence.map(describeAction)}
      running={busy()}
      runLabel={hasFields(props.script) ? t("automations.ss.run_dots") : t("automations.list.run")}
      onRun={run}
      onEdit={props.onEdit}
      onDelete={props.onDelete}
    />
    </>
  );
}

function SceneCard(props: { scene: Scene; onEdit: () => void; onDelete: () => void }) {
  const st = entity(`scene.${props.scene.id}`);
  const busy = signal(false);
  const activate = async () => {
    busy.set(true);
    const ok = await callService("scene", "turn_on", {
      entity_id: `scene.${props.scene.id}`,
    });
    if (ok) toast.success(t("automations.ss.activated", { name: props.scene.name }));
    busy.set(false);
  };
  const last = computed(() => {
    const s = st()?.state;
    return s && !Number.isNaN(Date.parse(s)) ? t("automations.ss.activated_ago", { when: relativeTime(s) }) : undefined;
  });
  return (
    <CardShell
      icon={namedIcon(props.scene.icon)}
      fallbackIcon={Clapperboard}
      title={props.scene.name}
      subtitle={last() ?? `scene.${props.scene.id}`}
      lines={Object.entries(props.scene.entities).map(([id, v]) => `${id} → ${String((v as Dict).state ?? JSON.stringify(v))}`)}
      running={busy()}
      runLabel={t("automations.ss.activate")}
      onRun={activate}
      onEdit={props.onEdit}
      onDelete={props.onDelete}
    />
  );
}

function EditorDialog() {
  clientEffect(() => {
    const off = guardLeave(() => !editorDirty() || confirmDiscard());
    const onUnload = (e: BeforeUnloadEvent) => {
      if (!editorDirty()) return;
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => {
      off();
      window.removeEventListener("beforeunload", onUnload);
      // The editor state outlives the page: do not come back to a stale open dialog.
      editorOpen.set(false);
    };
  });

  const save = async () => {
    const draft = currentDraft();
    const item = draft && validate(draft);
    if (!item) return;
    const kind = editorKind();
    const prevId = editorId();
    editorSaving.set(true);
    try {
      const saved =
        kind === "scripts"
          ? prevId
            ? await api.saveScript(prevId, item as Script)
            : await api.createScript(item as Script)
          : prevId
            ? await api.saveScene(prevId, item as Scene)
            : await api.createScene(item as Scene);
      onEditorSaved?.(kind, saved && (saved as Item).id ? (saved as Item) : item, prevId);
      toast.success(kind === "scripts" ? t("automations.ss.script_saved") : t("automations.ss.scene_saved"));
      editorOpen.set(false);
    } catch (err) {
      editorError.set(errorMessage(err));
    }
    editorSaving.set(false);
  };

  // Scenes: overwrite each listed entity with its current live state + main attributes.
  const snapshot = () => {
    const draft = currentDraft();
    if (!draft || editorKind() !== "scenes") return;
    const entities = (draft.entities ?? {}) as Record<string, Dict>;
    const next: Record<string, Dict> = {};
    const keep = ["brightness", "color_temp_kelvin", "rgb_color", "percentage", "position", "temperature", "hvac_mode", "volume_level", "gradient", "gradient_mode"];
    for (const id of Object.keys(entities)) {
      const s = entity(id)();
      if (!s) {
        next[id] = entities[id];
        continue;
      }
      const attrs: Dict = {};
      for (const k of keep) if (s.attributes[k] !== undefined) attrs[k] = s.attributes[k];
      next[id] = { state: s.state, ...attrs };
    }
    const updated = { ...draft, entities: next };
    editorDraft.set(updated);
    if (editorTab() === "json") editorText.set(JSON.stringify(updated, null, 2));
    editorVersion.update((n) => n + 1);
    toast.info(t("automations.ss.captured"));
  };

  return (
    <Modal.Content
      isOpen={() => editorOpen()}
      onOpenChange={(o: boolean) => (o ? editorOpen.set(true) : void requestCloseEditor())}
      size="lg"
      scroll="inside"
    >
      <Modal.Header>
        <Modal.Heading>
          {editorKind() === "scripts"
            ? editorId()
              ? t("automations.ss.edit_script")
              : t("automations.ss.new_script")
            : editorId()
              ? t("automations.ss.edit_scene")
              : t("automations.ss.new_scene")}
        </Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <StepDatalists />
        <Tabs class="w-full" selectedKey={editorTab()} onSelectionChange={selectEditorTab}>
          <Tabs.List aria-label={t("automations.ss.editor_mode")}>
            <Tabs.Tab id="visual">{t("automations.ss.visual")}</Tabs.Tab>
            <Tabs.Tab id="json">JSON</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel id="visual" class="pt-4">
            {() => (
              <div>
                {() => {
                  editorVersion();
                  const kind = editorKind();
                  return untrack(() => (kind === "scripts" ? <ScriptForm /> : <SceneForm />));
                }}
              </div>
            )}
          </Tabs.Panel>
          <Tabs.Panel id="json" class="pt-4">
            {() => <JsonPane mode={json} label="JSON" class="min-h-[22rem]" />}
          </Tabs.Panel>
        </Tabs>
        {editorError() && <p class="mt-2 text-sm text-danger">{editorError()}</p>}
      </Modal.Body>
      <Modal.Footer>
        {editorKind() === "scenes" && (
          <Button variant="ghost" class="me-auto" onPress={snapshot}>
            <Icon icon={Camera} size={16} />
            {t("automations.ss.capture")}
          </Button>
        )}
        <Button slot="close" variant="secondary">
          {t("common.action.cancel")}
        </Button>
        {isAdmin() && (
          <Button variant="primary" isPending={editorSaving()} onPress={save}>
            {t("common.action.save")}
          </Button>
        )}
      </Modal.Footer>
    </Modal.Content>
  );
}

const patchDraft = (p: Dict) => editorDraft.update((d) => ({ ...d, ...p }));
/** Changes only when the draft becomes / stops being a blueprint instance (not on every edit). */
const draftIsBlueprint = computed(() => !!editorDraft().use_blueprint);
const draftStr = (k: string) => () => {
  const v = editorDraft()[k];
  return v === undefined || v === null ? "" : String(v);
};

function ScriptForm() {
  const isNew = !untrack(editorId);
  return (
    <div class="flex flex-col gap-5">
      <div class="grid gap-3 sm:grid-cols-2">
        <Field id="script-alias" label={t("automations.bp.name")} value={draftStr("alias")} onChange={(v) => patchDraft({ alias: v })} placeholder={t("automations.ss.script_name_placeholder")} />
        <Field
          id="script-id"
          label={isNew ? t("automations.ss.id_new", { example: "script.<id>" }) : t("automations.ss.id")}
          value={draftStr("id")}
          onChange={(v) => isNew && patchDraft({ id: v.toLowerCase().replace(/[^a-z0-9_]/g, "_") })}
          // i18n-ignore: id example
          placeholder="good_night"
        />
        <Field id="script-icon" label={t("automations.ss.icon")} value={draftStr("icon")} onChange={(v) => patchDraft({ icon: v || null })} placeholder="moon" />
        <Pick
          variant={FIELD}
          label={t("automations.ss.mode")}
          items={["single", "restart", "queued", "parallel"].map((m) => ({ value: m, label: tOr(`automations.mode.${m}`, m) }))}
          value={String(editorDraft().mode ?? "single")}
          onChange={(v: string) => patchDraft({ mode: v })}
        />
        <div class="sm:col-span-2">
          <Field
            id="script-description"
            label={t("automations.ss.description")}
            value={draftStr("description")}
            onChange={(v) => patchDraft({ description: v })}
            placeholder={t("automations.ss.optional")}
          />
        </div>
      </div>
      {() =>
        draftIsBlueprint()
          ? // Blueprint instance: fields and sequence come from the blueprint; only its inputs are edited here.
            untrack(() => (
              <section class="flex flex-col gap-3">
                <SectionTitle title={t("automations.ss.blueprint_inputs")} />
                <p class="-mt-2 text-xs text-muted">
                  {t("automations.ss.from_blueprint", { path: String((editorDraft().use_blueprint as Dict).path) })}
                </p>
                <JsonField
                  label={t("automations.trace.inputs")}
                  value={(editorDraft().use_blueprint as Dict).input ?? {}}
                  onChange={(v) => patchDraft({ use_blueprint: { ...(editorDraft().use_blueprint as Dict), input: v } })}
                  rows={6}
                />
                <div>
                  <Button size="sm" variant="secondary" onPress={() => patchDraft({ use_blueprint: undefined })}>
                    {t("automations.ss.detach")}
                  </Button>
                </div>
              </section>
            ))
          : untrack(() => (
              <>
                <section>
                  <SectionTitle title={t("automations.ss.fields")} count={Object.keys((editorDraft().fields as Dict) ?? {}).length} />
                  <p class="-mt-2 mb-3 text-xs text-muted">{t("automations.ss.fields_hint", { example: "{{ field_name }}" })}</p>
                  <ScriptFields />
                </section>
                <section>
                  <SectionTitle title={t("automations.ss.sequence")} count={((editorDraft().sequence as Dict[]) ?? []).length} />
                  <StepList kind="action" value={() => (editorDraft().sequence as Dict[]) ?? []} onChange={(l) => patchDraft({ sequence: l })} />
                </section>
                {editorId() && (
                  <section>
                    <SectionTitle title={t("automations.ss.recent_runs")} />
                    <RecentRuns traceKey={`script.${editorId()}`} />
                  </section>
                )}
              </>
            ))
      }
    </div>
  );
}

/** Object-of-objects editor with stable row keys (script fields, scene entities). */
function useEntryRows(get: () => Record<string, Dict>, set: (v: Record<string, Dict>) => void) {
  let n = 0;
  const keys = signal<string[]>(Object.keys(untrack(get)).map(() => `e${++n}`));
  const entries = () => Object.entries(get() ?? {});
  return {
    keys,
    entry: (i: number) => entries()[i] ?? ["", {}],
    // A name another row already uses is ignored (object keys must stay unique, rows stay aligned with keys).
    rename: (i: number, name: string) => {
      if (entries().some(([k], j) => j !== i && k === name)) return;
      set(Object.fromEntries(entries().map(([k, v], j) => (j === i ? [name, v] : [k, v]))));
    },
    update: (i: number, v: Dict) => set(Object.fromEntries(entries().map(([k, x], j) => (j === i ? [k, v] : [k, x])))),
    remove: (i: number) => {
      keys.update((k) => k.filter((_, j) => j !== i));
      set(Object.fromEntries(entries().filter((_, j) => j !== i)));
    },
    add: (name: string, v: Dict) => {
      if (name in (get() ?? {})) return false;
      keys.update((k) => [...k, `e${++n}`]);
      set({ ...(get() ?? {}), [name]: v });
      return true;
    },
  };
}

function ScriptFields() {
  const rows = useEntryRows(
    () => (editorDraft().fields as Record<string, Dict>) ?? {},
    (v) => patchDraft({ fields: v }),
  );
  return (
    <div class="flex flex-col gap-2">
      <For each={rows.keys()} by={(k) => k}>
        {(key) => {
          const i = computed(() => rows.keys().indexOf(key()));
          const val = () => rows.entry(i())[1] ?? {};
          return (
            <div class="grid items-end gap-2 rounded-xl bg-surface-secondary p-3 sm:grid-cols-[1fr_2fr_1fr_auto]">
              <Field
                variant="primary"
                id={`fld-${key()}-name`}
                label={t("automations.bp.name")}
                value={() => rows.entry(i())[0]}
                onChange={(v) => rows.rename(i(), v.replace(/[^a-zA-Z0-9_]/g, "_"))}
              />
              <Field
                variant="primary"
                id={`fld-${key()}-desc`}
                label={t("automations.ss.description")}
                value={() => String(val().description ?? "")}
                onChange={(v) => rows.update(i(), { ...val(), description: v })}
              />
              <Field
                variant="primary"
                id={`fld-${key()}-example`}
                label={t("automations.ss.example")}
                value={() => (val().example === undefined ? "" : String(val().example))}
                onChange={(v) =>
                  rows.update(i(), {
                    ...val(),
                    example: v === "" ? undefined : v,
                  })
                }
              />
              <Tip label={t("automations.ss.remove_field")}>
                <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.ss.remove_field")} onPress={() => rows.remove(i())}>
                  <Icon icon={Trash2} size={14} />
                </Button>
              </Tip>
            </div>
          );
        }}
      </For>
      <div>
        <Button
          size="sm"
          variant="secondary"
          onPress={() => {
            let name = "field";
            let n = 1;
            while (!rows.add(name, { description: "" })) name = `field_${++n}`;
          }}
        >
          <Icon icon={Plus} size={14} />
          {t("automations.ss.add_field")}
        </Button>
      </div>
    </div>
  );
}

function SceneForm() {
  const isNew = !untrack(editorId);
  const rows = useEntryRows(
    () => (editorDraft().entities as Record<string, Dict>) ?? {},
    (v) => patchDraft({ entities: v }),
  );
  const adding = signal("");
  const addEntity = (raw: string) => {
    const id = raw.trim();
    if (!id) return;
    const s = entity(id)();
    if (rows.add(id, { state: s?.state ?? "on" })) adding.set("");
    else toast.warning(t("automations.ss.already_in_scene", { id }));
  };
  return (
    <div class="flex flex-col gap-5">
      <div class="grid gap-3 sm:grid-cols-2">
        <Field id="scene-name" label={t("automations.bp.name")} value={draftStr("name")} onChange={(v) => patchDraft({ name: v })} placeholder={t("automations.ss.scene_name_placeholder")} />
        <Field
          id="scene-id"
          label={isNew ? t("automations.ss.id_new", { example: "scene.<id>" }) : t("automations.ss.id")}
          value={draftStr("id")}
          onChange={(v) => isNew && patchDraft({ id: v.toLowerCase().replace(/[^a-z0-9_]/g, "_") })}
          // i18n-ignore: id example
          placeholder="movie_night"
        />
        <Field
          id="scene-icon"
          label={t("automations.ss.icon")}
          value={draftStr("icon")}
          onChange={(v) => patchDraft({ icon: v || null })}
          placeholder="clapperboard"
        />
      </div>
      <section>
        <SectionTitle title={t("automations.bpf.entities")} count={rows.keys().length} />
        <p class="-mt-2 mb-3 text-xs text-muted">
          {t("automations.ss.entities_hint")}
        </p>
        <div class="flex flex-col gap-2">
          <For each={rows.keys()} by={(k) => k}>
            {(key) => {
              const i = computed(() => rows.keys().indexOf(key()));
              const id = () => rows.entry(i())[0];
              const val = () => rows.entry(i())[1] ?? {};
              const attrs = () => {
                const { state: _s, ...rest } = val();
                return rest;
              };
              return (
                <div class="flex flex-col gap-2 rounded-xl bg-surface-secondary p-3">
                  <div class="grid items-end gap-2 sm:grid-cols-[2fr_1fr_auto]">
                    <Field
                      variant="primary"
                      id={`ent-${key()}-id`}
                      label={t("automations.entity.label")}
                      list="alfred-entity-ids"
                      value={id}
                      onChange={(v) => rows.rename(i(), v.trim())}
                    />
                    <Field
                      variant="primary"
                      id={`ent-${key()}-state`}
                      label={t("automations.ss.state")}
                      value={() => String(val().state ?? "")}
                      onChange={(v) => rows.update(i(), { ...val(), state: v })}
                      placeholder="on"
                    />
                    <Tip label={t("automations.ss.remove_entity")}>
                      <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.ss.remove_entity")} onPress={() => rows.remove(i())}>
                        <Icon icon={Trash2} size={14} />
                      </Button>
                    </Tip>
                  </div>
                  <JsonField
                    variant="primary"
                    label={t("automations.ss.attributes")}
                    value={attrs()}
                    onChange={(x) => x && typeof x === "object" && !Array.isArray(x) && rows.update(i(), { state: val().state, ...(x as Dict) })}
                  />
                </div>
              );
            }}
          </For>
          <form
            class="flex items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              addEntity(adding());
            }}
          >
            <div class="flex-1">
              <Field
                id="scene-add"
                label={t("automations.entity.add")}
                list="alfred-entity-ids"
                value={() => adding()}
                onChange={(v) => adding.set(v)}
                placeholder="light.living_ceiling"
              />
            </div>
            <Button type="submit" size="sm" variant="secondary" isDisabled={!adding().trim()}>
              <Icon icon={Plus} size={14} />
              {t("common.action.add")}
            </Button>
          </form>
        </div>
      </section>
    </div>
  );
}

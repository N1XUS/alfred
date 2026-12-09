// Scripts & scenes: list, run, and a visual + JSON editor (create / edit / delete).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextArea } from "@rivetjs/ui/textarea";
import { toast } from "@rivetjs/ui/toast";
import { Camera, Clapperboard, Pencil, Play, Plus, ScrollText, Trash2 } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, callService } from "../api/store.ts";
import type { Dict, Scene, Script } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { Empty, LoadError, Loading, PageHeader, SectionTitle, FIELD } from "../components/common.tsx";
import { cleanStep, Field, JsonField, StepDatalists, StepList } from "../components/StepEditor.tsx";
import { confirm } from "../components/confirm.tsx";
import { relativeTime } from "../lib/format.ts";
import { guardLeave } from "../router.ts";
import { namedIcon } from "../lib/icons.ts";
import { describeAction } from "./automationText.ts";
import { Tip } from "../components/Tip.tsx";
import { hasFields, ScriptRunDialog } from "../components/ScriptRunDialog.tsx";
import { RecentRuns } from "../components/TraceTimeline.tsx";

type Kind = "scripts" | "scenes";
type Item = Script | Scene;

const TEMPLATES: Record<Kind, Dict> = {
  scripts: {
    id: "my_script",
    alias: "My script",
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
    name: "My scene",
    icon: "clapperboard",
    entities: { "light.living_ceiling": { state: "on", brightness: 120 } },
  },
};

// Editor dialog state (one dialog for both kinds). The draft is the full object, so unknown fields survive.
const editorOpen = signal(false);
const editorKind = signal<Kind>("scripts");
const editorId = signal<string | null>(null);
const editorDraft = signal<Dict>({});
const editorTab = signal<string>("visual");
const editorVersion = signal(0);
const editorText = signal("");
const editorError = signal("");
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
    title: "Discard unsaved changes?",
    body: `This ${editorKind() === "scripts" ? "script" : "scene"} has changes that are not saved yet.`,
    confirmLabel: "Discard",
    danger: true,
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
  editorDraft.set(structuredClone((item ?? TEMPLATES[kind]) as Dict));
  editorBase = JSON.stringify(cleanStep(editorDraft()));
  editorTab.set("visual");
  editorVersion.update((n) => n + 1);
  editorError.set("");
  editorOpen.set(true);
}

function validate(v: Dict): Item | null {
  try {
    if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("Must be a JSON object.");
    if (!v.id || typeof v.id !== "string") throw new Error("An id is required.");
    if (!/^[a-z0-9_]+$/.test(v.id)) throw new Error("The id may only contain a-z, 0-9 and _.");
    if (editorKind() === "scripts" && !Array.isArray(v.sequence)) throw new Error('"sequence" must be an array of actions.');
    if (editorKind() === "scenes" && (typeof v.entities !== "object" || !v.entities || Array.isArray(v.entities)))
      throw new Error('"entities" must be an object.');
    editorError.set("");
    return v as unknown as Item;
  } catch (err) {
    editorError.set(errorMessage(err));
    return null;
  }
}

function parseEditorText(): Dict | null {
  try {
    const v = JSON.parse(editorText()) as Dict;
    editorError.set("");
    return v;
  } catch (err) {
    editorError.set(errorMessage(err));
    return null;
  }
}

/** The current draft, taking the JSON tab into account. */
function currentDraft(): Dict | null {
  if (editorTab() !== "json") return cleanStep(editorDraft());
  const v = parseEditorText();
  return v ? cleanStep(v) : null;
}

function selectEditorTab(key: string | number) {
  const next = String(key);
  if (next === editorTab()) return;
  if (next === "json") {
    editorText.set(JSON.stringify(cleanStep(editorDraft()), null, 2));
  } else {
    const v = parseEditorText();
    if (!v) {
      toast.danger("Fix the JSON first", { description: editorError() });
      return;
    }
    editorDraft.set(v);
    editorVersion.update((n) => n + 1);
  }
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
      title: `Delete “${label}”?`,
      body: "This cannot be undone.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(() => (kind === "scripts" ? api.deleteScript(item.id) : api.deleteScene(item.id)), "Could not delete", "Deleted");
    if (!ok) return;
    if (kind === "scripts") scripts.update((l) => (l ?? []).filter((x) => x.id !== item.id));
    else scenes.update((l) => (l ?? []).filter((x) => x.id !== item.id));
  };

  return (
    <div>
      <PageHeader
        title="Scripts & Scenes"
        subtitle="Reusable action sequences and saved device states."
        actions={
          <Button variant="primary" onPress={() => openEditor(tab() === "scenes" ? "scenes" : "scripts", null)}>
            <Icon icon={Plus} size={16} />
            {tab() === "scenes" ? "New scene" : "New script"}
          </Button>
        }
      />
      <Tabs class="w-full" selectedKey={tab}>
        <Tabs.List aria-label="Scripts and scenes">
          <Tabs.Tab id="scripts">Scripts</Tabs.Tab>
          <Tabs.Tab id="scenes">Scenes</Tabs.Tab>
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
                    title="No scripts"
                    description="Scripts are action sequences you can run from dashboards, automations or the assistant."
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
                  <Empty icon={Clapperboard} title="No scenes" description="Scenes store the states of several devices and restore them in one go." />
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
        {props.lines.length > 4 && <li>+ {props.lines.length - 4} more</li>}
        {!props.lines.length && <li>Empty</li>}
      </ul>
      <div class="mt-auto flex items-center gap-2">
        <Button size="sm" variant="primary" isPending={props.running} onPress={props.onRun}>
          <Icon icon={Play} size={14} />
          {props.runLabel}
        </Button>
        <Button size="sm" variant="secondary" onPress={props.onEdit}>
          <Icon icon={Pencil} size={14} />
          Edit
        </Button>
        <Tip label="Delete">
          <Button size="sm" variant="ghost" isIconOnly aria-label={`Delete ${props.title}`} class="ml-auto" onPress={props.onDelete}>
            <Icon icon={Trash2} size={14} />
          </Button>
        </Tip>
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
    if (ok) toast.success(`“${props.script.alias}” started`);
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
      badge={running() ? "Running" : undefined}
      active={running()}
      lines={props.script.sequence.map(describeAction)}
      running={busy()}
      runLabel={hasFields(props.script) ? "Run…" : "Run"}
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
    if (ok) toast.success(`“${props.scene.name}” activated`);
    busy.set(false);
  };
  const last = computed(() => {
    const s = st()?.state;
    return s && !Number.isNaN(Date.parse(s)) ? `Activated ${relativeTime(s)}` : undefined;
  });
  return (
    <CardShell
      icon={namedIcon(props.scene.icon)}
      fallbackIcon={Clapperboard}
      title={props.scene.name}
      subtitle={last() ?? `scene.${props.scene.id}`}
      lines={Object.entries(props.scene.entities).map(([id, v]) => `${id} → ${String((v as Dict).state ?? JSON.stringify(v))}`)}
      running={busy()}
      runLabel="Activate"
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
      toast.success(kind === "scripts" ? "Script saved" : "Scene saved");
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
    const keep = ["brightness", "color_temp_kelvin", "rgb_color", "percentage", "position", "temperature", "hvac_mode", "volume_level"];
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
    toast.info("Captured the current states");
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
          {editorId() ? "Edit" : "New"} {editorKind() === "scripts" ? "script" : "scene"}
        </Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <StepDatalists />
        <Tabs class="w-full" selectedKey={editorTab()} onSelectionChange={selectEditorTab}>
          <Tabs.List aria-label="Editor mode">
            <Tabs.Tab id="visual">Visual</Tabs.Tab>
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
            {() => (
              <TextArea
                variant={FIELD}
                aria-label="JSON"
                class="min-h-[22rem] w-full font-mono text-xs leading-relaxed"
                spellCheck={false}
                value={() => editorText()}
                onInput={(e) => {
                  editorText.set(e.currentTarget.value);
                  parseEditorText();
                }}
              />
            )}
          </Tabs.Panel>
        </Tabs>
        {editorError() && <p class="mt-2 text-sm text-danger">{editorError()}</p>}
      </Modal.Body>
      <Modal.Footer>
        {editorKind() === "scenes" && (
          <Button variant="ghost" class="mr-auto" onPress={snapshot}>
            <Icon icon={Camera} size={16} />
            Capture current states
          </Button>
        )}
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={editorSaving()} onPress={save}>
          Save
        </Button>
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
        <Field id="script-alias" label="Name" value={draftStr("alias")} onChange={(v) => patchDraft({ alias: v })} placeholder="Good night" />
        <Field
          id="script-id"
          label={isNew ? "ID (script.<id>)" : "ID"}
          value={draftStr("id")}
          onChange={(v) => isNew && patchDraft({ id: v.toLowerCase().replace(/[^a-z0-9_]/g, "_") })}
          placeholder="good_night"
        />
        <Field id="script-icon" label="Icon (lucide name)" value={draftStr("icon")} onChange={(v) => patchDraft({ icon: v || null })} placeholder="moon" />
        <Pick
          variant={FIELD}
          label="Mode"
          items={[
            { value: "single", label: "Single" },
            { value: "restart", label: "Restart" },
            { value: "queued", label: "Queued" },
            { value: "parallel", label: "Parallel" },
          ]}
          value={String(editorDraft().mode ?? "single")}
          onChange={(v: string) => patchDraft({ mode: v })}
        />
        <div class="sm:col-span-2">
          <Field
            id="script-description"
            label="Description"
            value={draftStr("description")}
            onChange={(v) => patchDraft({ description: v })}
            placeholder="Optional"
          />
        </div>
      </div>
      {() =>
        draftIsBlueprint()
          ? // Blueprint instance: fields and sequence come from the blueprint; only its inputs are edited here.
            untrack(() => (
              <section class="flex flex-col gap-3">
                <SectionTitle title="Blueprint inputs" />
                <p class="-mt-2 text-xs text-muted">
                  Created from blueprint <span class="font-mono">{String((editorDraft().use_blueprint as Dict).path)}</span>; the steps come from the blueprint.
                </p>
                <JsonField
                  label="Inputs"
                  value={(editorDraft().use_blueprint as Dict).input ?? {}}
                  onChange={(v) => patchDraft({ use_blueprint: { ...(editorDraft().use_blueprint as Dict), input: v } })}
                  rows={6}
                />
                <div>
                  <Button size="sm" variant="secondary" onPress={() => patchDraft({ use_blueprint: undefined })}>
                    Detach from blueprint (edit steps)
                  </Button>
                </div>
              </section>
            ))
          : untrack(() => (
              <>
                <section>
                  <SectionTitle title="Fields" count={Object.keys((editorDraft().fields as Dict) ?? {}).length} />
                  <p class="-mt-2 mb-3 text-xs text-muted">Inputs the caller can pass; use them in steps as {"{{ field_name }}"}.</p>
                  <ScriptFields />
                </section>
                <section>
                  <SectionTitle title="Sequence" count={((editorDraft().sequence as Dict[]) ?? []).length} />
                  <StepList kind="action" value={() => (editorDraft().sequence as Dict[]) ?? []} onChange={(l) => patchDraft({ sequence: l })} />
                </section>
                {editorId() && (
                  <section>
                    <SectionTitle title="Recent runs" />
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
                label="Name"
                value={() => rows.entry(i())[0]}
                onChange={(v) => rows.rename(i(), v.replace(/[^a-zA-Z0-9_]/g, "_"))}
              />
              <Field
                variant="primary"
                id={`fld-${key()}-desc`}
                label="Description"
                value={() => String(val().description ?? "")}
                onChange={(v) => rows.update(i(), { ...val(), description: v })}
              />
              <Field
                variant="primary"
                id={`fld-${key()}-example`}
                label="Example"
                value={() => (val().example === undefined ? "" : String(val().example))}
                onChange={(v) =>
                  rows.update(i(), {
                    ...val(),
                    example: v === "" ? undefined : v,
                  })
                }
              />
              <Tip label="Remove field">
                <Button isIconOnly size="sm" variant="ghost" aria-label="Remove field" onPress={() => rows.remove(i())}>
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
          Add field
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
    else toast.warning(`${id} is already in the scene`);
  };
  return (
    <div class="flex flex-col gap-5">
      <div class="grid gap-3 sm:grid-cols-2">
        <Field id="scene-name" label="Name" value={draftStr("name")} onChange={(v) => patchDraft({ name: v })} placeholder="Movie night" />
        <Field
          id="scene-id"
          label={isNew ? "ID (scene.<id>)" : "ID"}
          value={draftStr("id")}
          onChange={(v) => isNew && patchDraft({ id: v.toLowerCase().replace(/[^a-z0-9_]/g, "_") })}
          placeholder="movie_night"
        />
        <Field
          id="scene-icon"
          label="Icon (lucide name)"
          value={draftStr("icon")}
          onChange={(v) => patchDraft({ icon: v || null })}
          placeholder="clapperboard"
        />
      </div>
      <section>
        <SectionTitle title="Entities" count={rows.keys().length} />
        <p class="-mt-2 mb-3 text-xs text-muted">
          Each entity's target state and attributes (e.g. brightness). "Capture current states" fills them from the live values.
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
                      label="Entity"
                      list="alfred-entity-ids"
                      value={id}
                      onChange={(v) => rows.rename(i(), v.trim())}
                    />
                    <Field
                      variant="primary"
                      id={`ent-${key()}-state`}
                      label="State"
                      value={() => String(val().state ?? "")}
                      onChange={(v) => rows.update(i(), { ...val(), state: v })}
                      placeholder="on"
                    />
                    <Tip label="Remove entity">
                      <Button isIconOnly size="sm" variant="ghost" aria-label="Remove entity" onPress={() => rows.remove(i())}>
                        <Icon icon={Trash2} size={14} />
                      </Button>
                    </Tip>
                  </div>
                  <JsonField
                    variant="primary"
                    label="Attributes"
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
                label="Add entity"
                list="alfred-entity-ids"
                value={() => adding()}
                onChange={(v) => adding.set(v)}
                placeholder="light.living_ceiling"
              />
            </div>
            <Button type="submit" size="sm" variant="secondary" isDisabled={!adding().trim()}>
              <Icon icon={Plus} size={14} />
              Add
            </Button>
          </form>
        </div>
      </section>
    </div>
  );
}

// Settings → Import: bring automations / scripts / scenes over from Home Assistant YAML.
// "Preview" is a dry run; "Import" writes. Each item gets a status row.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Eye, FileUp, Import } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import type { HaImportResult, HaImportSection } from "../api/types.ts";
import { Panel, SectionTitle, FIELD } from "../components/common.tsx";
import { href } from "../router.ts";

type Kind = "automations" | "scripts" | "scenes";
type RowKind = Kind | "blueprints";
const KINDS: { id: Kind; label: string; file: string; placeholder: string }[] = [
  {
    id: "automations",
    label: "Automations",
    file: "automations.yaml",
    placeholder:
      "- id: '1700000000000'\n  alias: Porch light at sunset\n  trigger:\n    - platform: sun\n      event: sunset\n  action:\n    - service: light.turn_on\n      target:\n        entity_id: light.porch",
  },
  {
    id: "scripts",
    label: "Scripts",
    file: "scripts.yaml",
    placeholder: "good_night:\n  alias: Good night\n  sequence:\n    - service: light.turn_off\n      target:\n        area_id: living_room",
  },
  {
    id: "scenes",
    label: "Scenes",
    file: "scenes.yaml",
    placeholder: "- id: movie_night\n  name: Movie night\n  entities:\n    light.living_ceiling:\n      state: 'on'\n      brightness: 40",
  },
];

interface Row {
  key: string;
  kind: RowKind;
  name: string;
  id: string | null;
  status: "ok" | "skipped" | "error";
  detail: string;
}

function rowsOf(kind: RowKind, s: HaImportSection | undefined): Row[] {
  if (!s) return [];
  return [
    ...(s.imported ?? []).map((id, i): Row => ({
      key: `${kind}-ok-${i}`,
      kind,
      name: id,
      id,
      status: "ok",
      detail: "",
    })),
    ...(s.skipped ?? []).map((x, i): Row => ({
      key: `${kind}-skip-${i}`,
      kind,
      name: x.alias || x.id,
      id: x.id || null,
      status: "skipped",
      detail: x.reason,
    })),
    ...(s.errors ?? []).map((x, i): Row => ({
      key: `${kind}-err-${i}`,
      kind,
      name: x.alias || `Item #${x.index + 1}`,
      id: null,
      status: "error",
      detail: x.error,
    })),
  ];
}

function itemHref(kind: RowKind, id: string): string {
  if (kind === "blueprints") return href("/blueprints");
  if (kind === "automations") return href(`/automations/edit/${encodeURIComponent(id)}`);
  return href(kind === "scenes" ? "/scripts/scenes" : "/scripts");
}

export function ImportSection() {
  const texts = {
    automations: signal(""),
    scripts: signal(""),
    scenes: signal(""),
  };
  /** Blueprint files picked from an HA `blueprints/` folder: `automation/<path>` → YAML. */
  const bpFiles = signal<Record<string, string>>({});
  /** HA config directory on the hub's own filesystem. */
  const configDir = signal("");
  const result = signal<HaImportResult | null>(null);
  /** true once `result` comes from a real import (not a preview). */
  const applied = signal(false);
  const pending = signal<"preview" | "import" | null>(null);

  const hasInput = computed(() => KINDS.some((k) => texts[k.id]().trim() !== "") || Object.keys(bpFiles()).length > 0 || configDir().trim() !== "");
  const rows = computed(() => {
    const r = result();
    return r ? [...rowsOf("blueprints", r.blueprints), ...KINDS.flatMap((k) => rowsOf(k.id, r[k.id]))] : [];
  });
  const counts = computed(() => {
    const l = rows();
    return {
      ok: l.filter((x) => x.status === "ok").length,
      skipped: l.filter((x) => x.status === "skipped").length,
      errors: l.filter((x) => x.status === "error").length,
    };
  });

  const setText = (k: Kind, v: string) => {
    texts[k].set(v);
    // A preview no longer matches edited input.
    if (!applied()) result.set(null);
  };

  const loadFile = async (k: Kind, input: HTMLInputElement) => {
    const f = input.files?.[0];
    if (!f) return;
    try {
      setText(k, await f.text());
      applied.set(false);
      result.set(null);
    } catch (err) {
      toast.danger("Could not read the file", {
        description: errorMessage(err),
      });
    }
    input.value = "";
  };

  /** Folder picker: keep `<domain>/<path>.yaml` below `blueprints/` (paths must match `use_blueprint.path`). */
  const loadBlueprints = async (input: HTMLInputElement) => {
    const out: Record<string, string> = {};
    for (const f of Array.from(input.files ?? [])) {
      const rel = (f.webkitRelativePath || f.name).split("/");
      const i = rel.findIndex((p) => p === "automation" || p === "script");
      if (i < 0 || !/\.ya?ml$/.test(f.name)) continue;
      try {
        out[rel.slice(i).join("/")] = await f.text();
      } catch {
        /* unreadable file: skipped */
      }
    }
    if (!Object.keys(out).length) toast.warning("No blueprints found", { description: "Pick your Home Assistant blueprints folder (it contains automation/ and script/)." });
    bpFiles.set(out);
    applied.set(false);
    result.set(null);
    input.value = "";
  };

  const run = async (dryRun: boolean) => {
    pending.set(dryRun ? "preview" : "import");
    try {
      const body: Record<string, unknown> = { dry_run: dryRun };
      for (const k of KINDS) {
        const t = texts[k.id]();
        if (t.trim()) body[k.id] = t;
      }
      if (Object.keys(bpFiles()).length) body.blueprints = bpFiles();
      if (configDir().trim()) body.config_dir = configDir().trim();
      const r = await api.importHomeAssistant(body as { dry_run: boolean });
      result.set(r);
      applied.set(!dryRun);
      if (!dryRun) {
        const n = KINDS.reduce((acc, k) => acc + (r[k.id]?.imported?.length ?? 0), r.blueprints?.imported?.length ?? 0);
        toast.success(`Imported ${n} item${n === 1 ? "" : "s"}`);
      }
    } catch (err) {
      toast.danger(dryRun ? "Preview failed" : "Import failed", {
        description: errorMessage(err),
      });
    } finally {
      pending.set(null);
    }
  };

  const reset = () => {
    for (const k of KINDS) texts[k.id].set("");
    bpFiles.set({});
    configDir.set("");
    result.set(null);
    applied.set(false);
  };

  return (
    <div class="flex flex-col gap-5">
      <Panel>
        <SectionTitle title="Import from Home Assistant" icon={Import} />
        <p class="mb-4 text-sm text-muted">
          Paste the contents of your Home Assistant YAML files, or load them from disk. Preview first to see what will be imported; nothing is saved until you
          press Import.
        </p>
        <div class="grid gap-4 xl:grid-cols-3">
          {KINDS.map((k) => (
            <div class="flex min-w-0 flex-col gap-1.5">
              <div class="flex items-center justify-between gap-2">
                <span class="text-sm font-medium">
                  {k.label} <span class="font-mono text-xs font-normal text-muted">{k.file}</span>
                </span>
                <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg px-2 py-1 text-xs font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                  <input type="file" accept=".yaml,.yml,text/yaml,application/x-yaml" class="sr-only" onChange={(e) => void loadFile(k.id, e.currentTarget)} />
                  <Icon icon={FileUp} size={14} />
                  Load file
                </label>
              </div>
              <TextArea
                variant={FIELD}
                aria-label={`${k.label} YAML`}
                class="min-h-[12rem] w-full font-mono text-xs"
                placeholder={k.placeholder}
                value={() => texts[k.id]()}
                onInput={(e) => setText(k.id, e.currentTarget.value)}
              />
            </div>
          ))}
        </div>
        <div class="mt-4 grid gap-4 md:grid-cols-2">
          <div class="flex min-w-0 flex-col gap-1.5">
            <span class="text-sm font-medium">
              Blueprints <span class="font-mono text-xs font-normal text-muted">blueprints/</span>
            </span>
            <div class="flex flex-wrap items-center gap-2">
              <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg border border-separator px-2.5 py-1.5 text-xs font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                <input type="file" multiple {...{ webkitdirectory: "" }} class="sr-only" onChange={(e) => void loadBlueprints(e.currentTarget)} />
                <Icon icon={FileUp} size={14} />
                Load blueprints folder
              </label>
              <span class="text-xs text-muted">
                {Object.keys(bpFiles()).length ? `${Object.keys(bpFiles()).length} blueprint file(s) loaded` : "Imported before the automations that use them."}
              </span>
            </div>
          </div>
          <div class="flex min-w-0 flex-col gap-1.5">
            <TextField
              variant={FIELD}
              label="Or: Home Assistant config folder on the hub"
              value={configDir}
              placeholder="/mnt/homeassistant/config"
              description="Reads automations.yaml, scripts.yaml, scenes.yaml and blueprints/ from the hub's disk; the fields above are ignored."
              onChange={() => {
                if (!applied()) result.set(null);
              }}
            />
          </div>
        </div>
        <div class="mt-4 flex flex-wrap items-center gap-2">
          <Button variant="secondary" isDisabled={!hasInput() || pending() !== null} isPending={pending() === "preview"} onPress={() => void run(true)}>
            <Icon icon={Eye} size={16} />
            Preview
          </Button>
          <Button
            variant="primary"
            isDisabled={!result() || applied() || counts().ok === 0 || pending() !== null}
            isPending={pending() === "import"}
            onPress={() => void run(false)}
          >
            <Icon icon={Import} size={16} />
            Import
          </Button>
          {() =>
            result() || hasInput() ? (
              <Button variant="ghost" onPress={reset}>
                Clear
              </Button>
            ) : null
          }
          <span class="text-xs text-muted">{() => (!result() && hasInput() ? "Preview to enable Import." : "")}</span>
        </div>
      </Panel>

      {() => {
        const r = result();
        if (!r) return null;
        const c = counts();
        return (
          <Panel>
            <SectionTitle
              title={applied() ? "Import result" : "Preview"}
              actions={
                <div class="flex flex-wrap gap-1.5">
                  <Chip size="sm" variant="soft" color="success">{`${c.ok} ${applied() ? "imported" : "ready"}`}</Chip>
                  {c.skipped > 0 && <Chip size="sm" variant="soft" color="warning">{`${c.skipped} skipped`}</Chip>}
                  {c.errors > 0 && <Chip size="sm" variant="soft" color="danger">{`${c.errors} with errors`}</Chip>}
                </div>
              }
            />
            {r.warnings?.length ? (
              <Alert status="warning" class="mb-3">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>Warnings</Alert.Title>
                  <Alert.Description>
                    <ul class="list-disc pl-4">
                      {r.warnings.map((w) => (
                        <li>{w}</li>
                      ))}
                    </ul>
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}
            {rows().length === 0 ? (
              <p class="py-6 text-center text-sm text-muted">Nothing found to import.</p>
            ) : (
              <div class="overflow-x-auto">
                <table class="w-full text-left text-sm">
                  <thead class="text-xs uppercase tracking-wide text-muted">
                    <tr class="border-b border-separator">
                      <th class="py-2 pr-3 font-medium">Type</th>
                      <th class="py-2 pr-3 font-medium">Item</th>
                      <th class="py-2 pr-3 font-medium">Status</th>
                      <th class="py-2 font-medium">Details</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={rows()} by={(x) => x.key}>
                      {(x) => (
                        <tr class="border-b border-separator/60 last:border-0">
                          <td class="py-2 pr-3 text-muted">{KINDS.find((k) => k.id === x().kind)?.label ?? "Blueprint"}</td>
                          <td class="py-2 pr-3 font-medium">
                            {x().status === "ok" && applied() && x().id ? (
                              <a class="text-accent underline-offset-2 hover:underline" href={itemHref(x().kind, x().id!)}>
                                {x().name}
                              </a>
                            ) : (
                              x().name
                            )}
                          </td>
                          <td class="py-2 pr-3">
                            <Chip size="sm" variant="soft" color={x().status === "ok" ? "success" : x().status === "skipped" ? "warning" : "danger"}>
                              {x().status === "ok" ? (applied() ? "Imported" : "Will import") : x().status === "skipped" ? "Skipped" : "Error"}
                            </Chip>
                          </td>
                          <td class="py-2 text-muted">{x().detail || "–"}</td>
                        </tr>
                      )}
                    </For>
                  </tbody>
                </table>
              </div>
            )}
          </Panel>
        );
      }}
    </div>
  );
}

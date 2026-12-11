// i18n: strict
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
import { api } from "../api/client.ts";
import type { HaImportResult, HaImportSection } from "../api/types.ts";
import { Panel, SectionTitle, FIELD } from "../components/common.tsx";
import { hubText, t } from "../lib/i18n.ts";
import { href } from "../router.ts";
import { attempt } from "../api/store.ts";

type Kind = "automations" | "scripts" | "scenes";
type RowKind = Kind | "blueprints";
/** `labelKey` is a catalog key (translated at render); `file` and `placeholder` are Home Assistant YAML (not translated). */
const KINDS: { id: Kind; labelKey: string; file: string; placeholder: string }[] = [
  {
    id: "automations",
    labelKey: "admin.import.kind.automations",
    file: "automations.yaml",
    placeholder: // i18n-ignore: YAML sample
      "- id: '1700000000000'\n  alias: Porch light at sunset\n  trigger:\n    - platform: sun\n      event: sunset\n  action:\n    - service: light.turn_on\n      target:\n        entity_id: light.porch",
  },
  {
    id: "scripts",
    labelKey: "admin.import.kind.scripts",
    file: "scripts.yaml",
    // i18n-ignore: YAML sample
    placeholder: "good_night:\n  alias: Good night\n  sequence:\n    - service: light.turn_off\n      target:\n        area_id: living_room",
  },
  {
    id: "scenes",
    labelKey: "admin.import.kind.scenes",
    file: "scenes.yaml",
    // i18n-ignore: YAML sample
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
      detail: hubText(x, "reason"),
    })),
    ...(s.errors ?? []).map((x, i): Row => ({
      key: `${kind}-err-${i}`,
      kind,
      name: x.alias || t("admin.import.item_n", { n: x.index + 1 }),
      id: null,
      status: "error",
      detail: hubText(x, "error"),
    })),
  ];
}

function itemHref(kind: RowKind, id: string): string {
  if (kind === "blueprints") return href("/blueprints");
  if (kind === "automations") return href(`/automations/edit/${encodeURIComponent(id)}`);
  return href(kind === "scenes" ? "/scripts/scenes" : "/scripts");
}

function kindLabel(kind: RowKind): string {
  const k = KINDS.find((x) => x.id === kind);
  return k ? t(k.labelKey) : t("admin.import.kind.blueprint");
}

function statusLabel(status: Row["status"], applied: boolean): string {
  if (status === "ok") return applied ? t("admin.import.status.imported") : t("admin.import.status.will_import");
  return status === "skipped" ? t("admin.import.status.skipped") : t("admin.import.status.error");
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
    await attempt(async () => {
      setText(k, await f.text());
      applied.set(false);
      result.set(null);
    }, t("admin.import.read_failed"));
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
    if (!Object.keys(out).length) toast.warning(t("admin.import.no_blueprints"), { description: t("admin.import.no_blueprints_hint") });
    bpFiles.set(out);
    applied.set(false);
    result.set(null);
    input.value = "";
  };

  const run = async (dryRun: boolean) => {
    pending.set(dryRun ? "preview" : "import");
    await attempt(
      async () => {
        const body: Record<string, unknown> = { dry_run: dryRun };
        for (const k of KINDS) {
          const text = texts[k.id]();
          if (text.trim()) body[k.id] = text;
        }
        if (Object.keys(bpFiles()).length) body.blueprints = bpFiles();
        if (configDir().trim()) body.config_dir = configDir().trim();
        const r = await api.importHomeAssistant(body as { dry_run: boolean });
        result.set(r);
        applied.set(!dryRun);
        if (!dryRun) {
          const n = KINDS.reduce((acc, k) => acc + (r[k.id]?.imported?.length ?? 0), r.blueprints?.imported?.length ?? 0);
          toast.success(t("admin.import.imported_toast", { n }));
        }
      },
      dryRun ? t("admin.import.preview_failed") : t("admin.import.import_failed"),
    );
    pending.set(null);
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
        <SectionTitle title={t("admin.import.title")} icon={Import} />
        <p class="mb-4 text-sm text-muted">{t("admin.import.intro")}</p>
        <div class="grid gap-4 xl:grid-cols-3">
          {KINDS.map((k) => (
            <div class="flex min-w-0 flex-col gap-1.5">
              <div class="flex items-center justify-between gap-2">
                <span class="text-sm font-medium">
                  {t(k.labelKey)}{" "}
                  <span class="font-mono text-xs font-normal text-muted" dir="ltr">
                    {k.file}
                  </span>
                </span>
                <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg px-2 py-1 text-xs font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                  <input type="file" accept=".yaml,.yml,text/yaml,application/x-yaml" class="sr-only" onChange={(e) => void loadFile(k.id, e.currentTarget)} />
                  <Icon icon={FileUp} size={14} />
                  {t("admin.import.load_file")}
                </label>
              </div>
              <TextArea
                variant={FIELD}
                aria-label={t("admin.import.yaml_label", { kind: t(k.labelKey) })}
                class="min-h-[12rem] w-full font-mono text-xs"
                dir="ltr"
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
              {t("admin.import.kind.blueprints")}{" "}
              <span class="font-mono text-xs font-normal text-muted" dir="ltr">
                {/* i18n-ignore: folder name */}
                blueprints/
              </span>
            </span>
            <div class="flex flex-wrap items-center gap-2">
              <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg border border-separator px-2.5 py-1.5 text-xs font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                <input type="file" multiple {...{ webkitdirectory: "" }} class="sr-only" onChange={(e) => void loadBlueprints(e.currentTarget)} />
                <Icon icon={FileUp} size={14} />
                {t("admin.import.load_blueprints")}
              </label>
              <span class="text-xs text-muted">
                {Object.keys(bpFiles()).length
                  ? t("admin.import.blueprints_loaded", { n: Object.keys(bpFiles()).length })
                  : t("admin.import.blueprints_hint")}
              </span>
            </div>
          </div>
          <div class="flex min-w-0 flex-col gap-1.5">
            <TextField
              variant={FIELD}
              label={t("admin.import.config_dir")}
              value={configDir}
              placeholder="/mnt/homeassistant/config"
              description={t("admin.import.config_dir_hint")}
              onChange={() => {
                if (!applied()) result.set(null);
              }}
            />
          </div>
        </div>
        <div class="mt-4 flex flex-wrap items-center gap-2">
          <Button variant="secondary" isDisabled={!hasInput() || pending() !== null} isPending={pending() === "preview"} onPress={() => void run(true)}>
            <Icon icon={Eye} size={16} />
            {t("admin.import.preview")}
          </Button>
          <Button
            variant="primary"
            isDisabled={!result() || applied() || counts().ok === 0 || pending() !== null}
            isPending={pending() === "import"}
            onPress={() => void run(false)}
          >
            <Icon icon={Import} size={16} />
            {t("admin.import.import")}
          </Button>
          {() =>
            result() || hasInput() ? (
              <Button variant="ghost" onPress={reset}>
                {t("admin.import.clear")}
              </Button>
            ) : null
          }
          <span class="text-xs text-muted">{() => (!result() && hasInput() ? t("admin.import.preview_first") : "")}</span>
        </div>
      </Panel>

      {() => {
        const r = result();
        if (!r) return null;
        const c = counts();
        return (
          <Panel>
            <SectionTitle
              title={applied() ? t("admin.import.result_title") : t("admin.import.preview")}
              actions={
                <div class="flex flex-wrap gap-1.5">
                  <Chip size="sm" variant="soft" color="success">
                    {applied() ? t("admin.import.count.imported", { n: c.ok }) : t("admin.import.count.ready", { n: c.ok })}
                  </Chip>
                  {c.skipped > 0 && (
                    <Chip size="sm" variant="soft" color="warning">
                      {t("admin.import.count.skipped", { n: c.skipped })}
                    </Chip>
                  )}
                  {c.errors > 0 && (
                    <Chip size="sm" variant="soft" color="danger">
                      {t("admin.import.count.errors", { n: c.errors })}
                    </Chip>
                  )}
                </div>
              }
            />
            {r.warnings?.length ? (
              <Alert status="warning" class="mb-3">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>{t("admin.import.warnings")}</Alert.Title>
                  <Alert.Description>
                    <ul class="list-disc ps-4">
                      {(r.warning_items ? r.warning_items.map((w) => hubText(w, "text")) : r.warnings).map((w) => (
                        <li>{w}</li>
                      ))}
                    </ul>
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}
            {rows().length === 0 ? (
              <p class="py-6 text-center text-sm text-muted">{t("admin.import.nothing")}</p>
            ) : (
              <div class="overflow-x-auto">
                <table class="w-full text-start text-sm">
                  <thead class="text-xs uppercase tracking-wide text-muted">
                    <tr class="border-b border-separator">
                      <th class="py-2 pe-3 font-medium">{t("admin.import.col.type")}</th>
                      <th class="py-2 pe-3 font-medium">{t("admin.import.col.item")}</th>
                      <th class="py-2 pe-3 font-medium">{t("admin.import.col.status")}</th>
                      <th class="py-2 font-medium">{t("admin.import.col.details")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={rows()} by={(x) => x.key}>
                      {(x) => (
                        <tr class="border-b border-separator/60 last:border-0">
                          <td class="py-2 pe-3 text-muted">{kindLabel(x().kind)}</td>
                          <td class="py-2 pe-3 font-medium">
                            {x().status === "ok" && applied() && x().id ? (
                              <a class="text-accent underline-offset-2 hover:underline" href={itemHref(x().kind, x().id!)}>
                                {x().name}
                              </a>
                            ) : (
                              x().name
                            )}
                          </td>
                          <td class="py-2 pe-3">
                            <Chip size="sm" variant="soft" color={x().status === "ok" ? "success" : x().status === "skipped" ? "warning" : "danger"}>
                              {statusLabel(x().status, applied())}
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

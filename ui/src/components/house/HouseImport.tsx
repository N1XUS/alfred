// i18n: strict
// "Show me your house" prompt for when no plan exists: upload a floor plan (image / PDF / RoomPlan JSON / SVG) →
// POST /api/house/import → draft preview rendered with the same HouseScene → ask for one real length when the
// importer could not find a scale → Confirm saves it (PUT /api/house). "Describe it" goes to the Assistant page.
import { DropZone, isFileDropItem, type DropEvent } from "@rivetjs/cdk/drop-zone";
import { Button as PlainButton } from "@rivetjs/cdk/button";
import { FileTrigger } from "@rivetjs/cdk/file-trigger";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { NumberField } from "@rivetjs/ui/number-field";
import { Segment } from "@rivetjs/ui/segment";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { ArrowRight, Check, CircleAlert, FileUp, House, MessageSquareText, Radar, Ruler, TriangleAlert, X } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { importHouse, previewHouse, saveHouse, undoHouseReplace, type HousePreview, type ImportFormat } from "../../api/house.ts";
import { discoveredCount, refreshDiscovered } from "../../api/discovery.ts";
import { attempt, config, entityName, isAdmin, user } from "../../api/store.ts";
import { startDraft } from "../home/Composer.tsx";
import { navigate } from "../../router.ts";
import { FIELD_CLASS } from "../common.tsx";
import { HouseScene } from "./HouseScene.tsx";
import { roomLiveMap } from "./live.ts";
import { t } from "../../lib/i18n.ts";
import { hubDeep } from "../../lib/hubDeep.ts";

type Req = { format: ImportFormat; data: string; media_type?: string };

/** Plan files the importer reads: images, PDF, RoomPlan / Alfred JSON, SVG, magicplan XML. */
const ACCEPT = ["image/*", "application/pdf", ".pdf", ".json", ".svg", ".xml"];

function formatOf(file: File, text: string | null): ImportFormat {
  const name = file.name.toLowerCase();
  if (file.type.startsWith("image/svg") || name.endsWith(".svg")) return /data-entity|ha-floorplan/.test(text ?? "") ? "ha_svg" : "svg";
  if (file.type.startsWith("image/")) return "image";
  if (file.type === "application/pdf" || name.endsWith(".pdf")) return "pdf";
  if (name.endsWith(".xml") || name.endsWith(".mpz")) return "magicplan";
  if (text) {
    try {
      const j = JSON.parse(text) as Record<string, unknown>;
      if (Array.isArray(j.floors) && "north_deg" in j) return "json";
    } catch {
      /* not JSON: let the hub decide */
    }
  }
  return "roomplan";
}

function readFile(file: File, asDataUrl: boolean): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result ?? ""));
    r.onerror = () => reject(r.error ?? new Error(t("home.import.read_failed")));
    if (asDataUrl) r.readAsDataURL(file);
    else r.readAsText(file);
  });
}

/** Put back the plan the last replacement overwrote (toast action, "Edit house" menu). */
export async function undoReplace(): Promise<void> {
  if (await attempt(() => undoHouseReplace(), t("home.edit.undo_failed"))) toast.success(t("home.edit.undone"));
}

/** First-run home (no plan, maybe no devices yet): a welcome and three ways to start. */
export function FirstRun() {
  return <HousePrompt variant="welcome" />;
}

/** `replace`: inside the "Upload a new floor plan" dialog of an existing house (HouseEdit.tsx): a plain drop area,
 * and the preview says what happens to the stored plan and its devices; `onDone` runs after the save. */
export function HousePrompt(props: { variant?: "card" | "welcome" | "replace"; onDone?: () => void }) {
  const busy = signal(false);
  const error = signal("");
  const preview = signal<HousePreview | null>(null);
  const floor = signal<string | number | null>(null);
  const length = signal<number>(NaN);
  const saving = signal(false);
  let last: Req | null = null;
  const live = roomLiveMap(() => preview());

  const run = async (req: Req, known?: number) => {
    busy.set(true);
    error.set("");
    try {
      const p = await importHouse({ ...req, ...(known ? { known_length_m: known } : {}) });
      preview.set(p);
      floor.set(p.plan.floors[0]?.id ?? null);
    } catch (e) {
      error.set(errorMessage(e));
    } finally {
      busy.set(false);
    }
  };

  // FileTrigger clears its input before each pick, so the same file can be picked again after an error.
  const onFile = async (file: File | undefined) => {
    if (!file || busy()) return;
    const binary = file.type.startsWith("image/") && !file.type.includes("svg") ? true : file.type === "application/pdf" || file.name.toLowerCase().endsWith(".pdf");
    try {
      const raw = await readFile(file, binary);
      const req: Req = binary
        ? { format: formatOf(file, null), data: raw.slice(raw.indexOf(",") + 1), media_type: file.type || "application/pdf" }
        : { format: formatOf(file, raw), data: raw, media_type: file.type || undefined };
      last = req;
      await run(req);
    } catch (e) {
      error.set(errorMessage(e));
    }
  };

  const applyScale = async () => {
    const p = preview();
    const len = length();
    if (!p || !Number.isFinite(len) || len <= 0) return;
    if (last) return run(last, len);
    // no original upload to re-import: scale the draft (px → m)
    busy.set(true);
    try {
      preview.set(await previewHouse(p.plan, p.needs_scale ? len / p.needs_scale.px : 1));
    } catch (e) {
      error.set(errorMessage(e));
    } finally {
      busy.set(false);
    }
  };

  const confirm = async () => {
    const p = preview();
    if (!p) return;
    await attempt(
      async () => {
        const carried = await saveHouse(p.plan);
        const desc = t("home.import.saved_desc", { floors: p.plan.floors.length, rooms: p.derived?.rooms.length ?? 0 });
        if (p.replaces) {
          const key: string = toast.success(t("home.edit.replaced"), {
            description: carried.unplaced.length ? `${desc}. ${t("home.edit.replaced_unplaced", { n: carried.unplaced.length })}` : desc,
            timeout: 12_000,
            actionProps: {
              children: t("home.edit.undo"),
              onPress: () => {
                toast.close(key);
                void undoReplace();
              },
            },
          });
        } else {
          toast.success(t("home.import.saved"), { description: desc });
        }
        preview.set(null);
        props.onDone?.();
      },
      t("home.import.save_failed"),
      undefined,
      saving,
    );
  };

  const errors = computed(() => preview()?.issues.filter((i) => i.level === "error") ?? []);

  const onDrop = async (e: DropEvent) => {
    const item = e.items.find(isFileDropItem);
    if (item) await onFile(await item.getFile());
  };
  const errorLine = () => (
    <Show when={!!error()}>
      <p class="relative mt-3 flex items-center gap-2 text-sm text-danger" role="alert">
        <Icon icon={CircleAlert} size={16} />
        {error()}
      </p>
    </Show>
  );
  const firstName = computed(() => (user()?.name || "").trim().split(/\s+/)[0] || "");
  const place = computed(() => config()?.location_name || "");
  clientEffect(() => {
    if (props.variant === "welcome" && isAdmin()) void refreshDiscovered().catch(() => {});
  });

  return (
    <div class="flex flex-col gap-4">
      {props.variant === "welcome" ? (
        <section class="firstrun" aria-labelledby="firstrun-title">
          <span class="firstrun__mark" aria-hidden="true">
            <Icon icon={House} size={26} />
          </span>
          <h1 id="firstrun-title" class="firstrun__title">
            {firstName() ? t("home.import.welcome_named", { name: firstName() }) : t("home.welcome.title")}
          </h1>
          <p class="firstrun__lead">{place() ? t("home.import.lead_named", { place: place() }) : t("home.import.lead")}</p>
          <div class="firstrun__tiles">
            <button type="button" class="firstrun__tile" onClick={() => startDraft(t("home.import.draft_start"))}>
              <span class="firstrun__icon" data-tone="accent">
                <Icon icon={MessageSquareText} size={18} />
              </span>
              <span class="firstrun__tile-title">{t("home.import.tell_title")}</span>
              <span class="firstrun__tile-text">{t("home.import.tell_text")}</span>
            </button>
            {/* Drop a plan on the tile, or press it to pick one. */}
            <DropZone class="firstrun__drop" isDisabled={busy()} onDrop={(e) => void onDrop(e)} aria-label={t("home.import.drop_hint")}>
              <FileTrigger acceptedFileTypes={ACCEPT} onSelect={(files) => void onFile(files?.[0] ?? undefined)}>
                <PlainButton class="firstrun__tile cursor-pointer data-[disabled]:opacity-70" isDisabled={busy()}>
                  <span class="firstrun__icon">{busy() ? <Spinner size="sm" /> : <Icon icon={FileUp} size={18} />}</span>
                  <span class="firstrun__tile-title">{busy() ? t("home.import.reading") : t("home.import.upload")}</span>
                  <span class="firstrun__tile-text">{t("home.import.upload_text")}</span>
                </PlainButton>
              </FileTrigger>
            </DropZone>
            <button type="button" class="firstrun__tile" onClick={() => navigate("/integrations")}>
              <span class="firstrun__icon" data-tone={discoveredCount() > 0 ? "live" : undefined}>
                <Icon icon={Radar} size={18} />
              </span>
              <span class="firstrun__tile-title">{discoveredCount() > 0 ? t("home.import.found_nearby", { n: discoveredCount() }) : t("home.import.add_devices")}</span>
              <span class="firstrun__tile-text">{discoveredCount() > 0 ? t("home.import.found_text") : t("home.import.devices_text")}</span>
            </button>
          </div>
          {errorLine()}
        </section>
      ) : props.variant === "replace" ? (
        <Show when={!preview()}>
          <DropZone
            class="flex flex-col items-center gap-3 rounded-2xl border border-dashed border-separator p-6 text-center transition-colors data-[drop-target]:border-accent data-[drop-target]:bg-accent-soft/40"
            isDisabled={busy()}
            onDrop={(e) => void onDrop(e)}
            aria-label={t("home.import.drop_hint")}
          >
            <span class="flex size-11 items-center justify-center rounded-2xl bg-accent/10 text-accent">
              <Icon icon={FileUp} size={22} />
            </span>
            <p class="max-w-sm text-sm text-muted">{t("home.edit.upload_text")}</p>
            <FileTrigger acceptedFileTypes={ACCEPT} onSelect={(files) => void onFile(files?.[0] ?? undefined)}>
              <Button size="sm" isPending={busy()}>
                {busy() ? null : <Icon icon={FileUp} size={16} />}
                {busy() ? t("home.import.reading") : t("home.import.upload_plan")}
              </Button>
            </FileTrigger>
            <p class="text-xs text-muted">{t("home.import.drop_hint")}</p>
            {errorLine()}
          </DropZone>
        </Show>
      ) : (
      <DropZone
        class="relative overflow-hidden rounded-3xl border border-separator bg-surface p-5 shadow-sm transition-colors data-[drop-target]:border-accent data-[drop-target]:bg-accent-soft/40 sm:p-6"
        isDisabled={busy()}
        onDrop={(e) => void onDrop(e)}
        aria-label={t("home.import.drop_hint")}
      >
        <div class="pointer-events-none absolute -end-16 -top-20 size-64 rounded-full bg-[radial-gradient(closest-side,rgb(249_115_22/0.18),transparent)]" />
        <div class="pointer-events-none absolute -bottom-24 -start-10 size-64 rounded-full bg-[radial-gradient(closest-side,rgb(56_189_248/0.16),transparent)]" />
        <div class="relative flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
          <div class="flex items-start gap-3">
            <span class="flex size-11 shrink-0 items-center justify-center rounded-2xl bg-accent/10 text-accent">
              <Icon icon={House} size={22} />
            </span>
            <div>
              <h3 class="text-lg font-semibold tracking-tight text-foreground">{t("home.import.show_title")}</h3>
              <p class="text-sm text-muted">{t("home.import.show_text")}</p>
            </div>
          </div>
          <div class="flex shrink-0 flex-wrap items-center gap-2">
            <FileTrigger acceptedFileTypes={ACCEPT} onSelect={(files) => void onFile(files?.[0] ?? undefined)}>
              <Button variant="primary" size="sm" class="rounded-full" isPending={busy()}>
                {busy() ? null : <Icon icon={FileUp} size={16} />}
                {t("home.import.upload_plan")}
              </Button>
            </FileTrigger>
            <Button variant="secondary" size="sm" class="rounded-full" onPress={() => navigate("/assistant")}>
              <Icon icon={MessageSquareText} size={16} />
              {t("home.import.describe")}
            </Button>
          </div>
        </div>
        <p class="relative mt-3 text-xs text-muted">{t("home.import.drop_hint")}</p>
        {errorLine()}
      </DropZone>
      )}

      {() => {
        const p = preview();
        if (!p) return null;
        return (
          <div class="flex flex-col gap-4 rounded-3xl border border-separator bg-surface p-4 shadow-sm sm:p-6">
            <div class="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h3 class="text-base font-semibold text-foreground">{t("home.import.draft_title")}</h3>
                <p class="text-sm text-muted">
                  {t("home.import.draft_stats", { floors: p.plan.floors.length, rooms: p.derived?.rooms.length ?? 0, area: Math.round(p.derived?.totals.area_m2 ?? 0) })}
                </p>
              </div>
              {p.plan.floors.length > 1 && (
                <Segment aria-label={t("home.house.floor")} size="sm" selectedKey={floor}>
                  {p.plan.floors.map((f) => (
                    <Segment.Item id={f.id}>{f.name}</Segment.Item>
                  ))}
                </Segment>
              )}
            </div>
            {p.derived && <HouseScene data={p} floorId={String(floor() ?? p.plan.floors[0]?.id ?? "")} mode="iso" live={live()} class="mx-auto max-w-3xl" />}
            {p.needs_scale && (
              <div class="flex flex-wrap items-end gap-3 rounded-2xl border border-warning/30 bg-warning/10 p-3">
                <Icon icon={Ruler} size={18} class="mb-2 text-warning" />
                <NumberField
                  class={`${FIELD_CLASS.numberField} w-44`}
                  aria-label={t("home.import.length_aria", { what: p.needs_scale.description })}
                  minValue={0.1}
                  step={0.05}
                  formatOptions={{ maximumFractionDigits: 2 }}
                  onChange={(v: number) => length.set(v)}
                >
                  <span class="mb-1 block text-sm text-foreground">{t("home.import.length_q", { what: p.needs_scale.description })}</span>
                  <NumberField.Group>
                    <NumberField.Input class="w-full min-w-0 tabular-nums" />
                  </NumberField.Group>
                </NumberField>
                <Button size="sm" isDisabled={busy() || !(length() > 0)} onPress={() => void applyScale()}>
                  {t("home.import.apply_scale")}
                </Button>
              </div>
            )}
            {p.replaces && (
              <Alert status="warning">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>{t("home.edit.replace_title")}</Alert.Title>
                  <Alert.Description>
                    {t("home.edit.replace_kept", { n: p.replaces.kept.length })}
                    {p.replaces.unplaced.length > 0 && ` ${t("home.edit.replace_unplaced", { names: p.replaces.unplaced.map((e) => entityName(e)).join(", ") })}`}
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            )}
            {p.notes && <p class="text-sm text-muted">{hubDeep(p, "notes")}</p>}
            {p.issues.length > 0 && (
              <ul class="flex flex-col gap-1 text-sm">
                <For each={p.issues} by={(i) => i.message}>
                  {(i) => (
                    <li class={["flex items-start gap-2", i().level === "error" ? "text-danger" : "text-warning"]}>
                      <Icon icon={TriangleAlert} size={15} class="mt-0.5 shrink-0" />
                      {hubDeep(i(), "message")}
                    </li>
                  )}
                </For>
              </ul>
            )}
            {Object.keys(p.areas).length > 0 && (
              <div class="flex flex-wrap gap-1.5">
                {Object.entries(p.areas).map(([roomId, a]) => (
                  <Chip>
                    <span class="text-muted">{p.derived?.rooms.find((r) => r.id === roomId)?.name ?? roomId}</span>
                    <Icon icon={ArrowRight} size={11} class="text-muted rtl:-scale-x-100" />
                    <span class="font-medium text-foreground">{a.name}</span>
                    {a.created && (
                      <Chip size="sm" variant="soft" color="accent">
                        {t("home.import.new")}
                      </Chip>
                    )}
                  </Chip>
                ))}
              </div>
            )}
            <div class="flex flex-wrap items-center justify-end gap-2">
              {!isAdmin() && <span class="me-auto text-xs text-muted">{t("home.import.admin_only")}</span>}
              <Button variant="tertiary" size="sm" onPress={() => preview.set(null)}>
                <Icon icon={X} size={16} />
                {t("home.import.discard")}
              </Button>
              <Button size="sm" isDisabled={saving() || !isAdmin() || errors().length > 0 || (!!p.needs_scale && !(length() > 0))} onPress={() => void confirm()}>
                {saving() ? <Spinner size="sm" /> : <Icon icon={Check} size={16} />}
                {p.replaces ? t("home.edit.replace_confirm") : t("home.import.confirm")}
              </Button>
            </div>
          </div>
        );
      }}
    </div>
  );
}

// "Show me your house" prompt for when no plan exists: upload a floor plan (image / PDF / RoomPlan JSON / SVG) →
// POST /api/house/import → draft preview rendered with the same HouseScene → ask for one real length when the
// importer could not find a scale → Confirm saves it (PUT /api/house). "Describe it" goes to the Assistant page.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { NumberField } from "@rivetjs/ui/number-field";
import { Segment } from "@rivetjs/ui/segment";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { ArrowRight, Check, CircleAlert, FileUp, House, MessageSquareText, Radar, Ruler, TriangleAlert, X } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { importHouse, previewHouse, saveHouse, type HousePreview, type ImportFormat } from "../../api/house.ts";
import { discoveredCount, refreshDiscovered } from "../../api/discovery.ts";
import { config, isAdmin, user } from "../../api/store.ts";
import { startDraft } from "../home/Composer.tsx";
import { navigate } from "../../router.ts";
import { FIELD_CLASS } from "../common.tsx";
import { HouseScene } from "./HouseScene.tsx";
import { roomLiveMap } from "./live.ts";

type Req = { format: ImportFormat; data: string; media_type?: string };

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
    r.onerror = () => reject(r.error ?? new Error("Could not read the file"));
    if (asDataUrl) r.readAsDataURL(file);
    else r.readAsText(file);
  });
}

/** First-run home (no plan, maybe no devices yet): a welcome and three ways to start. */
export function FirstRun() {
  return <HousePrompt variant="welcome" />;
}

export function HousePrompt(props: { variant?: "card" | "welcome" }) {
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

  const onFile = async (input: HTMLInputElement) => {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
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
    saving.set(true);
    try {
      await saveHouse(p.plan);
      toast.success("House saved", { description: `${p.plan.floors.length} floor(s), ${p.derived?.rooms.length ?? 0} rooms` });
      preview.set(null);
    } catch (e) {
      toast.danger("Could not save the house", { description: errorMessage(e) });
    } finally {
      saving.set(false);
    }
  };

  const errors = computed(() => preview()?.issues.filter((i) => i.level === "error") ?? []);

  const fileInput = (cls: string, body: () => unknown) => (
    <label class={[cls, busy() ? "pointer-events-none opacity-70" : ""]}>
      <input type="file" accept="image/*,application/pdf,.pdf,.json,.svg,.xml" class="sr-only" aria-label="Upload a floor plan" onChange={(e) => void onFile(e.currentTarget)} />
      {body() as never}
    </label>
  );
  const errorLine = () => (
    <Show when={!!error()}>
      <p class="relative mt-3 flex items-center gap-2 text-sm text-danger" role="alert">
        <Icon icon={CircleAlert} size={16} />
        {error()}
      </p>
    </Show>
  );
  const firstName = computed(() => (user()?.name || "").trim().split(/\s+/)[0] || "");
  const place = computed(() => config()?.location_name || "your home");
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
            {firstName() ? `Welcome home, ${firstName()}` : "Welcome home"}
          </h1>
          <p class="firstrun__lead">Alfred is ready. Tell it about {place()} and it will draw the house, set up the heating and connect your devices.</p>
          <div class="firstrun__tiles">
            <button type="button" class="firstrun__tile" onClick={() => startDraft("My home has ")}>
              <span class="firstrun__icon" data-tone="accent">
                <Icon icon={MessageSquareText} size={18} />
              </span>
              <span class="firstrun__tile-title">Tell Alfred about your home</span>
              <span class="firstrun__tile-text">Floors, rooms and what heats them. Alfred sketches the plan for you.</span>
            </button>
            {fileInput("firstrun__tile cursor-pointer", () => (
              <>
                <span class="firstrun__icon">{busy() ? <Spinner size="sm" /> : <Icon icon={FileUp} size={18} />}</span>
                <span class="firstrun__tile-title">{busy() ? "Reading your plan…" : "Upload a floor plan"}</span>
                <span class="firstrun__tile-text">A photo of a sketch, a PDF or a RoomPlan scan works.</span>
              </>
            ))}
            <button type="button" class="firstrun__tile" onClick={() => navigate("/integrations")}>
              <span class="firstrun__icon" data-tone={discoveredCount() > 0 ? "live" : undefined}>
                <Icon icon={Radar} size={18} />
              </span>
              <span class="firstrun__tile-title">{discoveredCount() > 0 ? `${discoveredCount()} device${discoveredCount() === 1 ? "" : "s"} found nearby` : "Add your devices"}</span>
              <span class="firstrun__tile-text">{discoveredCount() > 0 ? "Alfred spotted them on your network. Nothing is added without you." : "Lights, plugs, thermostats, Zigbee and Matter."}</span>
            </button>
          </div>
          {errorLine()}
        </section>
      ) : (
      <div class="relative overflow-hidden rounded-3xl border border-separator bg-surface p-5 shadow-sm sm:p-6">
        <div class="pointer-events-none absolute -right-16 -top-20 size-64 rounded-full bg-[radial-gradient(closest-side,rgb(249_115_22/0.18),transparent)]" />
        <div class="pointer-events-none absolute -bottom-24 -left-10 size-64 rounded-full bg-[radial-gradient(closest-side,rgb(56_189_248/0.16),transparent)]" />
        <div class="relative flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
          <div class="flex items-start gap-3">
            <span class="flex size-11 shrink-0 items-center justify-center rounded-2xl bg-accent/10 text-accent">
              <Icon icon={House} size={22} />
            </span>
            <div>
              <h3 class="text-lg font-semibold tracking-tight text-foreground">Show me your house</h3>
              <p class="text-sm text-muted">Upload a floor plan or describe it to Alfred. Rooms, walls and windows make the heating smarter.</p>
            </div>
          </div>
          <div class="flex shrink-0 flex-wrap items-center gap-2">
            {fileInput(
              "inline-flex h-9 cursor-pointer items-center gap-2 rounded-full bg-accent px-4 text-sm font-medium text-accent-foreground shadow-sm transition-transform focus-within:ring-2 focus-within:ring-focus active:scale-[0.97]",
              () => (
                <>
                  {busy() ? <Spinner size="sm" /> : <Icon icon={FileUp} size={16} />}
                  Upload plan
                </>
              ),
            )}
            <Button variant="secondary" size="sm" class="rounded-full" onPress={() => navigate("/assistant")}>
              <Icon icon={MessageSquareText} size={16} />
              Describe it
            </Button>
          </div>
        </div>
        {errorLine()}
      </div>
      )}

      {() => {
        const p = preview();
        if (!p) return null;
        return (
          <div class="flex flex-col gap-4 rounded-3xl border border-separator bg-surface p-4 shadow-sm sm:p-6">
            <div class="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h3 class="text-base font-semibold text-foreground">Draft from your plan</h3>
                <p class="text-sm text-muted">
                  {p.plan.floors.length} floor{p.plan.floors.length === 1 ? "" : "s"} · {p.derived?.rooms.length ?? 0} rooms · {Math.round(p.derived?.totals.area_m2 ?? 0)} m²
                </p>
              </div>
              {p.plan.floors.length > 1 && (
                <Segment aria-label="Floor" size="sm" selectedKey={floor}>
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
                  aria-label={`Length of ${p.needs_scale.description} in metres`}
                  minValue={0.1}
                  step={0.05}
                  formatOptions={{ maximumFractionDigits: 2 }}
                  onChange={(v: number) => length.set(v)}
                >
                  <span class="mb-1 block text-sm text-foreground">How long is {p.needs_scale.description}? (m)</span>
                  <NumberField.Group>
                    <NumberField.Input class="w-full min-w-0 tabular-nums" />
                  </NumberField.Group>
                </NumberField>
                <Button size="sm" isDisabled={busy() || !(length() > 0)} onPress={() => void applyScale()}>
                  Apply scale
                </Button>
              </div>
            )}
            {p.notes && <p class="text-sm text-muted">{p.notes}</p>}
            {p.issues.length > 0 && (
              <ul class="flex flex-col gap-1 text-sm">
                <For each={p.issues} by={(i) => i.message}>
                  {(i) => (
                    <li class={["flex items-start gap-2", i().level === "error" ? "text-danger" : "text-warning"]}>
                      <Icon icon={TriangleAlert} size={15} class="mt-0.5 shrink-0" />
                      {i().message}
                    </li>
                  )}
                </For>
              </ul>
            )}
            {Object.keys(p.areas).length > 0 && (
              <div class="flex flex-wrap gap-1.5">
                {Object.entries(p.areas).map(([roomId, a]) => (
                  <span class="inline-flex items-center gap-1 rounded-full border border-separator bg-surface-secondary/60 px-2.5 py-1 text-xs">
                    <span class="text-muted">{p.derived?.rooms.find((r) => r.id === roomId)?.name ?? roomId}</span>
                    <Icon icon={ArrowRight} size={11} class="text-muted" />
                    <span class="font-medium text-foreground">{a.name}</span>
                    {a.created && <span class="rounded-full bg-accent/15 px-1.5 text-[10px] font-semibold text-accent">new</span>}
                  </span>
                ))}
              </div>
            )}
            <div class="flex flex-wrap items-center justify-end gap-2">
              {!isAdmin() && <span class="mr-auto text-xs text-muted">Only an administrator can save the house.</span>}
              <Button variant="tertiary" size="sm" onPress={() => preview.set(null)}>
                <Icon icon={X} size={16} />
                Discard
              </Button>
              <Button size="sm" isDisabled={saving() || !isAdmin() || errors().length > 0 || (!!p.needs_scale && !(length() > 0))} onPress={() => void confirm()}>
                {saving() ? <Spinner size="sm" /> : <Icon icon={Check} size={16} />}
                Confirm
              </Button>
            </div>
          </div>
        );
      }}
    </div>
  );
}

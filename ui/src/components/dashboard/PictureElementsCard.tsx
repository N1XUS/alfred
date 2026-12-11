// i18n: strict
// picture-elements card (HA shape; docs/dashboard-cards.md): a background picture (hub path / admin-set http(s) URL,
// a camera snapshot through the hub's signed proxy, or an image entity) with state badges / icons / labels, icons
// that run an action and small pictures placed by `style.left` / `style.top` (%). Plus the card editor's
// background + element list and a position editor (drag a marker, or focus it and use the arrow keys).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { For, ref, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { TextField } from "@rivetjs/ui/textfield";
import { Circle, ImageOff, Plus, Trash2 } from "lucide";
import { cameraLive, hubUrl, pictureUrl } from "../../api/camera.ts";
import { entityName, registryById } from "../../api/store.ts";
import type { DashboardCard, State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { formatState, isActive } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { entityIcon, namedIcon } from "../../lib/icons.ts";
import { CameraSnapshot } from "../../widgets/camera/Snapshot.tsx";
import { FIELD } from "../common.tsx";
import { NumInput } from "../DateTimeInputs.tsx";
import { EntityField } from "../EntityField.tsx";
import { Pick } from "../Pick.tsx";
import { shownIds } from "./EntityChip.tsx";
import { runTap } from "./HaCards.tsx";
import {
  elementPosition,
  moveElement,
  PICTURE_ELEMENT_TYPES,
  pictureElements,
  safeImageUrl,
  tapAction,
  type PictureElement,
  type PictureElementType,
  type TapAction,
} from "./haCards.ts";

/** Picture URL of an entity (`entity_picture`: image entities, cameras), relative to the UI. */
function entityPicture(st: State | undefined): string | null {
  const p = st?.attributes.entity_picture;
  return typeof p === "string" && p ? hubUrl(p) : null;
}

/** Plain CSS values an element may carry besides its position (no `url(…)`, no declarations). */
const STYLE_KEYS = ["width", "height", "color", "opacity", "font-size"];
function extraStyle(style: unknown): Record<string, string> {
  const out: Record<string, string> = {};
  if (!style || typeof style !== "object") return out;
  for (const k of STYLE_KEYS) {
    const v = (style as Record<string, unknown>)[k];
    if ((typeof v === "string" || typeof v === "number") && /^[#\w\s.%,()-]{1,40}$/.test(String(v)) && !/url\s*\(/i.test(String(v))) out[k] = String(v);
  }
  return out;
}

/** The card's background: camera snapshot, image entity picture or image URL; a placeholder when there is none. */
function Background(props: { card: DashboardCard }) {
  // Strings, so the picture is rebuilt only when it changes (the editor updates the card on every move).
  const camera = computed(() => (typeof props.card.camera_image === "string" ? props.card.camera_image : ""));
  const imageEntity = computed(() => (typeof props.card.image_entity === "string" ? props.card.image_entity : ""));
  const src = computed(() => (imageEntity() ? entityPicture(entity(imageEntity())()) : safeImageUrl(props.card.image)));
  return (
    <>
      {() =>
        camera() ? (
          <div class="relative aspect-video w-full bg-neutral-900">
            <CameraSnapshot entityId={camera()} interval={10} />
          </div>
        ) : src() ? (
          <img src={src()!} alt="" referrerPolicy="no-referrer" class="block h-auto w-full select-none" draggable={false} />
        ) : (
          <div class="flex aspect-video w-full flex-col items-center justify-center gap-1 bg-surface-secondary text-sm text-muted">
            <Icon icon={ImageOff} size={22} />
            {t("dashboards.ha_card.picture_none")}
          </div>
        )
      }
    </>
  );
}

function defaultTap(el: PictureElement): TapAction {
  return el.type === "icon" || el.type === "image" ? (el.entity ? { action: "more-info" } : { action: "none" }) : { action: "more-info" };
}

/** What one element shows (no positioning). */
function ElementBody(props: { el: PictureElement }) {
  const st = () => (props.el.entity ? entity(props.el.entity)() : undefined);
  const el = () => props.el;
  return (
    <>
      {() => {
        const e = el();
        if (e.type === "state-badge")
          return (
            <span class="flex h-11 min-w-11 items-center justify-center whitespace-nowrap rounded-full border-2 border-accent bg-surface/90 px-2 text-xs font-semibold tabular-nums shadow-md backdrop-blur">
              {formatState(st())}
            </span>
          );
        if (e.type === "state-icon")
          return (
            <span class="flex size-9 items-center justify-center rounded-full bg-surface/80 shadow-md backdrop-blur">
              <Icon icon={entityIcon(e.entity!, st(), registryById().get(e.entity!)?.icon)} size={20} class={isActive(st()) ? "text-accent" : "text-muted"} />
            </span>
          );
        if (e.type === "state-label")
          return (
            <span class="whitespace-nowrap rounded-lg bg-surface/85 px-2 py-0.5 text-sm font-medium tabular-nums shadow-md backdrop-blur">
              {`${typeof e.prefix === "string" ? e.prefix : ""}${formatState(st())}${typeof e.suffix === "string" ? e.suffix : ""}`}
            </span>
          );
        if (e.type === "icon")
          return (
            <span class="flex size-9 items-center justify-center rounded-full bg-surface/80 shadow-md backdrop-blur">
              <Icon icon={namedIcon(e.icon) ?? Circle} size={20} />
            </span>
          );
        const cam = typeof e.camera_image === "string" ? entity(e.camera_image)() : undefined;
        const src = cam ? (cameraLive(cam) ? (pictureUrl(cam, 1) ?? null) : null) : e.image ? safeImageUrl(e.image) : entityPicture(st());
        return src ? (
          <img src={src} alt="" referrerPolicy="no-referrer" class="block w-full rounded-md shadow-md" draggable={false} />
        ) : (
          <span class="flex size-9 items-center justify-center rounded-md bg-surface/80 text-muted shadow-md">
            <Icon icon={ImageOff} size={18} />
          </span>
        );
      }}
    </>
  );
}

function elementLabel(el: PictureElement, st: State | undefined): string {
  if (typeof el.title === "string" && el.title) return el.title;
  if (el.entity) return t("dashboards.chip.aria", { name: entityName(el.entity, st), state: formatState(st) });
  return t(`dashboards.ha_card.element.${el.type}`);
}

/** One placed element; a button when its tap does something. */
function PlacedElement(props: { el: PictureElement }) {
  const pos = () => elementPosition(props.el);
  const action = () => tapAction(props.el.tap_action, defaultTap(props.el));
  const style = () => ({
    ...extraStyle(props.el.style),
    left: `${pos().left}%`,
    top: `${pos().top}%`,
    transform: "translate(-50%, -50%)",
  });
  return (
    <>
      {() =>
        action().action === "none" ? (
          <span class="absolute" style={style()} title={elementLabel(props.el, props.el.entity ? entity(props.el.entity)() : undefined)}>
            <ElementBody el={props.el} />
          </span>
        ) : (
          <button
            type="button"
            class="absolute rounded-full outline-none focus-visible:ring-2 focus-visible:ring-focus"
            style={style()}
            aria-label={elementLabel(props.el, props.el.entity ? entity(props.el.entity)() : undefined)}
            onClick={() => runTap(action(), props.el.entity)}
          >
            <ElementBody el={props.el} />
          </button>
        )
      }
    </>
  );
}

export function PictureElementsCard(props: { card: DashboardCard }) {
  const elements = computed(() => {
    const all = pictureElements(props.card.elements);
    const allowed = new Set(shownIds(all.flatMap((e) => (e.entity ? [e.entity] : []))));
    return all.filter((e) => !e.entity || allowed.has(e.entity));
  });
  return (
    <div class="col-span-full overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
      {props.card.title && <h3 class="px-4 pb-2 pt-3 font-semibold">{props.card.title}</h3>}
      <div class="relative">
        <Background card={props.card} />
        {elements().map((el) => (
          <PlacedElement el={el} />
        ))}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- editor

type Source = "image" | "camera_image" | "image_entity";

const elementTypeItems = () => PICTURE_ELEMENT_TYPES.map((value) => ({ value, label: t(`dashboards.ha_card.element.${value}`) }));

/** Background + elements editor for the card modal: edits `card` in place (other fields ride along). */
export function PictureElementsEditor(props: { card: Signal<DashboardCard> }) {
  const initial = untrack(props.card);
  const source = signal<string>(typeof initial.camera_image === "string" ? "camera_image" : typeof initial.image_entity === "string" ? "image_entity" : "image");
  const selected = signal(-1);
  const box = ref<HTMLDivElement>();
  const list = (): PictureElement[] => (Array.isArray(props.card().elements) ? (props.card().elements as PictureElement[]) : []);
  const setList = (els: PictureElement[]) => props.card.set({ ...props.card(), elements: els });
  const update = (i: number, p: Partial<PictureElement>) => setList(list().map((e, j) => (j === i ? { ...e, ...p } : e)));
  const move = (i: number, left: number, top: number) => setList(list().map((e, j) => (j === i ? moveElement(e, left, top) : e)));
  const setSource = (s: string) => {
    source.set(s);
    const c = { ...props.card() } as Record<string, unknown>;
    for (const k of ["image", "camera_image", "image_entity"] as Source[]) if (k !== s) delete c[k];
    props.card.set(c as DashboardCard);
  };
  const patch = (k: Source, v: string) => {
    const c = { ...props.card() } as Record<string, unknown>;
    if (v.trim()) c[k] = v.trim();
    else delete c[k];
    props.card.set(c as DashboardCard);
  };
  const indexes = computed(() => list().map((_, i) => i));

  /** Pointer drag on a marker: position from the pointer, in % of the preview. */
  const drag = (i: number, e: PointerEvent) => {
    const el = box();
    if (!el) return;
    e.preventDefault();
    selected.set(i);
    const target = e.currentTarget as HTMLElement;
    target.setPointerCapture(e.pointerId);
    const at = (ev: PointerEvent) => {
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) return;
      move(i, ((ev.clientX - r.left) / r.width) * 100, ((ev.clientY - r.top) / r.height) * 100);
    };
    const up = () => {
      target.removeEventListener("pointermove", at);
      target.removeEventListener("pointerup", up);
      target.removeEventListener("pointercancel", up);
    };
    target.addEventListener("pointermove", at);
    target.addEventListener("pointerup", up);
    target.addEventListener("pointercancel", up);
  };
  const nudge = (i: number, e: KeyboardEvent) => {
    const step = e.shiftKey ? 10 : 1;
    const d = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] }[e.key];
    if (!d) return;
    e.preventDefault();
    const p = elementPosition(list()[i] ?? {});
    move(i, p.left + d[0], p.top + d[1]);
  };

  return (
    <div class="flex flex-col gap-4">
      <Pick
        variant={FIELD}
        label={t("dashboards.ha_card.picture_source")}
        items={[
          { value: "image", label: t("dashboards.ha_card.picture_source_url") },
          { value: "camera_image", label: t("dashboards.ha_card.picture_source_camera") },
          { value: "image_entity", label: t("dashboards.ha_card.picture_source_entity") },
        ]}
        value={source()}
        onChange={setSource}
      />
      {() =>
        source() === "image" ? (
          <TextField
            variant={FIELD}
            label={t("dashboards.ha_card.picture_url")}
            placeholder="/api/image_proxy/image.floor_plan"
            defaultValue={untrack(() => String(props.card().image ?? ""))}
            onChange={(v: string) => patch("image", v)}
            description={t("dashboards.ha_card.picture_url_hint")}
          />
        ) : (
          <EntityField
            domains={[source() === "camera_image" ? "camera" : "image"]}
            placeholder={t("dashboards.card_modal.search_placeholder", { example: source() === "camera_image" ? "camera.front_door" : "image.floor_plan" })}
            value={() => String(props.card()[source()] ?? "")}
            onChange={(v) => patch(source() as Source, typeof v === "string" ? v : "")}
          />
        )
      }
      <div class="flex flex-col gap-1">
        <span class="text-sm font-medium">{t("dashboards.ha_card.positions")}</span>
        <p class="text-xs text-muted">{t("dashboards.ha_card.positions_hint")}</p>
        <div ref={box} class="relative mt-1 touch-none overflow-hidden rounded-xl border border-separator">
          <Background card={props.card()} />
          <For each={indexes()} by={(i) => i}>
            {(i) => {
              const pos = () => elementPosition(list()[i()] ?? {});
              return (
                <button
                  type="button"
                  class={[
                    "absolute flex size-7 -translate-x-1/2 -translate-y-1/2 cursor-grab items-center justify-center rounded-full border-2 text-xs font-semibold shadow-md outline-none focus-visible:ring-2 focus-visible:ring-focus active:cursor-grabbing",
                    selected() === i() ? "border-accent bg-accent text-accent-foreground" : "border-white bg-neutral-900/70 text-white",
                  ]}
                  style={{ left: `${pos().left}%`, top: `${pos().top}%` }}
                  aria-label={t("dashboards.ha_card.marker_aria", { n: i() + 1, left: pos().left, top: pos().top })}
                  onPointerDown={(e) => drag(i(), e)}
                  onKeyDown={(e) => nudge(i(), e)}
                  onFocus={() => selected.set(i())}
                >
                  {i() + 1}
                </button>
              );
            }}
          </For>
        </div>
      </div>
      <div class="flex flex-col gap-3">
        <For each={indexes()} by={(i) => i}>
          {(i) => <ElementRow index={i()} el={() => list()[i()] ?? { type: "state-badge" }} selected={selected() === i()} update={update} move={move} remove={() => setList(list().filter((_, j) => j !== i()))} />}
        </For>
        <Button
          variant="secondary"
          size="sm"
          class="self-start"
          onPress={() => {
            setList([...list(), { type: "state-label", entity: "", style: { left: "50%", top: "50%" } }]);
            selected.set(list().length - 1);
          }}
        >
          <Icon icon={Plus} size={14} />
          {t("dashboards.ha_card.add_element")}
        </Button>
      </div>
    </div>
  );
}

function ElementRow(props: {
  index: number;
  el: () => PictureElement;
  selected: boolean;
  update: (i: number, p: Partial<PictureElement>) => void;
  move: (i: number, left: number, top: number) => void;
  remove: () => void;
}) {
  const type = () => props.el().type;
  const service = () => {
    const a = props.el().tap_action as Record<string, unknown> | undefined;
    return a && (a.action === "perform-action" || a.action === "call-service") ? String(a.perform_action ?? a.service ?? "") : "";
  };
  const setService = (v: string) => {
    const s = v.trim();
    if (!s) return props.update(props.index, { tap_action: undefined });
    const prev = props.el().tap_action && typeof props.el().tap_action === "object" ? (props.el().tap_action as Record<string, unknown>) : {};
    const next: Record<string, unknown> = { ...prev, action: "perform-action", perform_action: s };
    delete next.service;
    props.update(props.index, { tap_action: next });
  };
  return (
    <fieldset class={["flex flex-col gap-3 rounded-xl border p-3", props.selected ? "border-accent" : "border-separator"]}>
      <legend class="px-1 text-xs font-medium text-muted">{t("dashboards.ha_card.element_n", { n: props.index + 1 })}</legend>
      <div class="flex items-end gap-2">
        <div class="min-w-0 flex-1">
          <Pick
            variant={FIELD}
            label={t("dashboards.ha_card.element_type")}
            items={elementTypeItems()}
            value={type()}
            onChange={(v) => props.update(props.index, { type: v as PictureElementType })}
          />
        </div>
        <Button isIconOnly variant="ghost" size="sm" aria-label={t("dashboards.ha_card.remove_element", { n: props.index + 1 })} onPress={() => props.remove()}>
          <Icon icon={Trash2} size={16} />
        </Button>
      </div>
      <Show when={type() !== "icon"}>
        <EntityField
          placeholder={t("dashboards.card_modal.search_placeholder", { example: "sensor.living_temperature" })}
          value={() => props.el().entity ?? ""}
          onChange={(v) => props.update(props.index, { entity: typeof v === "string" ? v : "" })}
        />
      </Show>
      <Show when={type() === "icon"}>
        <TextField
          variant={FIELD}
          label={t("dashboards.ha_card.icon_name")}
          // i18n-ignore: icon id
          placeholder="mdi:lightbulb"
          defaultValue={untrack(() => props.el().icon ?? "")}
          onChange={(v: string) => props.update(props.index, { icon: v.trim() })}
        />
        <TextField
          variant={FIELD}
          label={t("dashboards.ha_card.icon_action")}
          placeholder="light.toggle"
          defaultValue={untrack(service)}
          onChange={setService}
          description={t("dashboards.ha_card.icon_action_hint")}
        />
      </Show>
      <Show when={type() === "image"}>
        <TextField
          variant={FIELD}
          label={t("dashboards.ha_card.picture_url")}
          defaultValue={untrack(() => String(props.el().image ?? ""))}
          onChange={(v: string) => props.update(props.index, { image: v.trim() || undefined })}
        />
      </Show>
      <div class="grid grid-cols-2 gap-3">
        <label class="flex flex-col gap-1 text-sm">
          <span class="font-medium">{t("dashboards.ha_card.left")}</span>
          <NumInput
            min={0}
            max={100}
            aria-label={t("dashboards.ha_card.left")}
            value={() => elementPosition(props.el()).left}
            onChange={(v) => props.move(props.index, v ?? 50, elementPosition(props.el()).top)}
          />
        </label>
        <label class="flex flex-col gap-1 text-sm">
          <span class="font-medium">{t("dashboards.ha_card.top")}</span>
          <NumInput
            min={0}
            max={100}
            aria-label={t("dashboards.ha_card.top")}
            value={() => elementPosition(props.el()).top}
            onChange={(v) => props.move(props.index, elementPosition(props.el()).left, v ?? 50)}
          />
        </label>
      </div>
    </fieldset>
  );
}

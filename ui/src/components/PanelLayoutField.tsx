// `format: "panel-layout"`: arranges the screens of a touch panel. A picture of the screen with blocks to drag, resize
// and add; null: Alfred arranges it (`automatic`, from the hub). Moving blocks about is in lib/panelLayout.ts.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { For, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { Blinds, CalendarDays, ChartSpline, Clock, CloudSun, Fan, House, Lightbulb, Mic, Plus, Settings, Sparkles, SunDim, Thermometer, ToggleRight, Trash2, Volume2 } from "lucide";
import { domainOf, entityAreaId, entityName } from "../api/store.ts";
import { entity, entityIds } from "../api/ws.ts";
import { t } from "../lib/i18n.ts";
import { arrange, COLUMNS, drop, fits, MAX_PAGES, needsDevice, readLayout, room, ROWS, type Block, type BlockKind, type PanelLayout } from "../lib/panelLayout.ts";
import { FIELD } from "./common.tsx";
import { Pick } from "./Pick.tsx";

type Choice = { id: string; kind: BlockKind; key: string; icon: typeof Clock; domains?: string[]; sizes: [number, number][] };

const TILE: [number, number][] = [[2, 2], [2, 1]];
const SLIDER: [number, number][] = [[4, 1], [3, 1], [2, 1], [1, 3], [1, 2]];
const DEVICES: Choice[] = [
  { id: "light", kind: "tile", key: "devices.panel.light", icon: Lightbulb, domains: ["light"], sizes: TILE },
  { id: "switch", kind: "tile", key: "devices.panel.switch", icon: ToggleRight, domains: ["switch"], sizes: TILE },
  { id: "climate", kind: "tile", key: "devices.panel.heating", icon: Thermometer, domains: ["climate"], sizes: TILE },
  { id: "cover", kind: "tile", key: "devices.panel.blinds", icon: Blinds, domains: ["cover"], sizes: TILE },
  { id: "fan", kind: "tile", key: "devices.panel.fan", icon: Fan, domains: ["fan"], sizes: TILE },
  { id: "scene", kind: "tile", key: "devices.panel.scene", icon: Sparkles, domains: ["scene", "script"], sizes: TILE },
  { id: "media", kind: "tile", key: "devices.panel.music", icon: Volume2, domains: ["media_player"], sizes: TILE },
];
const SLIDERS: Choice[] = [
  { id: "s-light", kind: "slider", key: "devices.panel.brightness", icon: SunDim, domains: ["light"], sizes: SLIDER },
  { id: "s-climate", kind: "slider", key: "devices.panel.heating", icon: Thermometer, domains: ["climate"], sizes: SLIDER },
  { id: "s-cover", kind: "slider", key: "devices.panel.blinds", icon: Blinds, domains: ["cover"], sizes: SLIDER },
  { id: "s-fan", kind: "slider", key: "devices.panel.fan", icon: Fan, domains: ["fan"], sizes: SLIDER },
  { id: "s-media", kind: "slider", key: "devices.panel.volume", icon: Volume2, domains: ["media_player"], sizes: SLIDER },
];
const INFO: Choice[] = [
  { id: "clock", kind: "clock", key: "devices.panel.clock", icon: Clock, sizes: [[4, 2], [4, 1], [2, 1]] },
  { id: "weather", kind: "weather", key: "devices.panel.weather", icon: CloudSun, sizes: [[2, 1]] },
  { id: "days", kind: "days", key: "devices.panel.forecast", icon: CalendarDays, sizes: [[4, 1], [3, 1], [2, 1]] },
  { id: "curve", kind: "curve", key: "devices.panel.curve", icon: ChartSpline, sizes: [[4, 2], [3, 2]] },
  { id: "temperature", kind: "temperature", key: "devices.panel.temperature", icon: House, sizes: [[2, 1]] },
  { id: "mic", kind: "mic", key: "devices.panel.mic", icon: Mic, sizes: [[1, 1]] },
];
const GROUPS = [
  { key: "devices.panel.devices", items: DEVICES },
  { key: "devices.panel.sliders", items: SLIDERS },
  { key: "devices.panel.information", items: INFO },
];
const choiceOf = (b: Block): Choice =>
  (needsDevice(b.kind) ? (b.kind === "slider" ? SLIDERS : DEVICES).find((c) => c.domains!.includes(domainOf(b.entity ?? ""))) : INFO.find((c) => c.kind === b.kind)) ?? DEVICES[1]!;

const REST = "rest";
/** Colours of the panel itself (firmware/esphome/screens/panel.h), the same in light and dark. */
const LOOK = {
  screen: "bg-[#1a1611]",
  tile: "bg-[#2a2622] text-[#f3eee8]",
  bare: "text-[#f3eee8]",
};

export function PanelLayoutField(props: {
  value: () => unknown;
  /** What Alfred makes of the room the board was in when the form opened. */
  automatic: unknown;
  /** The room chosen in the form. */
  area: () => string;
  onChange: (v: PanelLayout | null) => void;
  label: string;
}) {
  const firstArea = untrack(() => props.area());
  const auto = computed(() => !readLayout(props.value()));
  const layout = computed<PanelLayout>(() => readLayout(props.value()) ?? readLayout(props.automatic) ?? { pages: [[]], rest: [] });
  const screen = signal<string>("0");
  const selected = signal(-1);
  /** While dragging: how the screen would look. */
  const draft = signal<Block[] | null>(null);
  const refused = signal(false);
  const grid = ref<HTMLDivElement>();

  const saved = computed<Block[]>(() => (screen() === REST ? layout().rest : (layout().pages[Number(screen())] ?? [])));
  const blocks = computed<Block[]>(() => draft() ?? saved());
  const indexes = computed(() => blocks().map((_, i) => i));
  const chosen = () => blocks()[selected()];
  const save = (next: Block[]) => {
    const l = untrack(layout);
    const at = untrack(screen);
    props.onChange(at === REST ? { ...l, rest: next } : { ...l, pages: l.pages.map((p, i) => (i === Number(at) ? next : p)) });
  };
  const show = (key: string) => {
    screen.set(key);
    selected.set(-1);
    refused.set(false);
  };

  /** Devices of the room for a kind of block. Locks and garage doors are never on a wall. */
  const devicesFor = (c: Choice): string[] =>
    entityIds()
      .filter((id) => c.domains?.includes(domainOf(id)) && entityAreaId(id) === props.area())
      .filter((id) => !["garage", "door", "gate"].includes(String(entity(id)()?.attributes.device_class ?? "")))
      .sort((a, b) => entityName(a).localeCompare(entityName(b)));

  const add = (c: Choice) => {
    const now = saved();
    const at = room(now, c.kind, c.sizes);
    refused.set(!at);
    if (!at) return;
    const ids = c.domains ? devicesFor(c) : [];
    const used = new Set(now.filter((b) => b.kind === c.kind).map((b) => b.entity));
    const device = ids.find((id) => !used.has(id)) ?? ids[0];
    save([...now, { kind: c.kind, ...at, ...(c.domains ? { entity: device } : {}) }]);
    selected.set(now.length);
  };
  const remove = (i: number) => {
    save(saved().filter((_, j) => j !== i));
    selected.set(-1);
    refused.set(false);
  };

  const drag = (i: number, e: PointerEvent, resize: boolean) => {
    const box = grid()?.getBoundingClientRect();
    const start = untrack(saved);
    const b = start[i];
    if (!box || !b || e.button > 0) return;
    e.preventDefault();
    e.stopPropagation();
    selected.set(i);
    refused.set(false);
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    let last = "";
    const move = (ev: PointerEvent) => {
      const dx = Math.round(((ev.clientX - e.clientX) / box.width) * COLUMNS);
      const dy = Math.round(((ev.clientY - e.clientY) / box.height) * ROWS);
      if (`${dx},${dy}` === last) return;
      last = `${dx},${dy}`;
      const next = resize
        ? arrange(start, i, { x: b.x, y: b.y, w: Math.max(1, Math.min(COLUMNS - b.x, b.w + dx)), h: Math.max(1, Math.min(ROWS - b.y, b.h + dy)) })
        : dx || dy
          ? drop(start, i, { x: b.x + dx, y: b.y + dy, w: b.w, h: b.h })
          : start;
      refused.set(!next);
      // Not possible there: stays at the last place that was.
      if (next) draft.set(next);
    };
    const end = (ev: PointerEvent) => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", end);
      el.removeEventListener("pointercancel", end);
      const next = untrack(draft);
      draft.set(null);
      if (ev.type === "pointerup" && next && next !== start) save(next);
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", end);
    el.addEventListener("pointercancel", end);
  };
  const key = (i: number, e: KeyboardEvent) => {
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      remove(i);
      return;
    }
    const d = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
    const b = saved()[i];
    if (!d || !b) return;
    e.preventDefault();
    const [dx, dy] = d as [number, number];
    const to = e.shiftKey ? { x: b.x, y: b.y, w: b.w + dx, h: b.h + dy } : { x: b.x + dx, y: b.y + dy, w: b.w, h: b.h };
    const next = arrange(saved(), i, to);
    refused.set(!next);
    if (next) save(next);
  };

  const nameOf = (b: Block) => (b.entity ? entityName(b.entity) : t(choiceOf(b).key));
  const wrongRoom = (b: Block) => !!b.entity && entityAreaId(b.entity) !== props.area();
  const stale = () => auto() && props.area() !== firstArea;

  return (
    <div class="flex flex-col gap-3" role="group" aria-label={props.label}>
      <div class="flex flex-wrap items-center gap-2">
        <Segment aria-label={props.label} size="sm" selectedKey={screen()} onSelectionChange={(k: string | number) => show(String(k))}>
          {() => [
            <Segment.Item id={REST}>{t("devices.panel.rest")}</Segment.Item>,
            ...layout().pages.map((_, i) => <Segment.Item id={String(i)}>{t("devices.panel.page", { n: i + 1 })}</Segment.Item>),
          ]}
        </Segment>
        {layout().pages.length < MAX_PAGES && (
          <Button
            size="sm"
            variant="ghost"
            onPress={() => {
              const l = layout();
              props.onChange({ ...l, pages: [...l.pages, []] });
              show(String(l.pages.length));
            }}
          >
            <Icon icon={Plus} size={14} />
            {t("devices.panel.add_page")}
          </Button>
        )}
      </div>
      {stale() ? (
        <p class="rounded-xl bg-default p-4 text-sm text-muted">{t("devices.panel.other_room")}</p>
      ) : (
        <div class="flex flex-col items-center gap-4 sm:flex-row sm:items-start">
          {/* The panel is not mirrored in right-to-left languages. */}
          <div dir="ltr" class={["w-60 shrink-0 rounded-2xl p-1.5 shadow-md", LOOK.screen]}>
            <div ref={grid} data-panel-grid class="relative h-70 w-full" onPointerDown={() => selected.set(-1)}>
              {!blocks().length && <p class="absolute inset-0 flex items-center justify-center p-6 text-center text-sm text-[#a39b92]">{t("devices.panel.empty")}</p>}
              <For each={indexes()} by={(i) => i}>
                {(i) => {
                  const b = () => blocks()[i()] ?? { kind: "tile" as const, x: 0, y: 0, w: 1, h: 1 };
                  return (
                    <div
                      class="absolute p-[3px] transition-[left,top,width,height] duration-150 motion-reduce:transition-none"
                      style={{ left: `${(b().x / COLUMNS) * 100}%`, top: `${(b().y / ROWS) * 100}%`, width: `${(b().w / COLUMNS) * 100}%`, height: `${(b().h / ROWS) * 100}%` }}
                    >
                      <button
                        type="button"
                        class={[
                          "relative flex size-full cursor-grab touch-none items-center justify-center overflow-hidden rounded-xl text-xs outline-none focus-visible:ring-2 focus-visible:ring-focus active:cursor-grabbing",
                          needsDevice(b().kind) || b().kind === "mic" ? LOOK.tile : LOOK.bare,
                          selected() === i() ? "ring-2 ring-accent" : "",
                          wrongRoom(b()) ? "ring-2 ring-danger" : "",
                        ]}
                        aria-label={t("devices.panel.block", { name: nameOf(b()), w: b().w, h: b().h })}
                        aria-pressed={selected() === i()}
                        onPointerDown={(e) => drag(i(), e, false)}
                        onKeyDown={(e) => key(i(), e)}
                        onFocus={() => selected.set(i())}
                      >
                        <Look block={b()} name={nameOf(b())} />
                      </button>
                      {selected() === i() && (
                        <span
                          data-resize
                          aria-hidden="true"
                          class="absolute bottom-0 right-0 z-10 flex size-7 cursor-nwse-resize touch-none items-end justify-end p-0.5"
                          onPointerDown={(e) => drag(i(), e, true)}
                        >
                          <span class="size-3.5 rounded-full border-2 border-white bg-accent shadow" />
                        </span>
                      )}
                    </div>
                  );
                }}
              </For>
            </div>
            {/* Always there on the panel, below the blocks: which page this is, and its own settings. */}
            <div data-panel-strip aria-hidden="true" class="relative flex h-7 items-center justify-center gap-1.5 text-[#b5aba2]">
              {() => screen() !== REST && layout().pages.length > 1 && layout().pages.map((_, i) => <span class={["size-1 rounded-full", String(i) === screen() ? "bg-white" : "bg-[#6a605a]"]} />)}
              <Icon icon={Settings} size={16} class="absolute right-3" />
            </div>
          </div>
          <div class="flex w-full min-w-0 flex-1 flex-col gap-3">
            {() => {
              const b = chosen();
              if (!b) return null;
              const i = selected();
              const c = choiceOf(b);
              const ids = needsDevice(b.kind) ? devicesFor(c) : [];
              return (
                <div class="flex flex-col gap-2">
                  {needsDevice(b.kind) ? (
                    <Pick
                      variant={FIELD}
                      label={t(c.key)}
                      items={[...(b.entity && !ids.includes(b.entity) ? [b.entity] : []), ...ids].map((id) => ({ value: id, label: entityName(id) }))}
                      value={b.entity ?? ""}
                      onChange={(v) => save(saved().map((x, j) => (j === i ? { ...x, entity: v } : x)))}
                      description={wrongRoom(b) ? t("devices.panel.wrong_room") : undefined}
                    />
                  ) : (
                    <p class="text-sm font-medium">{t(c.key)}</p>
                  )}
                  <Button size="sm" variant="secondary" class="self-start" onPress={() => remove(i)}>
                    <Icon icon={Trash2} size={14} />
                    {t("common.action.remove")}
                  </Button>
                </div>
              );
            }}
            {refused() && (
              <p role="status" class="text-xs text-warning">
                {t("devices.panel.no_space")}
              </p>
            )}
            <div class="flex flex-col items-start gap-2">
              {auto() ? (
                <p class="text-xs text-muted">{t("devices.panel.automatic_now")}</p>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => {
                    props.onChange(null);
                    show("0");
                  }}
                >
                  {t("devices.panel.automatic")}
                </Button>
              )}
              {screen() !== REST && layout().pages.length > 1 && (
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => {
                    const l = layout();
                    props.onChange({ ...l, pages: l.pages.filter((_, i) => i !== Number(screen())) });
                    show("0");
                  }}
                >
                  {t("devices.panel.remove_page")}
                </Button>
              )}
            </div>
          </div>
        </div>
      )}
      {!stale() &&
        GROUPS.map((g) => {
          const items = () => g.items.filter((c) => !c.domains || devicesFor(c).length > 0);
          return (
            <div class={items().length ? "flex flex-col gap-1.5" : "hidden"}>
              <span class="text-xs font-medium text-muted">{t(g.key)}</span>
              <div class="flex flex-wrap gap-1.5">
                <For each={items()} by={(c) => c.id}>
                  {(c) => (
                    <Button size="sm" variant="secondary" aria-label={t("devices.panel.add", { name: t(c().key) })} onPress={() => add(c())}>
                      <Icon icon={c().icon} size={14} />
                      {t(c().key)}
                    </Button>
                  )}
                </For>
              </div>
            </div>
          );
        })}
    </div>
  );
}

/** Roughly what the panel draws in a block. */
function Look(props: { block: Block; name: string }) {
  const icon = () => choiceOf(props.block).icon;
  const upright = () => props.block.kind === "slider" && props.block.h > props.block.w;
  const big = () => props.block.w * props.block.h >= 6;
  return (
    <>
      {() => {
        const b = props.block;
        switch (b.kind) {
          case "clock":
            return <span class={big() ? "text-5xl" : "text-2xl"}>12:30</span>;
          case "temperature":
            return <span class={b.h > 1 ? "text-3xl" : "text-xl"}>21.4°</span>;
          case "weather":
            return (
              <span class="flex items-center gap-1.5 text-base">
                <Icon icon={CloudSun} size={b.h > 1 ? 32 : 20} />
                8°
              </span>
            );
          case "days":
            return (
              <span class="flex w-full justify-around">
                {Array.from({ length: b.w }, () => (
                  <Icon icon={CloudSun} size={16} />
                ))}
              </span>
            );
          case "curve":
            return (
              <svg viewBox="0 0 100 40" preserveAspectRatio="none" class="size-full p-2" aria-hidden="true">
                <path d="M2 30 Q10 38 18 18 T50 10" fill="none" stroke="#f29b7f" stroke-width="2" vector-effect="non-scaling-stroke" />
                <path d="M50 10 Q66 10 74 28 T98 24" fill="none" stroke="#f29b7f" stroke-width="2" stroke-dasharray="4 4" vector-effect="non-scaling-stroke" />
              </svg>
            );
          case "mic":
            return <Icon icon={Mic} size={20} />;
          case "slider":
            return (
              <>
                <span class="absolute bottom-0 left-0 bg-[#b5502b]" style={upright() ? { width: "100%", height: "60%" } : { height: "100%", width: "60%" }} />
                <span class={["relative flex min-w-0 max-w-full items-center gap-1.5 px-2", upright() ? "h-full flex-col justify-end pb-2" : "w-full"]}>
                  <Icon icon={icon()} size={16} class="shrink-0" />
                  {b.w > 1 && <span class="min-w-0 truncate">{props.name}</span>}
                </span>
              </>
            );
          default:
            return (
              <span class={["flex size-full min-w-0 px-2 text-start", b.h > 1 ? "flex-col justify-between py-2" : "items-center gap-1.5"]}>
                <Icon icon={icon()} size={b.h > 1 ? 20 : 16} class="shrink-0" />
                <span class={b.h > 1 ? "line-clamp-2 w-full break-words" : "min-w-0 truncate"}>{props.name}</span>
              </span>
            );
        }
      }}
    </>
  );
}

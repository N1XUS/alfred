// i18n: strict
// Hue / saturation color wheel (Hue-app style disc): drag or tap anywhere, or use the keyboard on the thumb
// (Left/Right = hue, Up/Down = saturation, Shift = bigger steps). Calls onCommit when the gesture ends.
import { computed, signal } from "@rivetjs/reactivity";
import { ref } from "@rivetjs/runtime/dom";
import { type HS, hsToRgb, rgbCss } from "./color.ts";
import { t } from "../../lib/i18n.ts";

const HUE_RING = "conic-gradient(from 90deg, #f00, #ff0, #0f0, #0ff, #00f, #f0f, #f00)";

export function HsWheel(props: { value: HS | undefined; disabled?: boolean; onCommit: (hs: HS) => void; class?: string; label?: string }) {
  const el = ref<HTMLDivElement>();
  const local = signal<HS | null>(null);
  const dragging = signal(false);
  const shown = computed<HS>(() => local() ?? props.value ?? [30, 0]);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let release: ReturnType<typeof setTimeout> | undefined;

  const commit = (delay: number) => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const v = local();
      if (!v) return;
      props.onCommit([Math.round(v[0]), Math.round(v[1])]);
      clearTimeout(release);
      release = setTimeout(() => !dragging() && local.set(null), 1500);
    }, delay);
  };

  const fromPointer = (e: PointerEvent): HS | null => {
    const r = el()?.getBoundingClientRect();
    if (!r) return null;
    const dx = e.clientX - (r.left + r.width / 2);
    const dy = e.clientY - (r.top + r.height / 2);
    let a = (Math.atan2(dx, -dy) * 180) / Math.PI; // 0 = top, clockwise
    if (a < 0) a += 360;
    const hue = (a - 90 + 360) % 360;
    const sat = Math.min(100, (Math.hypot(dx, dy) / (r.width / 2)) * 100);
    return [hue, sat];
  };

  const onDown = (e: PointerEvent) => {
    if (props.disabled || e.button > 0) return;
    const v = fromPointer(e);
    if (!v) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    e.preventDefault();
    dragging.set(true);
    local.set(v);
    el()?.querySelector<HTMLElement>("[role=slider]")?.focus({ preventScroll: true });
  };
  const onMove = (e: PointerEvent) => {
    if (!dragging()) return;
    const v = fromPointer(e);
    if (v) local.set(v);
  };
  const onUp = () => {
    if (!dragging()) return;
    dragging.set(false);
    commit(0);
  };
  const onKey = (e: KeyboardEvent) => {
    if (props.disabled) return;
    const big = e.shiftKey ? 15 : 5;
    const [h, s] = shown();
    let next: HS | null = null;
    if (e.key === "ArrowRight") next = [(h + big) % 360, s];
    else if (e.key === "ArrowLeft") next = [(h - big + 360) % 360, s];
    else if (e.key === "ArrowUp") next = [h, Math.min(100, s + big)];
    else if (e.key === "ArrowDown") next = [h, Math.max(0, s - big)];
    else if (e.key === "Home") next = [h, 0];
    else if (e.key === "End") next = [h, 100];
    if (!next) return;
    e.preventDefault();
    local.set(next);
    commit(500);
  };

  const thumbPos = computed(() => {
    const [h, s] = shown();
    const a = ((h + 90) * Math.PI) / 180;
    const r = Math.min(100, s) / 100;
    return {
      left: `${50 + 50 * r * Math.sin(a)}%`,
      top: `${50 - 50 * r * Math.cos(a)}%`,
    };
  });

  return (
    <div class={["relative aspect-square touch-none select-none", props.disabled && "opacity-50 saturate-50", props.class]}>
      <div
        ref={el}
        class="absolute inset-0 rounded-full shadow-[inset_0_0_0_1px_rgba(0,0,0,0.08)]"
        style={{
          background: `radial-gradient(circle closest-side, #fff, rgba(255,255,255,0) 100%), ${HUE_RING}`,
        }}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
      >
        <span
          role="slider"
          tabIndex={props.disabled ? -1 : 0}
          aria-label={props.label ?? t("dashboards.widget.light.color")}
          aria-valuemin={0}
          aria-valuemax={359}
          aria-valuenow={Math.round(shown()[0])}
          aria-valuetext={t("dashboards.widget.light.hue_sat", { hue: Math.round(shown()[0]), sat: Math.round(shown()[1]) })}
          aria-disabled={props.disabled ? "true" : undefined}
          class={[
            "absolute size-8 -translate-x-1/2 -translate-y-1/2 rounded-full border-[3px] border-white shadow-[0_2px_8px_rgba(0,0,0,0.35)] outline-none transition-transform duration-100 focus-visible:ring-4 focus-visible:ring-focus",
            dragging() && "scale-125",
          ]}
          style={{ ...thumbPos(), background: rgbCss(hsToRgb(shown())) }}
          onKeyDown={onKey}
        />
      </div>
    </div>
  );
}

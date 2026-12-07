// timer.countdown: live countdown of a timer helper with start / pause / cancel (and finish in the detail dialog).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Pause, Play, SkipForward, Square } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

/** Seconds of an HA duration string ("0:05:00", "1 day, 2:00:00"). */
export function durationSeconds(v: unknown): number {
  if (typeof v === "number") return v;
  if (typeof v !== "string") return 0;
  let days = 0;
  let rest = v;
  const m = /^(\d+) days?, (.*)$/.exec(v);
  if (m) {
    days = Number(m[1]);
    rest = m[2];
  }
  const parts = rest.split(":").map(Number);
  if (parts.some((p) => Number.isNaN(p))) return 0;
  const [h, mi, s] = parts.length === 3 ? parts : parts.length === 2 ? [0, parts[0], parts[1]] : [0, 0, parts[0]];
  return days * 86400 + h * 3600 + mi * 60 + s;
}

/** 75 → "1:15", 3725 → "1:02:05". */
export function clock(sec: number): string {
  const s = Math.max(0, Math.ceil(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

/** Remaining seconds, ticking while the timer runs. */
function useRemaining(st: () => State | undefined) {
  const now = signal(0);
  clientEffect(() => {
    if (st()?.state !== "active") return;
    now.set(Date.now());
    const id = setInterval(() => now.set(Date.now()), 250);
    return () => clearInterval(id);
  });
  return computed(() => {
    const s = st();
    if (!s) return 0;
    const end = s.attributes.finishes_at;
    if (s.state === "active" && typeof end === "string" && now()) return Math.max(0, (Date.parse(end) - now()) / 1000);
    if (s.state !== "idle") return durationSeconds(s.attributes.remaining ?? s.attributes.duration);
    return durationSeconds(s.attributes.duration);
  });
}

export function TimerControls(props: { entityId: string; showFinish?: boolean; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const run = (service: string) => void callService("timer", service, { entity_id: props.entityId });
  const active = () => st()?.state === "active";
  const idle = () => !st() || st()?.state === "idle";
  return (
    <div class="flex flex-wrap items-center gap-1.5">
      {() =>
        active() ? (
          <Button size={props.size ?? "sm"} variant="secondary" isDisabled={isUnavailable(st())} onPress={() => run("pause")}>
            <Icon icon={Pause} size={14} />
            Pause
          </Button>
        ) : (
          <Button size={props.size ?? "sm"} variant="primary" isDisabled={isUnavailable(st())} onPress={() => run("start")}>
            <Icon icon={Play} size={14} />
            {st()?.state === "paused" ? "Resume" : "Start"}
          </Button>
        )
      }
      <Button size={props.size ?? "sm"} variant="ghost" isDisabled={idle()} onPress={() => run("cancel")}>
        <Icon icon={Square} size={12} />
        Cancel
      </Button>
      {props.showFinish && (
        <Button size={props.size ?? "sm"} variant="ghost" isDisabled={idle()} onPress={() => run("finish")}>
          <Icon icon={SkipForward} size={14} />
          Finish
        </Button>
      )}
    </div>
  );
}

/** Big remaining time with a progress bar. */
export function TimerDisplay(props: { entityId: string; large?: boolean }) {
  const st = entity(props.entityId);
  const remaining = useRemaining(st);
  const total = computed(() => durationSeconds(st()?.attributes.duration) || 1);
  const pct = computed(() => (st()?.state === "idle" ? 0 : Math.min(100, (remaining() / total()) * 100)));
  return (
    <div class="flex flex-col gap-2">
      <span
        class={[
          "font-semibold tabular-nums tracking-tight",
          props.large ? "text-5xl" : "text-3xl",
          st()?.state === "active" ? "text-foreground" : "text-muted",
        ]}
        role="timer"
        aria-live="off"
      >
        {clock(remaining())}
      </span>
      <div class="h-1.5 w-full overflow-hidden rounded-full bg-default" aria-hidden="true">
        <div class="h-full rounded-full bg-accent transition-[width] duration-300" style={{ width: `${pct()}%` }} />
      </div>
    </div>
  );
}

export function TimerWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="timer.countdown">
      <EntityTitle entityId={props.entityId} />
      <div class="mt-auto flex flex-col gap-3">
        <TimerDisplay entityId={props.entityId} large={props.size === "large"} />
        <TimerControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

export function TimerPanel(props: { entityId: string }) {
  return (
    <div class="flex flex-col gap-4">
      <TimerDisplay entityId={props.entityId} large />
      <TimerControls entityId={props.entityId} showFinish size="md" />
    </div>
  );
}

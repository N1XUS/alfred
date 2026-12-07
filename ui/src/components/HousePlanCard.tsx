// Chat card for the assistant's `house_plan` hint: a live preview of a drafted (unsaved) floor plan, or of the saved one
// after an edit. Uses the light SVG scene (2.5D or top-down), never WebGL: chats can hold several of these.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, lazyComponent } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Box, Building2, House, Layers, Map as MapIcon, TriangleAlert } from "lucide";
import { errorMessage, request } from "../api/client.ts";
import { loadHouse, type HouseResponse } from "../api/house.ts";
import { href } from "../router.ts";
import { chunkLoaded } from "../lib/chunks.ts";
import { lazyOptions } from "./common.tsx";
import type { RoomLive } from "./house/live.ts";

// The SVG scene stays in its own chunk: plain chats do not pay for it.
const HouseScene = lazyComponent(
  () => import("./house/HouseScene.tsx"),
  (m) => chunkLoaded(m).HouseScene,
  lazyOptions(() => <Skeleton class="h-64 w-full rounded-2xl" />, "the plan preview"),
);

const NO_LIVE = new Map<string, RoomLive>();

export function HousePlanCard(props: { draftId: string | null }) {
  const data = signal<HouseResponse | null>(null);
  const error = signal("");
  const floorKey = signal<string | number | null>(null);
  const modeKey = signal<string | number | null>("iso");
  const draft = props.draftId;

  clientEffect(() => {
    request<HouseResponse>(draft ? `house/drafts/${encodeURIComponent(draft)}` : "house")
      .then((r) => {
        if (!r.plan) throw new Error("No plan saved yet");
        data.set(r);
        const fs = [...r.plan.floors].sort((a, b) => a.level - b.level);
        floorKey.set(fs[0]?.id ?? null);
        // The home screen shows the stored plan: refresh it after the assistant changed it.
        if (!draft) void loadHouse();
      })
      .catch((err) => error.set(errorMessage(err)));
  });

  const floors = computed(() => [...(data()?.plan?.floors ?? [])].sort((a, b) => a.level - b.level));
  const floorId = computed(() => {
    const k = floorKey();
    return floors().some((f) => f.id === k) ? String(k) : (floors()[0]?.id ?? "");
  });
  const rooms = computed(() => floors().reduce((n, f) => n + f.rooms.length, 0));
  const area = computed(() => Math.round(data()?.derived?.totals.area_m2 ?? 0));
  const problems = computed(() => (data()?.issues ?? []).filter((i) => i.level === "error").length);

  return (
    <div class="w-full basis-full overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
      <div class="flex flex-wrap items-center justify-between gap-2 px-3 pt-2.5">
        <div class="flex min-w-0 items-center gap-2">
          <Icon icon={House} size={15} class="shrink-0 text-accent" />
          <span class="truncate text-sm font-medium">{draft ? "Draft plan" : "House plan"}</span>
          <Chip size="sm" variant="soft" color={draft ? "warning" : "success"}>
            {draft ? "Not saved" : "Saved"}
          </Chip>
          {data() && (
            <span class="hidden text-xs text-muted sm:inline">
              {area()} m² · {floors().length} floor{floors().length === 1 ? "" : "s"} · {rooms()} room{rooms() === 1 ? "" : "s"}
            </span>
          )}
        </div>
        {data() && (
          <div class="flex items-center gap-1.5">
            {floors().length > 1 && (
              <Segment aria-label="Floor" size="sm" selectedKey={floorKey}>
                {floors().map((f) => (
                  <Segment.Item id={f.id}>
                    <Icon icon={Layers} size={13} class="hidden sm:inline" />
                    {f.name}
                  </Segment.Item>
                ))}
              </Segment>
            )}
            <Segment aria-label="View" size="sm" selectedKey={modeKey}>
              <Segment.Item id="iso" aria-label="3D view">
                <Icon icon={Box} size={13} />
              </Segment.Item>
              <Segment.Item id="plan" aria-label="Floor plan">
                <Icon icon={MapIcon} size={13} />
              </Segment.Item>
            </Segment>
          </div>
        )}
      </div>
      {() =>
        error() ? (
          <p class="flex items-center gap-2 px-3 py-4 text-sm text-muted">
            <Icon icon={TriangleAlert} size={14} class="shrink-0" />
            {draft ? `This draft is no longer available (${error()}).` : error()}
          </p>
        ) : !data() ? (
          <Skeleton class="m-3 h-56 rounded-xl" />
        ) : (
          <div class="bg-[radial-gradient(120%_80%_at_50%_0%,var(--color-surface),var(--color-surface-secondary))] p-2">
            <HouseScene
              data={data()!}
              floorId={floorId()}
              mode={modeKey() === "plan" ? "plan" : "iso"}
              live={NO_LIVE}
              compass="top-right"
              class="mx-auto max-h-[var(--hv-max-h)] w-full [--hv-max-h:320px]"
            />
          </div>
        )
      }
      <div class="flex flex-wrap items-center justify-between gap-2 border-t border-separator/60 px-3 py-2 text-xs text-muted">
        <span>
          {draft
            ? "Preview only. Ask Alfred to save it, or to change rooms and sizes first."
            : problems() > 0
              ? `${problems()} problem${problems() === 1 ? "" : "s"} to fix: ask Alfred to check the plan.`
              : "Shown on the Home screen. Drag devices onto it there."}
        </span>
        {!draft && data() && (
          <Button size="sm" variant="secondary" class="h-7" onPress={() => (location.href = href("/"))}>
            <Icon icon={Building2} size={13} />
            Open on Home
          </Button>
        )}
      </div>
    </div>
  );
}

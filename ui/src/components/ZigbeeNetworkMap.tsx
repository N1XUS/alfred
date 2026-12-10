// Zigbee network map: "Load map" asks the bridge for a raw map (POST api/zigbee2mqtt/networkmap) and draws it as a
// radial layout: coordinator in the centre, routers on the first ring, end devices on the outer ring next to their
// parent. Links are coloured by LQI. Plain inline SVG of the data (no chart dependency).
// The drawing is geometric and stays the same in right-to-left languages; only its labels are translated.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Spinner } from "@rivetjs/ui/spinner";
import { Network, RefreshCw } from "lucide";
import { errorMessage } from "../api/client.ts";
import { linkEnds, zigbeeApi, type Z2mNetworkMap } from "../api/zigbee.ts";
import { t } from "../lib/i18n.ts";
import { Empty, LoadError } from "./common.tsx";

/** Z2M node type ("Coordinator" / "Router" / "EndDevice") in words. */
export function zigbeeTypeLabel(type: string | null | undefined): string {
  if (type === "Coordinator") return t("devices.zigbee.type.coordinator");
  if (type === "Router") return t("devices.zigbee.type.router");
  if (type === "EndDevice") return t("devices.zigbee.type.end_device");
  return type ?? "";
}

const W = 880;
const H = 640;
const CX = W / 2;
const CY = H / 2;
const R1 = 150;
const R2 = 270;

interface PlacedNode {
  id: string;
  name: string;
  type: string;
  x: number;
  y: number;
}

interface PlacedLink {
  key: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  lqi: number;
}

interface Layout {
  nodes: PlacedNode[];
  links: PlacedLink[];
}

function lqiClass(lqi: number): string {
  if (lqi >= 150) return "stroke-success";
  if (lqi >= 80) return "stroke-warning";
  return "stroke-danger";
}

function nodeClass(type: string): string {
  if (type === "Coordinator") return "fill-accent";
  if (type === "Router") return "fill-success";
  return "fill-default stroke-muted";
}

/** Pure radial layout of a raw Z2M network map. */
function layoutMap(map: Z2mNetworkMap): Layout {
  const byId = new Map(map.nodes.map((n) => [n.ieeeAddr, n]));
  // Strongest link per unordered pair.
  const pairs = new Map<string, { a: string; b: string; lqi: number }>();
  for (const l of map.links) {
    const [a, b] = linkEnds(l);
    if (!a || !b || a === b || !byId.has(a) || !byId.has(b)) continue;
    const key = a < b ? `${a}|${b}` : `${b}|${a}`;
    const prev = pairs.get(key);
    if (!prev || l.lqi > prev.lqi) pairs.set(key, { a, b, lqi: l.lqi });
  }
  const coord = map.nodes.find((n) => n.type === "Coordinator");
  const routers = map.nodes.filter((n) => n.type === "Router");
  const ends = map.nodes.filter((n) => n.type !== "Router" && n.type !== "Coordinator");

  const pos = new Map<string, { x: number; y: number; angle: number }>();
  if (coord) pos.set(coord.ieeeAddr, { x: CX, y: CY, angle: 0 });
  routers.forEach((r, i) => {
    const angle = (i / Math.max(1, routers.length)) * Math.PI * 2 - Math.PI / 2;
    pos.set(r.ieeeAddr, { x: CX + R1 * Math.cos(angle), y: CY + R1 * Math.sin(angle), angle });
  });

  // Parent of an end device = its strongest link to a router / the coordinator.
  const parentOf = new Map<string, string>();
  for (const e of ends) {
    let best: { id: string; lqi: number } | null = null;
    for (const p of pairs.values()) {
      const other = p.a === e.ieeeAddr ? p.b : p.b === e.ieeeAddr ? p.a : null;
      if (!other) continue;
      const kind = byId.get(other)?.type;
      if (kind !== "Router" && kind !== "Coordinator") continue;
      if (!best || p.lqi > best.lqi) best = { id: other, lqi: p.lqi };
    }
    parentOf.set(e.ieeeAddr, best?.id ?? coord?.ieeeAddr ?? "");
  }
  // Group children per parent; spread each group around its parent's angle.
  const groups = new Map<string, string[]>();
  for (const e of ends) {
    const p = parentOf.get(e.ieeeAddr) ?? "";
    if (!groups.has(p)) groups.set(p, []);
    groups.get(p)!.push(e.ieeeAddr);
  }
  const sector = (Math.PI * 2) / Math.max(1, routers.length || 1);
  let freeAngle = -Math.PI / 2;
  for (const [parent, kids] of groups) {
    const pp = pos.get(parent);
    const isCoord = !pp || parent === coord?.ieeeAddr;
    // Children of the coordinator spread over the whole ring; children of a router within its sector.
    const span = isCoord ? Math.min(Math.PI * 2, kids.length * 0.35) : Math.min(sector * 0.9, kids.length * 0.3);
    const base = isCoord ? freeAngle + Math.PI / Math.max(2, routers.length) : pp!.angle;
    kids.forEach((id, i) => {
      const angle = kids.length === 1 ? base : base - span / 2 + (span * i) / (kids.length - 1);
      pos.set(id, { x: CX + R2 * Math.cos(angle), y: CY + R2 * Math.sin(angle), angle });
    });
    if (isCoord) freeAngle += span + 0.3;
  }

  const nodes: PlacedNode[] = map.nodes
    .filter((n) => pos.has(n.ieeeAddr))
    .map((n) => {
      const p = pos.get(n.ieeeAddr)!;
      return { id: n.ieeeAddr, name: n.friendlyName || n.ieeeAddr, type: n.type, x: p.x, y: p.y };
    });
  const links: PlacedLink[] = [];
  for (const [key, p] of pairs) {
    const a = pos.get(p.a);
    const b = pos.get(p.b);
    if (a && b) links.push({ key, x1: a.x, y1: a.y, x2: b.x, y2: b.y, lqi: p.lqi });
  }
  return { nodes, links };
}

export function ZigbeeNetworkMap() {
  const data = signal<Z2mNetworkMap | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const layout = computed(() => {
    const d = data();
    return d ? layoutMap(d) : null;
  });

  async function load(): Promise<void> {
    loading.set(true);
    error.set(null);
    try {
      data.set(await zigbeeApi.networkMap(false));
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      loading.set(false);
    }
  }

  return (
    <div>
      <div class="mb-3 flex flex-wrap items-center justify-between gap-3">
        <p class="text-sm text-muted">{t("devices.zigbee.map.hint")}</p>
        <Button size="sm" variant={data() ? "secondary" : "primary"} isPending={loading()} onPress={() => void load()}>
          {loading() ? <Spinner size="sm" /> : <Icon icon={data() ? RefreshCw : Network} size={14} />}
          {data() ? t("devices.zigbee.map.reload") : t("devices.zigbee.map.load")}
        </Button>
      </div>
      {() => {
        const err = error();
        const l = layout();
        if (err) return <LoadError message={err} onRetry={() => void load()} />;
        if (!l)
          return loading() ? (
            <div class="flex items-center justify-center gap-3 py-16 text-sm text-muted">
              <Spinner size="md" />
              <span>{t("devices.zigbee.map.loading")}</span>
            </div>
          ) : (
            <Empty icon={Network} title={t("devices.zigbee.map.none")} description={t("devices.zigbee.map.none_hint")} />
          );
        if (!l.nodes.length) return <Empty icon={Network} title={t("devices.zigbee.map.empty")} description={t("devices.zigbee.map.empty_hint")} />;
        return (
          <div class="overflow-x-auto rounded-xl border border-separator bg-surface-secondary/40">
            <svg viewBox={`0 0 ${W} ${H}`} class="mx-auto block h-auto w-full min-w-[560px] max-w-[880px]" role="img" aria-label={t("devices.zigbee.map.aria")} dir="ltr">
              <circle cx={CX} cy={CY} r={R1} class="fill-none stroke-separator" stroke-dasharray="4 6" />
              <circle cx={CX} cy={CY} r={R2} class="fill-none stroke-separator" stroke-dasharray="4 6" />
              {l.links.map((k) => (
                <g>
                  <line x1={k.x1} y1={k.y1} x2={k.x2} y2={k.y2} class={lqiClass(k.lqi)} stroke-width={1.5} stroke-opacity={0.75} />
                  <text x={(k.x1 + k.x2) / 2} y={(k.y1 + k.y2) / 2 - 3} text-anchor="middle" class="fill-muted text-[10px]">
                    {k.lqi}
                  </text>
                </g>
              ))}
              {l.nodes.map((n) => (
                <g>
                  <title>{`${n.name} (${zigbeeTypeLabel(n.type)}) ${n.id}`}</title>
                  <circle cx={n.x} cy={n.y} r={n.type === "Coordinator" ? 16 : n.type === "Router" ? 11 : 8} class={nodeClass(n.type)} stroke-width={1.5} />
                  <text x={n.x} y={n.y + (n.type === "Coordinator" ? 32 : 24)} text-anchor="middle" class="fill-foreground text-[11px] font-medium">
                    {n.name.length > 22 ? n.name.slice(0, 21) + "…" : n.name}
                  </text>
                </g>
              ))}
            </svg>
            <div class="flex flex-wrap gap-4 border-t border-separator px-4 py-2 text-xs text-muted">
              <span class="flex items-center gap-1.5">
                <span class="size-2.5 rounded-full bg-accent" /> {t("devices.zigbee.type.coordinator")}
              </span>
              <span class="flex items-center gap-1.5">
                <span class="size-2.5 rounded-full bg-success" /> {t("devices.zigbee.type.router")}
              </span>
              <span class="flex items-center gap-1.5">
                <span class="size-2.5 rounded-full border border-muted bg-default" /> {t("devices.zigbee.type.end_device")}
              </span>
              <span class="flex items-center gap-1.5">
                <span class="h-0.5 w-4 bg-success" /> {/* i18n-ignore */}LQI ≥ 150
              </span>
              <span class="flex items-center gap-1.5">
                <span class="h-0.5 w-4 bg-warning" /> 80–149
              </span>
              <span class="flex items-center gap-1.5">
                <span class="h-0.5 w-4 bg-danger" /> {"< 80"}
              </span>
            </div>
          </div>
        );
      }}
    </div>
  );
}

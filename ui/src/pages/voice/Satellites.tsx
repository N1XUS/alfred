// Settings › Voice › Satellites: the room of each voice satellite (ESPHome / HA Voice PE). A satellite acts as a
// restricted user scoped to its own room (docs/voice.md), so one without a room controls nothing.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Chip } from "@rivetjs/ui/chip";
import { Speaker, TriangleAlert } from "lucide";
import { api } from "../../api/client.ts";
import { areaById, areas, attempt, entityAreaId, entityName, registry, upsertRegistry } from "../../api/store.ts";
import { Empty, Panel, SectionTitle } from "../../components/common.tsx";
import { Pick } from "../../components/Pick.tsx";

export function SatellitesPanel() {
  const sats = computed(() => registry().filter((e) => e.entity_id.startsWith("assist_satellite.")));
  const roomItems = computed(() => [{ value: "", label: "No room" }, ...[...areas()].sort((a, b) => a.name.localeCompare(b.name)).map((a) => ({ value: a.id, label: a.name }))]);
  const setRoom = async (id: string, area: string) => {
    const updated = await attempt(() => api.updateEntity(id, { area_id: area || null }), "Could not set the room", area ? `Now in ${areaById().get(area)?.name ?? area}` : "Room cleared");
    if (updated) upsertRegistry(updated);
  };
  const missing = computed(() => sats().filter((e) => !entityAreaId(e.entity_id)).length);
  return (
    <Panel>
      <SectionTitle title="Voice satellites" icon={Speaker} count={sats().length} />
      <p class="mb-3 text-sm text-muted">
        A satellite controls only the devices in its own room, and never locks, the alarm or cameras.
      </p>
      {missing() > 0 && (
        <p class="mb-3 flex items-center gap-2 rounded-xl bg-warning-soft px-3 py-2 text-sm text-warning-soft-foreground" role="status">
          <Icon icon={TriangleAlert} size={16} />
          {missing() === 1 ? "One satellite has no room: it can't control anything." : `${missing()} satellites have no room: they can't control anything.`}
        </p>
      )}
      {sats().length === 0 ? (
        <Empty icon={Speaker} title="No satellites" description="ESPHome voice satellites appear here once added under Integrations." />
      ) : (
        <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
          <For each={sats()} by={(e) => e.entity_id}>
            {(e) => (
              <li class="flex flex-wrap items-center gap-3 px-4 py-3">
                <div class="min-w-0 flex-1">
                  <p class="truncate font-medium">{entityName(e().entity_id)}</p>
                  <p class="truncate font-mono text-[11px] text-muted">{e().entity_id}</p>
                </div>
                {!entityAreaId(e().entity_id) && (
                  <Chip size="sm" variant="soft" color="warning">
                    Controls nothing
                  </Chip>
                )}
                <Pick
                  class="w-48"
                  aria-label={`Room of ${entityName(e().entity_id)}`}
                  items={roomItems()}
                  value={entityAreaId(e().entity_id) ?? ""}
                  onChange={(v) => void setRoom(e().entity_id, v)}
                />
              </li>
            )}
          </For>
        </ul>
      )}
    </Panel>
  );
}

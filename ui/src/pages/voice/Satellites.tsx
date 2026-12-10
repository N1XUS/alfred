// i18n: strict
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
import { locale, t } from "../../lib/i18n.ts";

export function SatellitesPanel() {
  const sats = computed(() => registry().filter((e) => e.entity_id.startsWith("assist_satellite.")));
  const roomItems = computed(() => [
    { value: "", label: t("voice.sat.room_none") },
    ...[...areas()].sort((a, b) => a.name.localeCompare(b.name, locale())).map((a) => ({ value: a.id, label: a.name })),
  ]);
  const setRoom = async (id: string, area: string) => {
    const updated = await attempt(
      () => api.updateEntity(id, { area_id: area || null }),
      t("voice.sat.room_failed"),
      area ? t("voice.sat.room_set", { room: areaById().get(area)?.name ?? area }) : t("voice.sat.room_cleared"),
    );
    if (updated) upsertRegistry(updated);
  };
  const missing = computed(() => sats().filter((e) => !entityAreaId(e.entity_id)).length);
  return (
    <Panel>
      <SectionTitle title={t("voice.sat.title")} icon={Speaker} count={sats().length} />
      <p class="mb-3 text-sm text-muted">{t("voice.sat.hint")}</p>
      {missing() > 0 && (
        <p class="mb-3 flex items-center gap-2 rounded-xl bg-warning-soft px-3 py-2 text-sm text-warning-soft-foreground" role="status">
          <Icon icon={TriangleAlert} size={16} />
          {t("voice.sat.missing", { n: missing() })}
        </p>
      )}
      {sats().length === 0 ? (
        <Empty icon={Speaker} title={t("voice.sat.empty_title")} description={t("voice.sat.empty_body")} />
      ) : (
        <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
          <For each={sats()} by={(e) => e.entity_id}>
            {(e) => (
              <li class="flex flex-wrap items-center gap-3 px-4 py-3">
                <div class="min-w-0 flex-1">
                  <p class="truncate font-medium">{entityName(e().entity_id)}</p>
                  <p class="truncate font-mono text-[11px] text-muted">
                    <bdi>{e().entity_id}</bdi>
                  </p>
                </div>
                {!entityAreaId(e().entity_id) && (
                  <Chip size="sm" variant="soft" color="warning">
                    {t("voice.sat.controls_nothing")}
                  </Chip>
                )}
                <Pick
                  class="w-48"
                  aria-label={t("voice.sat.room_of", { name: entityName(e().entity_id) })}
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

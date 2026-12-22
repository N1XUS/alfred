// i18n: strict
// Settings › Voice › Satellites: the room of each voice satellite (ESPHome / HA Voice PE). A satellite acts as a
// restricted user scoped to its own room (docs/voice.md), so one without a room controls nothing.
import { computed } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Chip } from "@rivetjs/ui/chip";
import { Speaker } from "lucide";
import { api } from "../../api/client.ts";
import { areaById, areas, attempt, entityAreaId, entityName, registry, upsertRegistry } from "../../api/store.ts";
import { Empty, Panel } from "../../components/common.tsx";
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
    <Panel
      title={
        <>
          {t("voice.sat.title")}
          <span class="font-normal text-muted">· {sats().length}</span>
        </>
      }
      icon={Speaker}
      description={t("voice.sat.hint")}
    >
      {missing() > 0 && (
        <Alert status="warning" role="status" class="mb-3">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{t("voice.sat.missing", { n: missing() })}</Alert.Description>
          </Alert.Content>
        </Alert>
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

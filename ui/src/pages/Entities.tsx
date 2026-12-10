// Entities: every entity in a searchable, filterable, sortable table. A row opens the detail dialog.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import type { SortDescriptor } from "@rivetjs/cdk/collections/types";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { Chip } from "@rivetjs/ui/chip";
import { Pick } from "../components/Pick.tsx";
import { SearchField } from "@rivetjs/ui/search-field";
import { Switch } from "@rivetjs/ui/switch";
import { Table } from "@rivetjs/ui/table";
import { Boxes } from "lucide";
import { areaById, areas, domainOf, entityAreaId, entityName, registryById } from "../api/store.ts";
import { allStates, entitiesLoaded, entityIds } from "../api/ws.ts";
import { Empty, Loading, PageHeader, FIELD_CLASS, FIELD } from "../components/common.tsx";
import { openEntity } from "../components/entityDialog.ts";
import { formatState, isActive, now, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { entityIcon } from "../lib/icons.ts";
import { route } from "../router.ts";

interface Row {
  id: string;
  name: string;
  domain: string;
  state: string;
  area: string;
  changed: string;
  changedLabel: string;
  active: boolean;
  unavailable: boolean;
  hidden: boolean;
}

export function Entities(_props: Record<string, never> = {}) {
  const query = signal("");
  const domain = signal("");
  // `#/entities?area=<name>` (search palette) starts filtered to that area.
  const area = signal(untrack(() => route().query.get("area")) ?? "");
  const showHidden = signal(false);
  const sort = signal<SortDescriptor | null>({
    column: "name",
    direction: "ascending",
  });

  const rows = computed<Row[]>(() => {
    entityIds();
    now();
    const reg = registryById();
    const byArea = areaById();
    return allStates().map((st) => {
      const aid = entityAreaId(st.entity_id);
      return {
        id: st.entity_id,
        name: entityName(st.entity_id, st),
        domain: domainOf(st.entity_id),
        state: formatState(st),
        area: aid ? (byArea.get(aid)?.name ?? "") : "",
        changed: st.last_changed,
        changedLabel: relativeTime(st.last_changed),
        active: isActive(st),
        unavailable: st.state === "unavailable",
        hidden: !!reg.get(st.entity_id)?.hidden,
      };
    });
  });

  const domains = computed(() => [...new Set(rows().map((r) => r.domain))].sort());
  const domainItems = computed(() => [{ value: "", label: t("devices.entities.all_domains") }, ...domains().map((d) => ({ value: d, label: d }))]);
  const areaItems = computed(() => [
    { value: "", label: t("devices.entities.all_areas") },
    { value: "__none", label: t("devices.entity.no_area") },
    ...areas().map((a) => ({ value: a.name, label: a.name })),
  ]);

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const d = domain();
    const a = area();
    const hid = showHidden();
    const list = rows().filter(
      (r) =>
        (hid || !r.hidden) &&
        (!d || r.domain === d) &&
        (!a || (a === "__none" ? !r.area : r.area === a)) &&
        (!q || r.name.toLowerCase().includes(q) || r.id.includes(q) || r.state.toLowerCase().includes(q)),
    );
    const s = sort();
    if (!s) return list;
    const col = s.column as keyof Row;
    const dir = s.direction === "descending" ? -1 : 1;
    return [...list].sort(
      (x, y) =>
        String(x[col]).localeCompare(String(y[col]), undefined, {
          numeric: true,
        }) * dir,
    );
  });

  return (
    <div>
      <PageHeader title={t("devices.entities.title")} subtitle={t("devices.entities.count", { shown: filtered().length, n: rows().length })} />
      <div class="mb-4 grid gap-3 sm:grid-cols-[1fr_auto_auto] sm:items-end">
        <SearchField class={FIELD_CLASS.searchField} value={query} aria-label={t("devices.entities.search")}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={t("devices.entities.search_placeholder")} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        <Pick variant={FIELD} aria-label={t("devices.entities.domain")} items={domainItems()} value={domain} />
        <Pick variant={FIELD} aria-label={t("devices.entity.area")} items={areaItems()} value={area} />
      </div>
      <div class="mb-4">
        <Switch isSelected={showHidden} size="sm" label={t("devices.entities.show_hidden")} />
      </div>
      {() =>
        !entitiesLoaded() ? (
          <Loading label={t("devices.entities.loading")} />
        ) : !filtered().length ? (
          <Empty icon={Boxes} title={t("devices.entities.no_match")} description={t("devices.entities.no_match_hint")} />
        ) : (
          <Table>
            <Table.ScrollContainer>
              <Table.Content aria-label={t("devices.entities.title")} class="min-w-[640px]" sortDescriptor={sort} onRowAction={(key) => openEntity(String(key))}>
                <Table.Header>
                  <Table.Column allowsSorting isRowHeader id="name">
                    {({ sortDirection }) => <Table.SortableColumnHeader sortDirection={sortDirection}>{t("devices.entities.col_entity")}</Table.SortableColumnHeader>}
                  </Table.Column>
                  <Table.Column allowsSorting id="state">
                    {({ sortDirection }) => <Table.SortableColumnHeader sortDirection={sortDirection}>{t("devices.entity.attr_state")}</Table.SortableColumnHeader>}
                  </Table.Column>
                  <Table.Column allowsSorting id="area">
                    {({ sortDirection }) => <Table.SortableColumnHeader sortDirection={sortDirection}>{t("devices.entity.area")}</Table.SortableColumnHeader>}
                  </Table.Column>
                  <Table.Column allowsSorting id="changed">
                    {({ sortDirection }) => <Table.SortableColumnHeader sortDirection={sortDirection}>{t("devices.entity.attr_last_changed")}</Table.SortableColumnHeader>}
                  </Table.Column>
                </Table.Header>
                <Table.Body items={filtered}>
                  {(row: Row) => (
                    <Table.Row id={row.id} class="cursor-pointer">
                      <Table.Cell>
                        <div class="flex min-w-0 items-center gap-3">
                          <div
                            class={[
                              "flex size-8 shrink-0 items-center justify-center rounded-lg",
                              row.active ? "bg-accent-soft text-accent-soft-foreground" : "bg-default text-muted",
                            ]}
                          >
                            <Icon icon={entityIcon(row.id, undefined, registryById().get(row.id)?.icon)} size={16} />
                          </div>
                          <div class="min-w-0">
                            <p class="truncate font-medium text-foreground">{row.name}</p>
                            <p class="truncate font-mono text-xs text-muted">{row.id}</p>
                          </div>
                        </div>
                      </Table.Cell>
                      <Table.Cell>
                        {row.unavailable ? (
                          <Chip size="sm" color="danger" variant="soft">
                            {t("common.state.unavailable")}
                          </Chip>
                        ) : (
                          <span class={row.active ? "font-medium text-foreground" : "text-muted"}>{row.state}</span>
                        )}
                      </Table.Cell>
                      <Table.Cell>
                        <span class="text-muted">{row.area || "–"}</span>
                      </Table.Cell>
                      <Table.Cell>
                        <span class="text-muted" title={row.changed}>
                          {row.changedLabel}
                        </span>
                      </Table.Cell>
                    </Table.Row>
                  )}
                </Table.Body>
              </Table.Content>
            </Table.ScrollContainer>
          </Table>
        )
      }
    </div>
  );
}

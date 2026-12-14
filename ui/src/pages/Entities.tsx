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
import { entitiesLoaded, entity, entityIds } from "../api/ws.ts";
import { Empty, Loading, PageHeader, FIELD_CLASS, FIELD } from "../components/common.tsx";
import { openEntity } from "../components/entityDialog.ts";
import { formatState, isActive, now, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { entityIcon } from "../lib/icons.ts";
import { route } from "../router.ts";

/** What a row needs that changes rarely (registry, areas, entity ids); live state is read by the cells themselves. */
interface Row {
  id: string;
  name: string;
  domain: string;
  areaId: string;
  area: string;
  hidden: boolean;
}

/** Entity name + id, with the icon tinted while the entity is active (reads only its own state). */
function NameCell(props: { row: Row }) {
  const st = () => entity(props.row.id)();
  return (
    <div class="flex min-w-0 items-center gap-3">
      <div class={["flex size-8 shrink-0 items-center justify-center rounded-lg", isActive(st()) ? "bg-accent-soft text-accent-soft-foreground" : "bg-default text-muted"]}>
        <Icon icon={entityIcon(props.row.id, undefined, registryById().get(props.row.id)?.icon)} size={16} />
      </div>
      <div class="min-w-0">
        <p class="truncate font-medium text-foreground">{props.row.name}</p>
        <p class="truncate font-mono text-xs text-muted">{props.row.id}</p>
      </div>
    </div>
  );
}

function StateCell(props: { id: string }) {
  const st = () => entity(props.id)();
  return (
    <>
      {() =>
        st()?.state === "unavailable" ? (
          <Chip size="sm" color="danger" variant="soft">
            {t("common.state.unavailable")}
          </Chip>
        ) : (
          <span class={isActive(st()) ? "font-medium text-foreground" : "text-muted"}>{formatState(st())}</span>
        )
      }
    </>
  );
}

/** Relative "last changed" time; the only cell that follows the 30 s clock. */
function ChangedCell(props: { id: string }) {
  const changed = () => entity(props.id)()?.last_changed ?? "";
  return (
    <span class="text-muted" title={changed()}>
      {relativeTime(changed(), now())}
    </span>
  );
}

export function Entities(_props: Record<string, never> = {}) {
  const query = signal("");
  const domain = signal("");
  // `#/entities?area=<area id>` (search palette) starts filtered to that area; an older link may carry the area name.
  const area = signal(untrack(() => route().query.get("area")) ?? "");
  const showHidden = signal(false);
  const sort = signal<SortDescriptor | null>({
    column: "name",
    direction: "ascending",
  });

  // Rebuilt when entities are added / removed or the registry / areas change, not on state changes or clock ticks:
  // names fall back to the (untracked) friendly name.
  const rows = computed<Row[]>(() => {
    const reg = registryById();
    const byArea = areaById();
    const out: Row[] = [];
    for (const id of entityIds()) {
      const aid = entityAreaId(id) ?? "";
      out.push({ id, name: untrack(() => entityName(id)), domain: domainOf(id), areaId: aid, area: aid ? (byArea.get(aid)?.name ?? "") : "", hidden: !!reg.get(id)?.hidden });
    }
    return out;
  });

  const domains = computed(() => [...new Set(rows().map((r) => r.domain))].sort());
  const domainItems = computed(() => [{ value: "", label: t("devices.entities.all_domains") }, ...domains().map((d) => ({ value: d, label: d }))]);
  const areaItems = computed(() => [
    { value: "", label: t("devices.entities.all_areas") },
    { value: "__none", label: t("devices.entity.no_area") },
    ...areas().map((a) => ({ value: a.id, label: a.name })),
  ]);
  /** The picked area id (an old `?area=<name>` link resolves to its id once areas load). */
  const areaId = computed(() => {
    const a = area();
    if (!a || a === "__none" || areaById().has(a)) return a;
    return areas().find((x) => x.name === a)?.id ?? a;
  });

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const d = domain();
    const a = areaId();
    const hid = showHidden();
    // Live state is only read (and tracked) when the search or the sort needs it.
    const stateText = (r: Row) => formatState(entity(r.id)());
    const list = rows().filter(
      (r) =>
        (hid || !r.hidden) &&
        (!d || r.domain === d) &&
        (!a || (a === "__none" ? !r.areaId : r.areaId === a)) &&
        (!q || r.name.toLowerCase().includes(q) || r.id.includes(q) || stateText(r).toLowerCase().includes(q)),
    );
    const s = sort();
    if (!s) return list;
    const col = String(s.column);
    const key: (r: Row) => string =
      col === "state" ? stateText : col === "changed" ? (r) => entity(r.id)()?.last_changed ?? "" : col === "area" ? (r) => r.area : col === "id" ? (r) => r.id : (r) => r.name;
    const dir = s.direction === "descending" ? -1 : 1;
    const keyed = list.map((r) => [key(r), r] as const);
    keyed.sort(([x], [y]) => x.localeCompare(y, undefined, { numeric: true }) * dir);
    return keyed.map(([, r]) => r);
  });

  const view = computed(() => (!entitiesLoaded() ? "loading" : !filtered().length ? "empty" : "ready"));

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
      {() => {
        const v = view();
        return untrack(() =>
          v === "loading" ? (
            <Loading label={t("devices.entities.loading")} />
          ) : v === "empty" ? (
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
                          <NameCell row={row} />
                        </Table.Cell>
                        <Table.Cell>
                          <StateCell id={row.id} />
                        </Table.Cell>
                        <Table.Cell>
                          <span class="text-muted">{row.area || "–"}</span>
                        </Table.Cell>
                        <Table.Cell>
                          <ChangedCell id={row.id} />
                        </Table.Cell>
                      </Table.Row>
                    )}
                  </Table.Body>
                </Table.Content>
              </Table.ScrollContainer>
            </Table>
          ),
        );
      }}
    </div>
  );
}

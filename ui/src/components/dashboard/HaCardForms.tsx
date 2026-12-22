// i18n: strict
// Card editor forms for the HA-style cards (docs/dashboard-cards.md): each edits the card signal in place, so fields
// the form does not show (visibility, per-row overrides, element styles) ride along. Used by CardModal.tsx.
import { Icon } from "@rivetjs/kit/icon";
import { untrack, type Signal } from "@rivetjs/reactivity";
import { Alert } from "@rivetjs/ui/alert";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { ShieldAlert } from "lucide";
import { areas, entityName } from "../../api/store.ts";
import type { DashboardCard } from "../../api/types.ts";
import { t } from "../../lib/i18n.ts";
import { badgeIds, badgesFromIds } from "../../lib/visibility.ts";
import { FIELD } from "../common.tsx";
import { NumInput } from "../DateTimeInputs.tsx";
import { EntityField } from "../EntityField.tsx";
import { Pick } from "../Pick.tsx";
import { entityRows, glanceLayout, hoursToShow, iframeUrl, logbookScope, maxItems, pictureElements, safeImageUrl, tapAction, type HaCardType } from "./haCards.ts";
import { PictureElementsEditor } from "./PictureElementsCard.tsx";

type Card = Signal<DashboardCard>;

/** Set (or with `undefined`, remove) top-level fields of the card. */
function patch(card: Card, p: Record<string, unknown>): void {
  const c = { ...card() } as Record<string, unknown>;
  for (const [k, v] of Object.entries(p)) {
    if (v === undefined) delete c[k];
    else c[k] = v;
  }
  card.set(c as DashboardCard);
}

/** Entity rows (ids or `{entity, name?, icon?, tap_action?}`): the list edits ids, overrides of kept rows stay. */
function RowsField(props: { card: Card; label: string; numeric?: boolean }) {
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">{props.label}</span>
      <EntityField
        multiple
        reorder
        strict
        emptyText={t("dashboards.card_modal.no_entities_yet")}
        placeholder={t("dashboards.card_modal.search_placeholder", { example: props.numeric ? "sensor.living_temperature" : "light.kitchen" })}
        value={() => badgeIds(props.card().entities)}
        onChange={(v) => patch(props.card, { entities: badgesFromIds(Array.isArray(v) ? v : [], props.card().entities) })}
      />
    </div>
  );
}

function HoursField(props: { card: Card; max: number }) {
  return (
    <label class="flex flex-col gap-1 text-sm">
      <span class="font-medium">{t("dashboards.ha_card.hours_to_show")}</span>
      <NumInput
        min={1}
        max={props.max}
        aria-label={t("dashboards.ha_card.hours_to_show")}
        value={() => hoursToShow(props.card().hours_to_show, 24, props.max)}
        onChange={(v) => patch(props.card, { hours_to_show: v && v !== 24 ? Math.round(v) : undefined })}
      />
    </label>
  );
}

/** The visual form of an HA-style card. `media-control` edits `oneEntity` (CardModal's single-entity field). */
export function HaCardForm(props: { kind: HaCardType; card: Card; oneEntity: Signal<string> }) {
  const card = props.card;
  if (props.kind === "history-graph")
    return (
      <div class="flex flex-col gap-4">
        <RowsField card={card} label={t("dashboards.card_modal.entities")} numeric />
        <HoursField card={card} max={720} />
        <p class="text-xs text-muted">{t("dashboards.ha_card.history_hint")}</p>
      </div>
    );
  if (props.kind === "logbook") {
    const areaId = () => logbookScope(card()).areas[0] ?? "";
    const setArea = (id: string) => {
      const target = { ...((card().target as Record<string, unknown> | undefined) ?? {}) };
      if (id) target.area_id = id;
      else delete target.area_id;
      patch(card, { target: Object.keys(target).length ? target : undefined });
    };
    return (
      <div class="flex flex-col gap-4">
        <Pick
          variant={FIELD}
          label={t("dashboards.card_modal.room_optional")}
          items={[{ value: "", label: t("dashboards.card_modal.any_room") }, ...areas().map((a) => ({ value: a.id, label: a.name }))]}
          value={areaId()}
          onChange={setArea}
        />
        <RowsField card={card} label={t("dashboards.card_modal.entities_optional")} />
        <div class="grid grid-cols-2 gap-3">
          <HoursField card={card} max={168} />
          <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">{t("dashboards.ha_card.max_items")}</span>
            <NumInput
              min={1}
              max={100}
              aria-label={t("dashboards.ha_card.max_items")}
              value={() => maxItems(card().max_items)}
              onChange={(v) => patch(card, { max_items: v && v !== 10 ? Math.round(v) : undefined })}
            />
          </label>
        </div>
      </div>
    );
  }
  if (props.kind === "glance") {
    const layout = () => glanceLayout(card(), entityRows(card().entities).length);
    const flag = (key: "show_name" | "show_icon" | "show_state") => (v: boolean) => patch(card, { [key]: v ? undefined : false });
    return (
      <div class="flex flex-col gap-4">
        <RowsField card={card} label={t("dashboards.card_modal.entities")} />
        <label class="flex flex-col gap-1 text-sm">
          <span class="font-medium">{t("dashboards.ha_card.columns")}</span>
          <NumInput
            min={1}
            max={12}
            aria-label={t("dashboards.ha_card.columns")}
            placeholder={t("dashboards.ha_card.columns_auto")}
            value={() => (typeof card().columns === "number" ? (card().columns as number) : undefined)}
            onChange={(v) => patch(card, { columns: v ? Math.min(12, Math.max(1, Math.round(v))) : undefined })}
          />
        </label>
        <div class="flex flex-wrap gap-x-6 gap-y-2">
          <Switch isSelected={() => layout().showName} onChange={flag("show_name")} label={t("dashboards.ha_card.show_name")} />
          <Switch isSelected={() => layout().showIcon} onChange={flag("show_icon")} label={t("dashboards.ha_card.show_icon")} />
          <Switch isSelected={() => layout().showState} onChange={flag("show_state")} label={t("dashboards.ha_card.show_state")} />
        </div>
        <Switch
          isSelected={() => tapAction(card().tap_action).action === "toggle"}
          onChange={(v: boolean) => patch(card, { tap_action: v ? { action: "toggle" } : undefined })}
          label={t("dashboards.ha_card.tap_toggles")}
        />
      </div>
    );
  }
  if (props.kind === "picture-elements") return <PictureElementsEditor card={card} />;
  if (props.kind === "media-control")
    return (
      <EntityField
        domains={["media_player"]}
        placeholder={t("dashboards.card_modal.search_placeholder", { example: "media_player.living_room" })}
        value={() => props.oneEntity()}
        onChange={(v) => props.oneEntity.set(typeof v === "string" ? v : "")}
      />
    );
  // iframe
  return (
    <div class="flex flex-col gap-4">
      <TextField
        variant={FIELD}
        label={t("dashboards.ha_card.iframe_url")}
        placeholder="https://grafana.local/d/abc?kiosk"
        defaultValue={untrack(() => String(card().url ?? ""))}
        onChange={(v: string) => patch(card, { url: v.trim() || undefined })}
      />
      <TextField
        variant={FIELD}
        label={t("dashboards.ha_card.aspect_ratio")}
        placeholder="16:9"
        defaultValue={untrack(() => String(card().aspect_ratio ?? ""))}
        onChange={(v: string) => patch(card, { aspect_ratio: v.trim() || undefined })}
        description={t("dashboards.ha_card.aspect_ratio_hint")}
      />
      <Alert status="default">
        <Alert.Indicator>
          <Icon icon={ShieldAlert} size={16} />
        </Alert.Indicator>
        <Alert.Content>
          <Alert.Description class="text-xs">{t("dashboards.ha_card.iframe_trust")}</Alert.Description>
        </Alert.Content>
      </Alert>
    </div>
  );
}

/** Why the card cannot be saved yet (a translated message), or null. */
export function haCardProblem(kind: HaCardType, c: DashboardCard): string | null {
  switch (kind) {
    case "history-graph":
    case "glance":
      return entityRows(c.entities).length ? null : t("dashboards.card_modal.need_entities");
    case "media-control":
      return typeof c.entity === "string" && c.entity.startsWith("media_player.") ? null : t("dashboards.card_modal.need_entity");
    case "iframe":
      return iframeUrl(c.url) ? null : t("dashboards.ha_card.iframe_bad_url");
    case "picture-elements": {
      const hasBg = typeof c.camera_image === "string" || typeof c.image_entity === "string" || !!safeImageUrl(c.image);
      if (!hasBg) return t("dashboards.ha_card.picture_need_background");
      const raw = Array.isArray(c.elements) ? c.elements.length : 0;
      return pictureElements(c.elements).length === raw ? null : t("dashboards.ha_card.element_incomplete");
    }
    default:
      return null;
  }
}

/** One-line editor summary of an HA-style card. */
export function haCardSummary(kind: HaCardType, c: DashboardCard): string {
  const names = (ids: string[]) => {
    const shown = ids.slice(0, 3).map((id) => entityName(id)).join(", ");
    return ids.length > 3 ? t("dashboards.card_modal.names_more", { names: shown, n: ids.length - 3 }) : shown;
  };
  switch (kind) {
    case "history-graph": {
      const ids = entityRows(c.entities).map((r) => r.entity);
      return ids.length ? t("dashboards.card_modal.summary_pair", { a: names(ids), b: t("dashboards.card_modal.last_hours", { n: hoursToShow(c.hours_to_show) }) }) : t("dashboards.card_modal.no_entities");
    }
    case "logbook": {
      const s = logbookScope(c);
      const area = s.areas.map((id) => areas().find((a) => a.id === id)?.name ?? id);
      return [...area, names(s.entities)].filter(Boolean).join(" · ") || t("dashboards.card_modal.everything");
    }
    case "glance": {
      const ids = entityRows(c.entities).map((r) => r.entity);
      return ids.length ? names(ids) : t("dashboards.card_modal.no_entities");
    }
    case "picture-elements":
      return t("dashboards.ha_card.summary_picture", { n: pictureElements(c.elements).length });
    case "media-control":
      return typeof c.entity === "string" && c.entity ? entityName(c.entity) : t("dashboards.kpi.no_entity");
    case "iframe": {
      const u = iframeUrl(c.url);
      if (!u) return t("dashboards.ha_card.iframe_bad_url");
      try {
        return /^https?:/i.test(u) ? new URL(u).host : `/${u}`;
      } catch {
        return u;
      }
    }
  }
}


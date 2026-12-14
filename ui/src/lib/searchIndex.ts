// i18n: strict
// ⌘K search index: a client-side list over what the app already holds (entity states, areas, house rooms,
// automations / scripts / scenes as entities, pages, settings sections, a few commands). Ranked by lib/search.ts.
// No backend call (v2: `/api/search` for bodies / logbook).
import { computed, untrack } from "@rivetjs/reactivity";
import { house } from "../api/house.ts";
import { areaById, areas, domainOf, entityAreaId, entityName, isAdmin } from "../api/store.ts";
import { entity, entityIds } from "../api/ws.ts";
import { pageGroups } from "./nav.ts";
import type { SearchDoc } from "./search.ts";
import { t } from "./i18n.ts";
import { sectionGroups } from "../pages/settings/sections.ts";

/**
 * The index, memoised: rebuilt when entity ids, the registry, areas, rooms, the role or the language change, not per
 * keystroke and not on every state change (names come from the registry or the untracked state; only automations,
 * whose on / off shows in the detail, track their state).
 */
export const searchDocs = computed(buildSearchDocs);

function buildSearchDocs(): SearchDoc[] {
  const byArea = areaById();
  const out: SearchDoc[] = [
    { id: "cmd:new-chat", group: "Commands", label: t("shell.nav.new_chat"), detail: t("shell.search.new_chat_detail"), terms: [t("shell.nav.new_chat"), "new chat", "ask", "assistant"], action: { kind: "command", command: "new-chat" } },
  ];
  for (const id of entityIds()) {
    const domain = domainOf(id);
    const st = domain === "automation" ? entity(id)() : untrack(entity(id));
    if (!st) continue;
    const name = entityName(id, st);
    if (domain === "automation") {
      const aid = st.attributes.id;
      out.push({ id: `e:${id}`, group: "Automations", label: name, detail: st.state === "off" ? t("shell.search.automation_off") : t("shell.search.automation"), terms: [name, id], action: typeof aid === "string" ? { kind: "route", path: `/automations/edit/${encodeURIComponent(aid)}` } : { kind: "entity", entityId: id } });
    } else if (domain === "script" || domain === "scene") {
      out.push({ id: `e:${id}`, group: "Scripts & scenes", label: name, detail: domain === "script" ? t("shell.search.script") : t("shell.search.scene"), terms: [name, id], action: { kind: "entity", entityId: id } });
    } else if (domain !== "persistent_notification") {
      const aid = entityAreaId(id);
      const area = aid ? byArea.get(aid)?.name : undefined;
      out.push({ id: `e:${id}`, group: "Entities", label: name, detail: [id, area].filter(Boolean).join(" · "), terms: [name, id, area ?? ""], action: { kind: "entity", entityId: id } });
    }
  }
  const rooms = house()?.derived?.rooms ?? [];
  for (const r of rooms) out.push({ id: `room:${r.id}`, group: "Rooms", label: r.name, detail: t("shell.search.room"), terms: [r.name], action: { kind: "route", path: `/?room=${encodeURIComponent(r.id)}` } });
  // Areas without a room in the house plan: their entities.
  const roomAreas = new Set(rooms.map((r) => r.area_id).filter(Boolean));
  for (const a of areas()) {
    if (roomAreas.has(a.id)) continue;
    out.push({ id: `area:${a.id}`, group: "Rooms", label: a.name, detail: t("shell.search.area"), terms: [a.name], action: { kind: "route", path: `/entities?area=${encodeURIComponent(a.id)}` } });
  }
  out.push({ id: "page:home", group: "Pages", label: t("shell.nav.home"), terms: [t("shell.nav.home"), "home", "house"], action: { kind: "route", path: "/" } });
  out.push({ id: "page:assistant", group: "Pages", label: t("shell.search.chats"), detail: t("shell.search.chats_detail"), terms: [t("shell.search.chats"), "chats", "conversations", "assistant", "history"], action: { kind: "route", path: "/assistant" } });
  const admin = isAdmin();
  if (admin) out.push({ id: "cmd:add-device", group: "Commands", label: t("shell.add_device.title"), detail: t("shell.add_device.search_detail"), terms: [t("shell.add_device.title"), "add device", "pair", "zigbee", "z-wave", "matter", "discover", "integration"], action: { kind: "command", command: "add-device" } });
  for (const g of pageGroups(admin))
    for (const p of g.items) {
      if (!p.href) continue;
      // old names stay findable: "logbook", "history", "dashboard"
      const extra = p.id === "logbook" ? [t("shell.nav.logbook"), "logbook", "history"] : p.id === "overview" ? ["dashboard", "overview"] : [];
      out.push({ id: `page:${p.id}`, group: "Pages", label: p.label, detail: g.label || undefined, terms: [p.label, p.id, ...extra], action: { kind: "route", path: p.href.replace(/^#/, "") } });
    }
  if (admin) out.push({ id: "page:developer-template", group: "Pages", label: t("shell.search.template_editor"), detail: t("shell.nav.developer"), terms: ["template", "jinja", "render template", "fire event", "set state", "call service"], action: { kind: "route", path: "/developer/template" } });
  out.push({ id: "page:settings", group: "Pages", label: t("shell.nav.settings"), terms: [t("shell.nav.settings"), "settings", "preferences"], action: { kind: "route", path: "/settings" } });
  for (const s of sectionGroups(admin).flatMap((g) => g.items)) out.push({ id: `settings:${s.id}`, group: "Settings", label: s.label, detail: s.hint, terms: [s.label, s.hint], action: { kind: "route", path: `/settings/${s.id}` } });
  return out;
}

// ⌘K search: a client-side index over what the app already holds (entity states, areas, house rooms, automations /
// scripts / scenes as entities, pages, settings sections, a few commands). Ranking: prefix > word start > substring >
// fuzzy (letters in order); groups capped at 5 rows. No backend call (v2: `/api/search` for bodies / logbook).
import { signal } from "@rivetjs/reactivity";
import { house } from "../api/house.ts";
import { areaById, areas, domainOf, entityAreaId, entityName } from "../api/store.ts";
import { allStates } from "../api/ws.ts";
import { ADVANCED_GROUPS } from "./nav.ts";
import { SECTIONS } from "../pages/settings/sections.ts";

export const searchOpen = signal(false);

export type SearchGroup = "Commands" | "Entities" | "Rooms" | "Automations" | "Scripts & scenes" | "Pages" | "Settings";

export interface SearchHit {
  /** Unique key (also the Menu item id). */
  id: string;
  group: SearchGroup;
  label: string;
  detail?: string;
  /** What happens on Enter: a hash route, an entity to open, or a command. */
  action: { kind: "route"; path: string } | { kind: "entity"; entityId: string } | { kind: "command"; command: "new-chat" };
  score: number;
}

const PER_GROUP = 5;
const ORDER: SearchGroup[] = ["Commands", "Entities", "Rooms", "Automations", "Scripts & scenes", "Pages", "Settings"];

function norm(s: string): string {
  return s
    .toLowerCase()
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "");
}

/** 0 = no match; higher is better. */
export function score(query: string, ...fields: (string | undefined)[]): number {
  const q = norm(query.trim());
  if (!q) return 0;
  let best = 0;
  for (const f of fields) {
    if (!f) continue;
    const t = norm(f);
    if (t === q) return 100;
    if (t.startsWith(q)) best = Math.max(best, 80);
    else if (t.split(/[\s._\-/&]+/).some((w) => w.startsWith(q))) best = Math.max(best, 60);
    else if (t.includes(q)) best = Math.max(best, 40);
    else if (q.length >= 3 && subsequence(q, t)) best = Math.max(best, 10);
  }
  return best;
}

function subsequence(q: string, t: string): boolean {
  let i = 0;
  for (const c of t) if (c === q[i] && ++i === q.length) return true;
  return false;
}

interface Doc {
  id: string;
  group: SearchGroup;
  label: string;
  detail?: string;
  terms: string[];
  action: SearchHit["action"];
}

function docs(): Doc[] {
  const byArea = areaById();
  const out: Doc[] = [{ id: "cmd:new-chat", group: "Commands", label: "New chat", detail: "Start a conversation with Alfred", terms: ["new chat", "ask", "assistant"], action: { kind: "command", command: "new-chat" } }];
  for (const st of allStates()) {
    const id = st.entity_id;
    const domain = domainOf(id);
    const name = entityName(id);
    if (domain === "automation") {
      const aid = st.attributes.id;
      out.push({ id: `e:${id}`, group: "Automations", label: name, detail: st.state === "off" ? "Automation · off" : "Automation", terms: [name, id], action: typeof aid === "string" ? { kind: "route", path: `/automations/edit/${encodeURIComponent(aid)}` } : { kind: "entity", entityId: id } });
    } else if (domain === "script" || domain === "scene") {
      out.push({ id: `e:${id}`, group: "Scripts & scenes", label: name, detail: domain === "script" ? "Script" : "Scene", terms: [name, id], action: { kind: "entity", entityId: id } });
    } else if (domain !== "persistent_notification") {
      const aid = entityAreaId(id);
      const area = aid ? byArea.get(aid)?.name : undefined;
      out.push({ id: `e:${id}`, group: "Entities", label: name, detail: [id, area].filter(Boolean).join(" · "), terms: [name, id, area ?? ""], action: { kind: "entity", entityId: id } });
    }
  }
  const rooms = house()?.derived?.rooms ?? [];
  for (const r of rooms) out.push({ id: `room:${r.id}`, group: "Rooms", label: r.name, detail: "Room", terms: [r.name], action: { kind: "route", path: `/?room=${encodeURIComponent(r.id)}` } });
  // Areas without a room in the house plan: their entities.
  const roomAreas = new Set(rooms.map((r) => r.area_id).filter(Boolean));
  for (const a of areas()) {
    if (roomAreas.has(a.id)) continue;
    out.push({ id: `area:${a.id}`, group: "Rooms", label: a.name, detail: "Area", terms: [a.name], action: { kind: "route", path: `/entities?area=${encodeURIComponent(a.name)}` } });
  }
  out.push({ id: "page:home", group: "Pages", label: "Home", terms: ["home", "house"], action: { kind: "route", path: "/" } });
  for (const g of ADVANCED_GROUPS)
    for (const p of g.items) out.push({ id: `page:${p.id}`, group: "Pages", label: p.label, detail: `Advanced · ${g.label}`, terms: [p.label, p.id], action: { kind: "route", path: p.href.replace(/^#/, "") } });
  out.push({ id: "page:settings", group: "Pages", label: "Settings", terms: ["settings", "preferences"], action: { kind: "route", path: "/settings" } });
  for (const s of SECTIONS) out.push({ id: `settings:${s.id}`, group: "Settings", label: s.label, detail: s.hint, terms: [s.label, s.hint], action: { kind: "route", path: `/settings/${s.id}` } });
  return out;
}

/** Ranked hits for `query`, grouped in display order, ≤5 per group. Empty query: pages and commands. */
export function search(query: string): { group: SearchGroup; hits: SearchHit[] }[] {
  const q = query.trim();
  const all = docs();
  const scored: SearchHit[] = q
    ? all.flatMap((d) => {
        // The name ranks first; ids, areas and hints only break ties below it.
        const s = Math.max(score(q, d.label), Math.floor(score(q, ...d.terms) * 0.6));
        return s ? [{ id: d.id, group: d.group, label: d.label, detail: d.detail, action: d.action, score: s }] : [];
      })
    : all.filter((d) => d.group === "Commands" || d.group === "Pages").map((d) => ({ id: d.id, group: d.group, label: d.label, detail: d.detail, action: d.action, score: 1 }));
  return ORDER.map((group) => ({
    group,
    hits: scored
      .filter((h) => h.group === group)
      .sort((a, b) => b.score - a.score || a.label.localeCompare(b.label))
      .slice(0, q ? PER_GROUP : 20),
  })).filter((g) => g.hits.length > 0);
}

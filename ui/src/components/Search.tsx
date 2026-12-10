// ⌘K search palette: entities, rooms, automations, scripts / scenes, pages, settings sections and commands
// (index: lib/searchIndex.ts, ranking + use history: lib/search.ts). Recently / often picked rows rank higher; an empty
// query lists recent picks first. The last row (the first when nothing matches) asks Alfred the query in the chat
// the user is in (Chats page, else the home sheet). Opened by Ctrl K / ⌘K or the top-bar search button (Shell), with
// no open animation; Esc clears the field, then closes.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Command } from "@rivetjs/ui/command";
import { DoorOpen, FileText, History, MessageSquarePlus, ScrollText, Search, Settings, Sparkles, Workflow } from "lucide";
import { entity } from "../api/ws.ts";
import { ask, newChat } from "../lib/chat.ts";
import { entityIcon, type IconData } from "../lib/icons.ts";
import { loadHistory, rank, rememberUse, searchInstant, searchOpen, type SearchGroup, type SearchHit, type UseEntry } from "../lib/search.ts";
import { searchDocs } from "../lib/searchIndex.ts";
import { navigate, route, section } from "../router.ts";
import { openEntity } from "./entityDialog.ts";

const GROUP_ICON: Record<SearchGroup, IconData> = {
  Recent: History,
  Commands: MessageSquarePlus,
  Entities: Sparkles,
  Rooms: DoorOpen,
  Automations: Workflow,
  "Scripts & scenes": ScrollText,
  Pages: FileText,
  Settings: Settings,
};

interface Section {
  id: string;
  heading: string;
  hits: SearchHit[];
}

const ASK_ID = "ask";

function iconFor(h: SearchHit): IconData {
  if (h.id === ASK_ID || h.action.kind === "ask") return Sparkles;
  if (h.action.kind === "entity") return entityIcon(h.action.entityId, entity(h.action.entityId)());
  return GROUP_ICON[h.group];
}

/** Where a question goes: the Chats page when the user is on it, else the home screen (answer sheet). */
function chatSurface(): "assistant" | "home" {
  if (section() === "assistant") return "assistant";
  if (section() !== "" || route().query.has("chat")) navigate("/");
  return "home";
}

export function SearchPalette() {
  const query = signal("");
  const history = signal<UseEntry[]>([]);
  /** Ranking clock: set when the palette opens (decay needs no live tick). */
  const now = signal(0);
  clientEffect(() => {
    history.set(loadHistory());
    now.set(Date.now());
  });
  const groups = computed(() => rank(query(), searchDocs(), history(), now()));
  const sections = computed<Section[]>(() => {
    const q = query().trim();
    const found: Section[] = groups().map((g) => ({ id: `g:${g.group}`, heading: g.group, hits: g.hits }));
    if (!q) return found;
    const askRow: Section = {
      id: "g:ask",
      heading: "Alfred",
      hits: [{ id: ASK_ID, group: "Commands", label: `Ask Alfred: "${q}"`, action: { kind: "ask", query: q }, score: 0 }],
    };
    return found.length ? [...found, askRow] : [askRow];
  });
  const byId = computed(() => new Map(sections().flatMap((s) => s.hits.map((h) => [h.id, h] as const))));

  const askAlfred = (q: string) => {
    newChat();
    const where = chatSurface();
    if (where === "assistant") navigate("/assistant", { replace: true });
    void ask(q);
  };

  const run = (key: string | number) => {
    const id = String(key);
    searchOpen.set(false);
    const hit = byId().get(id);
    if (!hit) return;
    const a = hit.action;
    if (a.kind === "ask") {
      const label = `Ask Alfred: "${a.query}"`;
      rememberUse({ id: `ask:${a.query.toLowerCase()}`, group: "Commands", label, action: a });
      askAlfred(a.query);
      return;
    }
    rememberUse(hit);
    if (a.kind === "route") navigate(a.path);
    else if (a.kind === "entity") openEntity(a.entityId);
    else {
      newChat();
      const where = chatSurface();
      if (where === "assistant") navigate("/assistant", { replace: true });
      requestAnimationFrame(() => document.getElementById(where === "assistant" ? "assistant-input" : "home-composer-input")?.focus());
    }
  };

  return (
    <Command.Backdrop isOpen={searchOpen} variant="blur" class={searchInstant() ? "search-instant" : undefined}>
      <Command.Container size="lg">
        <Command.Dialog aria-label="Search" onInputChange={(v: string) => query.set(v)} filter={() => true}>
          <Command.InputGroup aria-label="Search Alfred">
            <Command.InputGroup.Prefix>
              <Icon icon={Search} size={16} class="text-muted" />
            </Command.InputGroup.Prefix>
            <Command.InputGroup.Input placeholder="Search devices, rooms, automations, pages… or ask Alfred" />
            <Command.InputGroup.ClearButton />
          </Command.InputGroup>
          <Command.List aria-label="Results" items={sections} onAction={run}>
            {(s: Section) => (
              // Command.Group renders its children after the heading (no items renderer): static rows per section.
              <Command.Group id={s.id} heading={s.heading}>
                {s.hits.map((h) => (
                  <Command.Item id={h.id} textValue={h.label} icon={iconFor(h)} description={h.detail}>
                    {h.label}
                  </Command.Item>
                ))}
              </Command.Group>
            )}
          </Command.List>
        </Command.Dialog>
      </Command.Container>
    </Command.Backdrop>
  );
}

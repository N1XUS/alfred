// ⌘K search palette (lib/search.ts ranks the hits): entities, rooms, automations, scripts / scenes, pages, settings
// sections and commands; the last row (the first when nothing matches) asks Alfred the query in the home chat.
// Opened by Ctrl K / ⌘K or the top-bar search button (Shell); Esc clears the field, then closes.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Command } from "@rivetjs/ui/command";
import { DoorOpen, FileText, MessageSquarePlus, ScrollText, Search, Settings, Sparkles, Workflow } from "lucide";
import { entity } from "../api/ws.ts";
import { ask, newChat } from "../lib/chat.ts";
import { entityIcon, type IconData } from "../lib/icons.ts";
import { search, searchOpen, type SearchGroup, type SearchHit } from "../lib/search.ts";
import { navigate, route, section } from "../router.ts";
import { openEntity } from "./entityDialog.ts";

const GROUP_ICON: Record<SearchGroup, IconData> = {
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
  if (h.action.kind === "entity") return entityIcon(h.action.entityId, entity(h.action.entityId)());
  return GROUP_ICON[h.group];
}

function goHome(): void {
  if (section() !== "" || route().query.has("chat")) navigate("/");
}

export function SearchPalette() {
  const query = signal("");
  const groups = computed(() => search(query()));
  const sections = computed<Section[]>(() => {
    const q = query().trim();
    const found: Section[] = groups().map((g) => ({ id: `g:${g.group}`, heading: g.group, hits: g.hits }));
    if (!q) return found;
    const askRow: Section = {
      id: "g:ask",
      heading: "Assistant",
      hits: [{ id: ASK_ID, group: "Commands", label: `Ask Alfred: "${q}"`, action: { kind: "command", command: "new-chat" }, score: 0 }],
    };
    return found.length ? [...found, askRow] : [askRow];
  });
  const byId = computed(() => new Map(sections().flatMap((s) => s.hits.map((h) => [h.id, h] as const))));

  const run = (key: string | number) => {
    const id = String(key);
    const q = query().trim();
    searchOpen.set(false);
    if (id === ASK_ID) {
      newChat();
      goHome();
      void ask(q);
      return;
    }
    const hit = byId().get(id);
    if (!hit) return;
    const a = hit.action;
    if (a.kind === "route") navigate(a.path);
    else if (a.kind === "entity") openEntity(a.entityId);
    else {
      newChat();
      goHome();
      requestAnimationFrame(() => document.getElementById("home-composer-input")?.focus());
    }
  };

  return (
    <Command.Backdrop isOpen={searchOpen} variant="blur">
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
                  <Command.Item id={h.id} textValue={h.label} icon={h.id === ASK_ID ? Sparkles : iconFor(h)} description={h.detail}>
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

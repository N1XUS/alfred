// Settings › System tabs and which tab holds each deep-linked panel (`#/settings/system/<tab or panel>`). No imports,
// so it is unit-tested under Node (systemTabs.test.ts).

export const SYSTEM_TABS = ["overview", "backups", "updates", "advanced"] as const;
export type SystemTab = (typeof SYSTEM_TABS)[number];

/** Panel anchors (`settings-<panel>` element ids) → the tab they live on. Links come from repairs (crates/alfred/src/repairs.rs) and the UI. */
const PANEL_TAB: Record<string, SystemTab> = {
  repairs: "overview",
  logs: "overview",
  backups: "backups",
  update: "updates",
  firmware: "updates",
  https: "updates",
  resources: "advanced",
  terminal: "advanced",
  reset: "advanced",
};

/** Tabs a user sees: Advanced (dashboard resources, terminal, factory reset) is the owner's. */
export function visibleTabs(owner: boolean): SystemTab[] {
  return SYSTEM_TABS.filter((t) => owner || t !== "advanced");
}

/** The tab for a URL segment (a tab id or a panel anchor), or null when it names neither or a tab the user can't see. */
export function tabFor(segment: string | undefined, owner: boolean): SystemTab | null {
  if (!segment) return null;
  const tab = (SYSTEM_TABS as readonly string[]).includes(segment) ? (segment as SystemTab) : PANEL_TAB[segment];
  return tab && visibleTabs(owner).includes(tab) ? tab : null;
}

/** The hash that keeps a tab across reloads (the overview is the section's own URL). */
export function tabHash(tab: SystemTab): string {
  return tab === "overview" ? "#/settings/system" : `#/settings/system/${tab}`;
}

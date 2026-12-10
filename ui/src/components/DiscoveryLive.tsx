// Keeps the shared "Discovered" list (nav badge + Integrations page) current: loads it once connected as an admin and
// re-fetches on every `discovery_updated` event. Re-subscribes after each reconnect. Renders nothing.
import { clientEffect } from "@rivetjs/runtime/dom";
import { isAdmin } from "../api/store.ts";
import { discovered, refreshDiscovered } from "../api/discovery.ts";
import { onHubEvent } from "./live.tsx";

export function DiscoveryLive() {
  clientEffect(() => {
    if (!isAdmin()) discovered.set(null);
  });
  onHubEvent("discovery_updated", () => void refreshDiscovered(), { refresh: true, when: isAdmin });
  return null;
}

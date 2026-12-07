// Keeps the shared "Discovered" list (nav badge + Integrations page) current: loads it once connected as an admin and
// re-fetches on every `discovery_updated` event. Re-subscribes after each reconnect. Renders nothing.
import { clientEffect } from "@rivetjs/runtime/dom";
import { isAdmin } from "../api/store.ts";
import { connection, subscribeEvents } from "../api/ws.ts";
import { discovered, refreshDiscovered } from "../api/discovery.ts";

export function DiscoveryLive() {
  clientEffect(() => {
    if (connection() !== "connected" || !isAdmin()) {
      if (!isAdmin()) discovered.set(null);
      return;
    }
    void refreshDiscovered();
    return subscribeEvents("discovery_updated", () => void refreshDiscovered());
  });
  return null;
}

import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { LocateFixed } from "lucide";
import { canLocate, parseCoords } from "../lib/geo.ts";

/**
 * "Use my location" when the browser allows it (HTTPS / localhost). Over plain http on the
 * LAN browsers refuse geolocation, so instead explain how to paste coordinates or a map link
 * into the Latitude field; a pasted pair is split into latitude + longitude automatically.
 */
export function LocateButton(props: { lat: Signal<string>; lon: Signal<string>; size?: "sm" | "md"; variant?: "secondary" | "tertiary"; isDisabled?: boolean }) {
  const secure = signal(true);
  const locating = signal(false);

  clientEffect(() => {
    secure.set(canLocate());
  });

  // "56.95, 24.10" or a map link pasted into Latitude → both fields.
  clientEffect(() => {
    const raw = props.lat();
    const c = parseCoords(raw);
    if (c && raw.trim() !== String(c.lat)) {
      untrack(() => {
        props.lat.set(c.lat.toFixed(5));
        props.lon.set(c.lon.toFixed(5));
      });
    }
  });

  const locate = () => {
    locating.set(true);
    navigator.geolocation.getCurrentPosition(
      (p) => {
        props.lat.set(p.coords.latitude.toFixed(5));
        props.lon.set(p.coords.longitude.toFixed(5));
        locating.set(false);
      },
      (e) => {
        locating.set(false);
        toast.warning("Could not get your location", { description: e.message });
      },
      { timeout: 10_000 },
    );
  };

  return secure() ? (
    <Button size={props.size ?? "md"} variant={props.variant ?? "secondary"} class="self-start" isPending={locating()} isDisabled={props.isDisabled} onPress={locate}>
      <Icon icon={LocateFixed} size={props.size === "sm" ? 14 : 16} />
      Use my location
    </Button>
  ) : (
    <p class="text-sm text-muted">
      Your browser shares location only over HTTPS. Paste coordinates or a map link into Latitude — e.g. right-click your house on{" "}
      <a class="text-accent underline" href="https://www.openstreetmap.org" target="_blank" rel="noopener noreferrer">
        OpenStreetMap
      </a>{" "}
      → "Show address", or copy them from Google Maps. Town-level precision is enough.
    </p>
  );
}

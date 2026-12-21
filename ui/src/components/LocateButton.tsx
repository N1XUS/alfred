// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { LocateFixed, ShieldCheck } from "lucide";
import { canLocate, parseCoords } from "../lib/geo.ts";
import { t } from "../lib/i18n.ts";

/**
 * "Use my location" when the browser allows it (HTTPS / localhost). Over plain http on the
 * LAN browsers refuse geolocation, so instead explain how to paste coordinates or a map link
 * into the Latitude field; a pasted pair is split into latitude + longitude automatically.
 */
export function LocateButton(props: {
  lat: Signal<string>;
  lon: Signal<string>;
  size?: "sm" | "md";
  variant?: "secondary" | "tertiary";
  isDisabled?: boolean;
  /** Over plain http: also offer to switch to a secure connection (first-run setup). */
  onSecure?: () => void;
}) {
  // Unknown until the browser answers: start with the paste hint, never with a button that cannot work.
  const secure = signal(false);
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
        toast.warning(t("settings.locate.failed"), { description: e.message });
      },
      { timeout: 10_000 },
    );
  };

  // A function child: the component body runs once, so a bare `return secure() ? … : …` would keep the first answer
  // (the button) even after the check below finds a plain-http page.
  return (
    <>
      {() =>
        secure() ? (
          <Button size={props.size ?? "md"} variant={props.variant ?? "secondary"} class="self-start" isPending={locating()} isDisabled={props.isDisabled} onPress={locate}>
            <Icon icon={LocateFixed} size={props.size === "sm" ? 14 : 16} />
            {t("settings.locate.use_mine")}
          </Button>
        ) : (
          <div class="flex flex-col items-start gap-2">
            <p class="text-sm text-muted">
              {t("settings.locate.https_only")}{" "}
              <a class="text-accent underline" href="https://www.openstreetmap.org" target="_blank" rel="noopener noreferrer">
                {t("settings.locate.open_map")}
              </a>
            </p>
            {props.onSecure && (
              <Button size="sm" variant="tertiary" isDisabled={props.isDisabled} onPress={() => props.onSecure?.()}>
                <Icon icon={ShieldCheck} size={14} />
                {t("settings.locate.switch_secure")}
              </Button>
            )}
          </div>
        )
      }
    </>
  );
}

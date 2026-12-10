// i18n: strict
// Settings → System: local HTTPS with the hub's own certificate authority. Shows the HTTPS addresses, the CA download and
// per-platform steps to trust it once (then the microphone, "Use my location" and the app install work on the LAN).
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { CircleCheck, Download, ExternalLink, ShieldCheck } from "lucide";
import { api } from "../api/client.ts";
import type { TlsStatus } from "../api/types.ts";
import { formatCalendarDate } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { Panel } from "./common.tsx";

type Platform = "ios" | "mac" | "android" | "windows" | "linux";

/** Trust steps per platform: catalog keys (translated at render). */
const STEPS: Record<Platform, string[]> = {
  ios: ["admin.https.steps.ios_1", "admin.https.steps.ios_2", "admin.https.steps.ios_3"],
  mac: ["admin.https.steps.mac_1", "admin.https.steps.mac_2", "admin.https.steps.mac_3"],
  android: ["admin.https.steps.android_1", "admin.https.steps.android_2", "admin.https.steps.android_3"],
  windows: ["admin.https.steps.windows_1", "admin.https.steps.windows_2", "admin.https.steps.windows_3"],
  linux: ["admin.https.steps.linux_1", "admin.https.steps.linux_2", "admin.https.steps.linux_3"],
};

function guessPlatform(): Platform {
  const ua = navigator.userAgent;
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return "ios";
  if (/Android/.test(ua)) return "android";
  if (/Mac OS X|Macintosh/.test(ua)) return "mac";
  if (/Windows/.test(ua)) return "windows";
  return "linux";
}

/** A `YYYY-MM-DD` calendar date from the hub in the reader's language (the input itself when unparsable). */
function day(s: string | undefined): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s ?? "");
  return m ? formatCalendarDate(new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])), { dateStyle: "medium" }) : (s ?? "");
}

export function HttpsPanel() {
  const status = signal<TlsStatus | null>(null);
  const secure = signal(false);
  const here = signal("");
  const platform = signal<string | number | null>("mac");

  clientEffect(() => {
    secure.set(location.protocol === "https:");
    platform.set(guessPlatform());
    api
      .tlsStatus()
      .then((s) => {
        status.set(s);
        // The HTTPS address for the host this page was opened with (alfred.local, the IP, …).
        if (s.enabled && location.protocol !== "https:") {
          const h = location.hostname.includes(":") ? `[${location.hostname}]` : location.hostname;
          here.set(`https://${h}:${s.port}${location.pathname}${location.hash}`);
        }
      })
      .catch(() => status.set({ enabled: false }));
  });

  return (
    <Panel>
      <h2 class="mb-1 flex items-center gap-2 font-semibold">
        <Icon icon={ShieldCheck} size={16} />
        {t("admin.https.title")}
      </h2>
      <p class="mb-3 text-sm text-muted">{t("admin.https.intro")}</p>
      {() =>
        !status() ? null : !status()!.enabled ? (
          <p class="text-sm text-muted">{t("admin.https.off")}</p>
        ) : (
          <div class="flex flex-col gap-3">
            {secure() ? (
              <p class="flex items-center gap-1.5 text-sm text-success">
                <Icon icon={CircleCheck} size={14} />
                {t("admin.https.secure")}
              </p>
            ) : (
              here() && (
                <div class="flex flex-wrap items-center gap-2">
                  <Button variant="primary" size="sm" onPress={() => (location.href = here())}>
                    <Icon icon={ExternalLink} size={14} />
                    {t("admin.https.open")}
                  </Button>
                  <span class="text-xs text-muted">{t("admin.https.open_hint")}</span>
                </div>
              )
            )}
            <div class="flex flex-wrap items-center gap-2">
              <Button variant="secondary" size="sm" onPress={() => (location.href = "api/tls/ca.crt")}>
                <Icon icon={Download} size={14} />
                {t("admin.https.download")}
              </Button>
              <span class="text-xs text-muted">{status()!.ca_name}</span>
            </div>
            <Segment aria-label={t("admin.https.device")} size="sm" selectedKey={platform}>
              {/* i18n-ignore: platform names */}
              <Segment.Item id="ios">iPhone / iPad</Segment.Item>
              {/* i18n-ignore */}
              <Segment.Item id="mac">Mac</Segment.Item>
              {/* i18n-ignore */}
              <Segment.Item id="android">Android</Segment.Item>
              {/* i18n-ignore */}
              <Segment.Item id="windows">Windows</Segment.Item>
              {/* i18n-ignore */}
              <Segment.Item id="linux">Linux</Segment.Item>
            </Segment>
            <ol class="list-decimal space-y-1 ps-5 text-sm">{() => STEPS[platform() as Platform].map((key) => <li>{t(key)}</li>)}</ol>
            <Alert status="default">
              <Alert.Content>
                <Alert.Description class="text-xs">
                  {t("admin.https.fingerprint_hint")}
                  <code class="mt-1 block break-all font-mono text-[11px]" dir="ltr">
                    {status()!.ca_fingerprint_sha256}
                  </code>
                </Alert.Description>
              </Alert.Content>
            </Alert>
            <div class="text-xs text-muted">
              {t("admin.https.addresses", { list: (status()!.urls ?? []).join(" · ") })}
              <br />
              {t("admin.https.validity", { cert: day(status()!.cert_expires), ca: day(status()!.ca_expires) })}
            </div>
          </div>
        )
      }
    </Panel>
  );
}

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
import { Panel } from "./common.tsx";

type Platform = "ios" | "mac" | "android" | "windows" | "linux";

const STEPS: Record<Platform, string[]> = {
  ios: [
    "Open this page in Safari on the iPhone or iPad and tap Download certificate, then Allow.",
    "Open Settings → General → VPN & Device Management, tap the Alfred profile and Install.",
    "Open Settings → General → About → Certificate Trust Settings and turn on full trust for the Alfred Local CA.",
  ],
  mac: [
    "Download the certificate and open it: Keychain Access adds it to the login keychain.",
    "In Keychain Access, double-click “Alfred Local CA”, open Trust and set “When using this certificate” to Always Trust.",
    "Firefox keeps its own list: Settings → Privacy & Security → Certificates → View Certificates → Authorities → Import.",
  ],
  android: [
    "Download the certificate on the phone.",
    "Open Settings → Security → Encryption & credentials → Install a certificate → CA certificate, and pick the downloaded file.",
    "Chrome uses it right away. Some apps ignore user-installed certificates; browsers do not.",
  ],
  windows: [
    "Download the certificate and open it, then choose Install Certificate → Current User.",
    "Choose “Place all certificates in the following store” → Trusted Root Certification Authorities, then Finish.",
    "Restart the browser. Firefox: Settings → Privacy & Security → Certificates → Import.",
  ],
  linux: [
    "Chrome / Chromium: Settings → Privacy and security → Security → Manage certificates → Authorities → Import.",
    "Firefox: Settings → Privacy & Security → Certificates → View Certificates → Authorities → Import.",
    "System-wide (Debian/Ubuntu): copy it to /usr/local/share/ca-certificates/alfred.crt and run sudo update-ca-certificates.",
  ],
};

function guessPlatform(): Platform {
  const ua = navigator.userAgent;
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return "ios";
  if (/Android/.test(ua)) return "android";
  if (/Mac OS X|Macintosh/.test(ua)) return "mac";
  if (/Windows/.test(ua)) return "windows";
  return "linux";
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
        Secure access (HTTPS)
      </h2>
      <p class="mb-3 text-sm text-muted">
        Browsers allow the microphone and “Use my location” only on secure pages. The hub has its own certificate authority: trust it once on each device,
        then open Alfred over HTTPS.
      </p>
      {() =>
        !status() ? null : !status()!.enabled ? (
          <p class="text-sm text-muted">HTTPS is off on this hub (http.https_port = 0 in alfred.toml).</p>
        ) : (
          <div class="flex flex-col gap-3">
            {secure() ? (
              <p class="flex items-center gap-1.5 text-sm text-success">
                <Icon icon={CircleCheck} size={14} />
                This page is on a secure connection.
              </p>
            ) : (
              here() && (
                <div class="flex flex-wrap items-center gap-2">
                  <Button variant="primary" size="sm" onPress={() => (location.href = here())}>
                    <Icon icon={ExternalLink} size={14} />
                    Open over HTTPS
                  </Button>
                  <span class="text-xs text-muted">after trusting the certificate below; otherwise the browser shows a warning.</span>
                </div>
              )
            )}
            <div class="flex flex-wrap items-center gap-2">
              <Button variant="secondary" size="sm" onPress={() => (location.href = "api/tls/ca.crt")}>
                <Icon icon={Download} size={14} />
                Download certificate
              </Button>
              <span class="text-xs text-muted">{status()!.ca_name}</span>
            </div>
            <Segment aria-label="Device" size="sm" selectedKey={platform}>
              <Segment.Item id="ios">iPhone / iPad</Segment.Item>
              <Segment.Item id="mac">Mac</Segment.Item>
              <Segment.Item id="android">Android</Segment.Item>
              <Segment.Item id="windows">Windows</Segment.Item>
              <Segment.Item id="linux">Linux</Segment.Item>
            </Segment>
            <ol class="list-decimal space-y-1 pl-5 text-sm">
              {() => STEPS[platform() as Platform].map((s) => <li>{s}</li>)}
            </ol>
            <Alert status="default">
              <Alert.Content>
                <Alert.Description class="text-xs">
                  This certificate can only vouch for local names (.local, .lan, .home.arpa) and private addresses, never for public websites. Before
                  trusting it, check that the SHA-256 fingerprint your device shows matches:
                  <code class="mt-1 block break-all font-mono text-[11px]">{status()!.ca_fingerprint_sha256}</code>
                </Alert.Description>
              </Alert.Content>
            </Alert>
            <div class="text-xs text-muted">
              Addresses: {(status()!.urls ?? []).join(" · ")}
              <br />
              Server certificate renews itself (next by {status()!.cert_expires}); the authority is valid until {status()!.ca_expires}.
            </div>
          </div>
        )
      }
    </Panel>
  );
}

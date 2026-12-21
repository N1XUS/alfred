// i18n: strict
// Trusting the hub's certificate on this device, then switching to its HTTPS address: the body shared by the
// first-run "Secure connection" step (pages/Auth.tsx) and the "Next step" sheet after setup (SetupSheet.tsx).
// The caller supplies the HTTPS address to open and whatever goes below (skip / not now).
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { Download, ExternalLink, ShieldCheck } from "lucide";
import { t } from "../lib/i18n.ts";
import { guessPlatform, type Platform, TRUST_STEPS } from "../lib/secureSetup.ts";

/** `hint`: the note under the button (already translated); first-run setup says what comes along to the secure address. */
export function SecureTrust(props: { target: () => string; hint?: string }) {
  const platform = signal<string | number | null>("mac");
  const probe = signal<"idle" | "checking" | "failed">("idle");

  clientEffect(() => {
    platform.set(guessPlatform(navigator.userAgent, navigator.maxTouchPoints));
  });

  /**
   * Check that this device already trusts the hub's certificate before leaving: an untrusted certificate (or a blocked
   * port) makes a request fail outright, while the page itself would only show the browser's warning. A failed check
   * does not block: "Open anyway" still goes.
   */
  const continueSecure = async () => {
    if (probe() === "checking") return;
    probe.set("checking");
    const target = props.target();
    try {
      await fetch(new URL("api/health", target.split("#")[0]), { mode: "no-cors", cache: "no-store", credentials: "omit", signal: AbortSignal.timeout(6000) });
      window.location.href = target;
    } catch {
      probe.set("failed");
    }
  };

  return (
    <>
      <section class="flex flex-col gap-3" aria-labelledby="secure-trust">
        <h2 id="secure-trust" class="text-sm font-medium">
          {t("auth.onboarding.secure_trust_title")}
        </h2>
        <p class="text-xs text-muted">{t("auth.onboarding.secure_trust_hint")}</p>
        <Button variant="secondary" size="sm" class="self-start" onPress={() => (window.location.href = "api/tls/ca.crt")}>
          <Icon icon={Download} size={14} />
          {t("admin.https.download")}
        </Button>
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
        <ol class="list-decimal space-y-1 ps-5 text-sm">{() => TRUST_STEPS[platform() as Platform].map((key) => <li>{t(key)}</li>)}</ol>
      </section>
      <section class="flex flex-col gap-2" aria-labelledby="secure-open">
        <h2 id="secure-open" class="text-sm font-medium">
          {t("auth.onboarding.secure_open_title")}
        </h2>
        {() =>
          probe() === "failed" && (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Description>{t("auth.onboarding.secure_not_trusted")}</Alert.Description>
              </Alert.Content>
            </Alert>
          )
        }
        <Button variant="primary" class="w-full" isPending={probe() === "checking"} onPress={() => void continueSecure()}>
          <Icon icon={ShieldCheck} size={16} />
          {t("auth.onboarding.secure_continue")}
        </Button>
        {() =>
          probe() === "failed" && (
            <Button variant="ghost" size="sm" class="self-center" onPress={() => (window.location.href = props.target())}>
              <Icon icon={ExternalLink} size={14} />
              {t("auth.onboarding.secure_open_anyway")}
            </Button>
          )
        }
        <p class="text-xs text-muted">{props.hint ?? t("auth.onboarding.secure_warning_hint")}</p>
      </section>
    </>
  );
}

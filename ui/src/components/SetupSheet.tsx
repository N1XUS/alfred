// i18n: strict
// The setup journey's one sheet (docs/journey.md): finishes a step in place with the pieces Settings already has —
// the house import / interview (HousePrompt), the home location fields (LocateButton + lat/lon, as Settings ›
// General), the zones editor (ZonesSection), a compact AI provider form (same /api/ai calls as Settings ›
// Assistant) and the phone pairing dialog (AddPhone). Opened from the Home "Next step" card and the chat's setup
// card through lib/journey.ts; the Shell mounts it on first use. Done = the hub says so on the next read.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowRight, CircleCheck, MessageCircleQuestion } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { restartInterview } from "../api/interview.ts";
import { attempt, config, isAdmin } from "../api/store.ts";
import type { AiConfig, AiProvider } from "../api/types.ts";
import { setupDone, setupOpen, setupStep, type StepId } from "../lib/journey.ts";
import { t } from "../lib/i18n.ts";
import { httpsHomeUrl } from "../lib/secureSetup.ts";
import { navigate } from "../router.ts";
import { PROVIDERS } from "../pages/settings/Ai.tsx";
import { AddPhone } from "../pages/settings/Phones.tsx";
import { ZonesSection } from "../pages/settings/Zones.tsx";
import { FIELD } from "./common.tsx";
import { HousePrompt } from "./house/HouseImport.tsx";
import { LocateButton } from "./LocateButton.tsx";
import { SecureTrust } from "./SecureTrust.tsx";
import { Pick } from "./Pick.tsx";
import { stepTitle } from "./setupSteps.ts";

export function SetupSheet() {
  return (
    <>
      {() => {
        const step = setupStep();
        if (!setupOpen() || !step) return null;
        // The phone step is the pairing dialog itself (it opens on mount and closes the step when it closes).
        if (step === "phone") return untrack(() => <AddPhone bare onClosed={setupDone} />);
        return untrack(() => <StepModal step={step} />);
      }}
    </>
  );
}

function StepModal(props: { step: Exclude<StepId, "phone"> }) {
  const s = props.step;
  return (
    <Modal.Content isOpen={setupOpen} size={s === "zones" || s === "house" ? "lg" : "md"} scroll="inside">
      <Modal.Header>
        <Modal.Heading>{stepTitle(s)}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4 pb-2">
        {s === "home_location" ? (
          <LocationStep />
        ) : s === "ai" ? (
          <AiStep />
        ) : s === "zones" ? (
          <ZonesStep />
        ) : s === "secure_connection" ? (
          <SecureStep />
        ) : (
          <HouseStep />
        )}
      </Modal.Body>
    </Modal.Content>
  );
}

// ---------- secure connection ----------

/** The first-run secure step after setup: trust the certificate on this device, then Home on the HTTPS address. */
function SecureStep() {
  const port = signal<number | null | undefined>(undefined);
  clientEffect(() => {
    api
      .tlsStatus()
      .then((st) => port.set(st.enabled && st.port ? st.port : null))
      .catch(() => port.set(null));
  });
  const target = () => httpsHomeUrl(window.location.hostname, port() ?? 8443, window.location.pathname);
  return (
    <>
      <p class="text-sm text-muted">{t("home.journey.secure_connection.sheet_intro")}</p>
      {() =>
        port() === undefined ? null : port() === null ? (
          <Alert status="warning">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{t("home.journey.secure_connection.unavailable")}</Alert.Description>
            </Alert.Content>
          </Alert>
        ) : (
          untrack(() => <SecureTrust target={target} hint={t("home.journey.secure_connection.warning_hint")} />)
        )
      }
      <div class="flex justify-end border-t border-separator pt-3">
        <Button variant="secondary" size="sm" onPress={() => setupOpen.set(false)}>
          {t("home.common.not_now")}
        </Button>
      </div>
    </>
  );
}

// ---------- house ----------

function HouseStep() {
  const busy = signal(false);
  const interview = async () => {
    if (await attempt(() => restartInterview(), t("home.journey.failed"), undefined, busy)) {
      setupDone();
      navigate("/");
    }
  };
  return (
    <>
      <HousePrompt variant="card" />
      <div class="flex flex-wrap items-center justify-between gap-2 border-t border-separator pt-3">
        <Button variant="ghost" size="sm" isPending={busy()} onPress={interview}>
          <Icon icon={MessageCircleQuestion} size={16} />
          {t("home.journey.house.interview")}
        </Button>
        <Button variant="secondary" size="sm" onPress={setupDone}>
          {t("common.action.done")}
        </Button>
      </div>
    </>
  );
}

// ---------- home location ----------

function LocationStep() {
  const c = untrack(config);
  // The onboarding placeholder is not a location: start empty until someone confirmed one.
  const lat = signal(c?.location_confirmed ? String(c.latitude) : "");
  const lon = signal(c?.location_confirmed ? String(c.longitude) : "");
  const saving = signal(false);
  const save = async () => {
    const la = Number(lat().trim().replace(",", "."));
    const lo = Number(lon().trim().replace(",", "."));
    if (!lat().trim() || !lon().trim()) return void toast.danger(t("settings.general.need_coords"));
    if (!Number.isFinite(la) || la < -90 || la > 90 || !Number.isFinite(lo) || lo < -180 || lo > 180 || (la === 0 && lo === 0))
      return void toast.danger(t("settings.general.coords_range"));
    const next = await attempt(() => api.patchConfig({ latitude: la, longitude: lo }), t("settings.general.save_failed"), t("settings.general.saved"), saving);
    if (next) {
      config.set(next);
      setupDone();
    }
  };
  return (
    <>
      <p class="text-sm text-muted">{t("home.journey.home_location.sheet_hint")}</p>
      <div class="grid gap-3 sm:grid-cols-2">
        <TextField variant={FIELD} label={t("settings.general.latitude")} value={lat} inputMode="decimal" />
        <TextField variant={FIELD} label={t("settings.general.longitude")} value={lon} inputMode="decimal" />
      </div>
      <div class="flex flex-wrap items-center justify-between gap-2">
        <LocateButton lat={lat} lon={lon} size="sm" />
        <Button variant="primary" isPending={saving()} isDisabled={!isAdmin()} onPress={save}>
          {t("home.journey.home_location.save")}
        </Button>
      </div>
    </>
  );
}

// ---------- zones ----------

function ZonesStep() {
  return (
    <>
      <ZonesSection compact />
      <div class="flex justify-end border-t border-separator pt-3">
        <Button variant="primary" onPress={setupDone}>
          {t("common.action.done")}
        </Button>
      </div>
    </>
  );
}

// ---------- AI provider ----------

/** The two cloud providers a key is enough for; Ollama, models, limits and permissions stay in Settings › Assistant. */
const QUICK: AiProvider[] = ["anthropic", "openai"];

function AiStep() {
  const cfg = signal<AiConfig | null>(null);
  const provider = signal<string>("anthropic");
  const key = signal("");
  const testing = signal(false);
  const saving = signal(false);
  /** Last test: models found, or the error (never the key). */
  const result = signal<{ ok: true; n: number } | { ok: false; error: string } | null>(null);
  clientEffect(() => {
    void api.aiConfig().then(
      (c) => {
        cfg.set(c);
        if (QUICK.includes(c.provider)) provider.set(c.provider);
      },
      () => cfg.set(null),
    );
  });
  const keySaved = computed(() => !!cfg()?.api_key_set && cfg()?.provider === provider());
  const canTest = computed(() => !!key().trim() || keySaved());

  /** Lists the provider's models with the typed key (or the saved one): the cheapest real check of a key. */
  const test = async (): Promise<boolean> => {
    result.set(null);
    testing.set(true);
    try {
      const r = await api.aiModels({ provider: provider(), ...(key().trim() ? { api_key: key().trim() } : {}) });
      result.set({ ok: true, n: r.models.length });
      return true;
    } catch (err) {
      result.set({ ok: false, error: errorMessage(err) });
      return false;
    } finally {
      testing.set(false);
    }
  };

  const save = async () => {
    const base = cfg();
    if (!base) return;
    const p = provider() as AiProvider;
    // A provider switch takes that provider's small default model; the same provider keeps the chosen one.
    const model = base.provider === p && base.model ? base.model : (PROVIDERS.find((x) => x.value === p)?.model ?? "");
    const typed = key().trim();
    if (typed && !(await test())) return;
    const next = await attempt(
      () => api.saveAiConfig({ ...base, provider: p, model, base_url: base.provider === p ? (base.base_url ?? "") : "", ...(typed ? { api_key: typed } : {}) }),
      t("admin.ai.save_failed"),
      undefined,
      saving,
    );
    if (!next) return;
    key.set("");
    cfg.set(next);
    // Check the saved settings once more (the hub remembers it for the journey), then close.
    if (await test()) {
      toast.success(t("home.journey.ai.connected"));
      setupDone();
    }
  };

  return (
    <>
      <p class="text-sm text-muted">{t("home.journey.ai.sheet_hint")}</p>
      <Pick
        label={t("admin.ai.provider")}
        items={PROVIDERS.filter((p) => QUICK.includes(p.value)).map((p) => ({ value: p.value, label: p.label }))}
        value={provider}
        onChange={() => result.set(null)}
      />
      <TextField
        variant={FIELD}
        label={t("admin.ai.api_key")}
        type="password"
        value={key}
        autoComplete="off"
        placeholder={keySaved() ? t("admin.ai.api_key_saved_placeholder") : t("admin.ai.api_key_placeholder")}
        description={keySaved() ? t("admin.ai.api_key_saved_hint") : t("admin.ai.api_key_hint")}
        onInput={() => result.set(null)}
      />
      {() => {
        const r = result();
        return r
          ? untrack(() => (
              <Alert status={r.ok ? "success" : "danger"}>
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Description>{r.ok ? t("home.journey.ai.test_ok", { n: r.n }) : t("home.journey.ai.test_failed", { error: r.error })}</Alert.Description>
                </Alert.Content>
              </Alert>
            ))
          : null;
      }}
      <div class="flex flex-wrap items-center justify-between gap-2">
        <Button
          variant="ghost"
          size="sm"
          onPress={() => {
            setupOpen.set(false);
            navigate("/settings/assistant");
          }}
        >
          {t("home.journey.ai.more")}
          <Icon icon={ArrowRight} size={14} class="rtl:-scale-x-100" />
        </Button>
        <div class="flex gap-2">
          <Button variant="secondary" isPending={testing() && !saving()} isDisabled={!canTest() || saving()} onPress={() => void test()}>
            <Icon icon={CircleCheck} size={16} />
            {t("home.journey.ai.test")}
          </Button>
          <Button variant="primary" isPending={saving()} isDisabled={!isAdmin() || !canTest() || !cfg() || testing()} onPress={save}>
            {t("home.journey.ai.save")}
          </Button>
        </div>
      </div>
    </>
  );
}

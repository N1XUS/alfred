// i18n: strict
// Sign-in, first-run setup (language → new home or restore from a backup) and the "hub unreachable" screen.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Card } from "@rivetjs/ui/card";
import { Segment } from "@rivetjs/ui/segment";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArchiveRestore, ArrowLeft, ArrowRight, CloudOff, DoorOpen, Download, ExternalLink, Home, KeyRound, Languages, LogIn, MapPin, RefreshCw, ShieldCheck, Sparkles, Upload } from "lucide";
import { api, errorCode, errorMessage, errorStatus, token } from "../api/client.ts";
import { bootError, completeAuth, guestCode, redeemGuest, setupCodeRequired, setupHttpsPort, setupResume, startApp } from "../api/store.ts";
import { FIELD } from "../components/common.tsx";
import { LocateButton } from "../components/LocateButton.tsx";
import { OtpField } from "../components/OtpField.tsx";
import { TimeZonePicker } from "../components/TimeZonePicker.tsx";
import { bytes } from "../lib/format.ts";
import { restartDone } from "../lib/hubRestart.ts";
import { LOCALES, locale, t } from "../lib/i18n.ts";
import { applyLocale } from "../lib/i18nLoad.ts";
import { accountProblem, browserLocale, isEncryptedBackup, looksLikeBackup, MIN_PASSWORD } from "../lib/onboarding.ts";
import {
  afterLanguage,
  beforeChoice,
  guessPlatform,
  httpsSetupUrl,
  offerSecure,
  type Platform,
  resumeStep,
  type SetupStep,
  stepNumber,
  TRUST_STEPS,
} from "../lib/secureSetup.ts";

export function AuthFrame(props: { title: string; subtitle: string; children?: Content }) {
  return (
    <main class="flex min-h-dvh items-center justify-center bg-background p-4 sm:p-6">
      <div class="pointer-events-none fixed inset-0 overflow-hidden" aria-hidden="true">
        <div class="absolute -top-40 left-1/2 size-[36rem] -translate-x-1/2 rounded-full bg-accent/10 blur-3xl" />
      </div>
      <div class="relative w-full max-w-sm">
        <div class="mb-6 flex flex-col items-center text-center">
          <img src="./icon.svg" alt="" class="mb-4 size-14 rounded-2xl shadow-lg" />
          <h1 class="text-2xl font-semibold tracking-tight">{props.title}</h1>
          <p class="mt-1 text-sm text-muted">{props.subtitle}</p>
        </div>
        <Card class="p-1">
          <Card.Content class="flex flex-col gap-4 p-5">{props.children}</Card.Content>
        </Card>
      </div>
    </main>
  );
}

export function Login() {
  const username = signal("");
  const password = signal("");
  const error = signal("");
  const busy = signal(false);
  // Second step: set once the password is accepted and the account has two-factor on.
  const challenge = signal("");
  const code = signal("");
  // Recovery codes contain letters: shown in a text field instead of the digit slots.
  const recovery = signal(false);
  const toggleRecovery = () => {
    recovery.update((r) => !r);
    code.set("");
    error.set("");
  };

  const submit = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    error.set("");
    busy.set(true);
    try {
      if (challenge()) {
        const res = await api.loginMfa(challenge(), code().trim());
        await completeAuth(res.token, res.user);
        return;
      }
      const res = await api.login(username().trim(), password());
      if ("mfa_required" in res) {
        password.set("");
        challenge.set(res.mfa_token);
        return;
      }
      await completeAuth(res.token, res.user);
    } catch (err) {
      const m = errorMessage(err);
      // An expired or burnt challenge sends the user back to the password step.
      if (challenge() && /expired/i.test(m)) challenge.set("");
      code.set("");
      error.set(m);
    } finally {
      busy.set(false);
    }
  };

  const back = () => {
    recovery.set(false);
    challenge.set("");
    code.set("");
    error.set("");
  };

  return (
    <AuthFrame title={challenge() ? t("auth.login.mfa_title") : t("auth.login.title")} subtitle={challenge() ? t("auth.login.mfa_subtitle") : t("auth.login.subtitle")}>
      <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={submit}>
        {error() && (
          <Alert status="danger">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {challenge() ? (
          <>
            {recovery() ? (
              <TextField
                isReadOnly={busy()}
                variant={FIELD}
                label={t("auth.login.recovery_code")}
                value={code}
                autoComplete="off"
                spellCheck={false}
                autoFocus
                isRequired
                name="code"
                placeholder="abcd-efgh"
                description={t("auth.login.recovery_hint")}
              />
            ) : (
              <OtpField label={t("auth.login.otp_label")} value={code} autoFocus isDisabled={busy()} onComplete={() => void submit()} />
            )}
            <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
              <Icon icon={ShieldCheck} size={16} />
              {t("auth.login.verify")}
            </Button>
            <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={back}>
              <Icon icon={ArrowLeft} size={14} class="rtl:-scale-x-100" />
              {t("auth.login.different_account")}
            </Button>
            <Button variant="ghost" size="sm" class="self-center -mt-3" isDisabled={busy()} onPress={toggleRecovery}>
              <Icon icon={KeyRound} size={14} />
              {recovery() ? t("auth.login.use_app") : t("auth.login.use_recovery")}
            </Button>
          </>
        ) : (
          <>
            <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.username")} value={username} autoComplete="username" autoFocus isRequired name="username" />
            <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.password")} type="password" value={password} autoComplete="current-password" isRequired name="password" />
            <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
              <Icon icon={LogIn} size={16} />
              {t("auth.login.sign_in")}
            </Button>
          </>
        )}
      </form>
    </AuthFrame>
  );
}

/** Progress dots of a multi-step screen. */
function Steps(props: { at: number; total: number }) {
  return (
    <div class="flex justify-center gap-1.5" role="img" aria-label={t("auth.onboarding.step_of", { n: props.at, total: props.total })}>
      {Array.from({ length: props.total }, (_, i) => (
        <span class={["h-1.5 rounded-full transition-all", i + 1 === props.at ? "w-6 bg-accent" : i + 1 < props.at ? "w-1.5 bg-accent/60" : "w-1.5 bg-default"]} />
      ))}
    </div>
  );
}

function ErrorAlert(props: { message: string }) {
  return (
    <Alert status="danger">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Description>{props.message}</Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

/** One language button of the first step (native names: each reads its own). */
function LanguageChoice(props: { code: string; name: string; dir: "ltr" | "rtl"; selected: boolean; onPick: (code: string) => void }) {
  return (
    <Button
      variant={props.selected ? "primary" : "secondary"}
      class="w-full justify-start"
      aria-pressed={props.selected}
      onPress={() => props.onPick(props.code)}
    >
      <span lang={props.code} dir={props.dir} class="truncate">
        {props.name}
      </span>
    </Button>
  );
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * First run: language → (plain http, hub serves HTTPS) secure connection, recommended and skippable → new home or restore → (new home) owner account → location and time zone, or (restore) archive +
 * password → wait for the hub to restart → sign in.
 */
export function Onboarding() {
  // Progress handed over by the plain-http page that switched here (read once: a reload starts over).
  const resume = untrack(setupResume);
  if (resume) setupResume.set(null);
  const step = signal<SetupStep>(resume ? resumeStep(resume) : "language");
  const lang = signal(locale());
  const name = signal(resume?.name ?? "");
  const username = signal(resume?.username ?? "");
  const password = signal("");
  const password2 = signal("");
  const location = signal(resume?.location ?? t("auth.onboarding.default_location"));
  const lat = signal("");
  const lon = signal("");
  const tz = signal(resume?.tz ?? Intl.DateTimeFormat().resolvedOptions().timeZone ?? "UTC");
  // "You are on the secure connection now": shown on the step the hand-over landed on.
  const resumed = signal(!!resume);
  // Secure connection step: offered on a plain-http page when the hub serves HTTPS.
  const withSecure = signal(false);
  const returnTo = signal<SetupStep>("choice");
  const platform = signal<string | number | null>("mac");
  const probe = signal<"idle" | "checking" | "failed">("idle");
  const error = signal("");
  const busy = signal(false);
  const setupCode = signal("");
  // Restore
  const fileInput = ref<HTMLInputElement>();
  const backup = signal<{ name: string; size: number; encrypted: boolean } | null>(null);
  let backupFile: File | null = null;
  const backupPassword = signal("");
  const restorePhase = signal<"upload" | "wait" | "gone">("upload");

  const pickLanguage = async (code: string) => {
    lang.set(code);
    // The home's default name follows the language until someone types their own.
    const untouched = !location().trim() || location() === t("auth.onboarding.default_location");
    await applyLocale(code);
    if (untouched) location.set(t("auth.onboarding.default_location"));
  };

  // The first screen offers the browser's language (the page itself may have started in the hub's); a hand-over from
  // the plain-http page keeps the language picked there.
  clientEffect(() => {
    const preferred = resume?.lang ?? browserLocale(navigator.language);
    if ((resume || untrack(step) === "language") && preferred !== untrack(locale)) void pickLanguage(preferred);
  });

  clientEffect(() => {
    withSecure.set(offerSecure(window.isSecureContext, setupHttpsPort()));
  });
  clientEffect(() => {
    platform.set(guessPlatform(navigator.userAgent, navigator.maxTouchPoints));
  });

  const go = (s: SetupStep) => {
    error.set("");
    resumed.set(false);
    probe.set("idle");
    step.set(s);
  };

  /** Open the secure step; "Skip" and "Back" there return to `from`. */
  const toSecure = (from: SetupStep) => {
    returnTo.set(from);
    go("secure");
  };

  /** The same setup on the hub's HTTPS address, at the step the user came from (non-secret fields only). */
  const secureUrl = () =>
    httpsSetupUrl(window.location.hostname, setupHttpsPort() ?? 8443, window.location.pathname, {
      step: returnTo(),
      lang: lang(),
      name: name(),
      username: username(),
      location: location(),
      tz: tz(),
    });

  /**
   * Check that this device already trusts the hub's certificate before leaving: an untrusted certificate (or a blocked
   * port) makes a request fail outright, while the page itself would only show the browser's warning. A failed check
   * does not block: "Open anyway" still goes.
   */
  const continueSecure = async () => {
    if (probe() === "checking") return;
    probe.set("checking");
    const target = secureUrl();
    try {
      await fetch(new URL("api/health", target.split("#")[0]), { mode: "no-cors", cache: "no-store", credentials: "omit", signal: AbortSignal.timeout(6000) });
      window.location.href = target;
    } catch {
      probe.set("failed");
    }
  };

  const problem = (key: string | null): boolean => {
    if (!key) return false;
    error.set(t(key, { n: MIN_PASSWORD }));
    return true;
  };

  const accountNext = (e?: Event) => {
    e?.preventDefault();
    if (problem(accountProblem({ name: name(), username: username(), password: password(), password2: password2(), setupCode: setupCode(), codeRequired: setupCodeRequired(), needsName: true }))) return;
    go("home");
  };

  const create = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    error.set("");
    busy.set(true);
    try {
      const res = await api.onboard({
        ...(setupCodeRequired() ? { setup_code: setupCode().trim() } : {}),
        name: name().trim(),
        username: username().trim(),
        password: password(),
        location_name: location().trim() || undefined,
        latitude: lat() ? Number(lat()) : undefined,
        longitude: lon() ? Number(lon()) : undefined,
        time_zone: tz().trim() || undefined,
        language: lang(),
      });
      await completeAuth(res.token, res.user);
    } catch (err) {
      // The account step holds what the hub refused (setup code, username): show it there.
      if (errorStatus(err) === 403 || /username|password/i.test(errorMessage(err))) step.set("account");
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };

  const chooseFile = async (f: File | undefined) => {
    error.set("");
    if (!f) return;
    const head = new Uint8Array(await f.slice(0, 16).arrayBuffer());
    if (!looksLikeBackup(head)) {
      backupFile = null;
      backup.set(null);
      error.set(t("auth.onboarding.restore_not_backup"));
      return;
    }
    backupFile = f;
    backupPassword.set("");
    backup.set({ name: f.name, size: f.size, encrypted: isEncryptedBackup(head) });
  };

  const restore = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    error.set("");
    const b = backup();
    if (!b || !backupFile) return void error.set(t("auth.onboarding.restore_file_missing"));
    if (b.encrypted && !backupPassword()) return void error.set(t("auth.onboarding.restore_password_missing"));
    if (setupCodeRequired() && !setupCode().trim()) return void error.set(t("auth.onboarding.setup_code_missing"));
    busy.set(true);
    try {
      await api.restoreBeforeOnboarding(backupFile, b.encrypted ? backupPassword() : undefined, setupCodeRequired() ? setupCode().trim() : undefined);
    } catch (err) {
      error.set(errorMessage(err));
      busy.set(false);
      return;
    }
    restorePhase.set("wait");
    go("restarting");
    // The hub answers, then restarts into the backup: wait until a new process is up, then sign in.
    const watch = { since: Date.now(), wentDown: false };
    for (let i = 0; i < 150; i++) {
      await sleep(2000);
      const h = await api.health().catch(() => null);
      if (restartDone(watch, h, Date.now())) {
        busy.set(false);
        toast.success(t("auth.onboarding.restored"), { description: t("auth.onboarding.restored_hint") });
        await startApp();
        return;
      }
    }
    busy.set(false);
    restorePhase.set("gone");
  };

  const titles: Record<SetupStep, () => [string, string]> = {
    language: () => [t("auth.onboarding.title"), t("auth.onboarding.language_subtitle")],
    secure: () => [t("auth.onboarding.secure_title"), t("auth.onboarding.secure_subtitle")],
    choice: () => [t("auth.onboarding.choice_title"), t("auth.onboarding.choice_subtitle")],
    account: () => [t("auth.onboarding.account_title"), t("auth.onboarding.subtitle")],
    home: () => [t("auth.onboarding.home_title"), t("auth.onboarding.home_subtitle")],
    restore: () => [t("auth.onboarding.restore"), t("auth.onboarding.restore_subtitle")],
    restarting: () => [t("auth.onboarding.restoring_title"), t("auth.onboarding.restoring_subtitle")],
  };
  const stepNo = (): [number, number] => stepNumber(step(), withSecure());

  const codeField = () =>
    setupCodeRequired() && (
      <TextField
        isReadOnly={busy()}
        variant={FIELD}
        label={t("auth.onboarding.setup_code")}
        value={setupCode}
        autoComplete="one-time-code"
        spellCheck={false}
        isRequired
        autoFocus
        description={t("auth.onboarding.setup_code_hint")}
      />
    );

  const back = (to: SetupStep) => (
    <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={() => go(to)}>
      <Icon icon={ArrowLeft} size={14} class="rtl:-scale-x-100" />
      {t("common.action.back")}
    </Button>
  );

  return (
    <AuthFrame title={titles[step()]()[0]} subtitle={titles[step()]()[1]}>
      {step() !== "restarting" && <Steps at={stepNo()[0]} total={stepNo()[1]} />}
      {error() && <ErrorAlert message={error()} />}
      {resumed() && (
        <Alert status="accent">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{t("auth.onboarding.secure_resumed")}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {() => {
        switch (step()) {
          case "language":
            return untrack(() => (
              <div class="flex flex-col gap-4">
                <p class="flex items-center gap-2 text-sm font-medium">
                  <Icon icon={Languages} size={16} class="text-muted" />
                  {t("auth.onboarding.language_title")}
                </p>
                <div class="grid grid-cols-2 gap-2" role="group" aria-label={t("auth.onboarding.language_title")}>
                  {LOCALES.map((l) => (
                    <LanguageChoice code={l.code} name={l.name} dir={l.dir} selected={lang() === l.code} onPick={(c) => void pickLanguage(c)} />
                  ))}
                </div>
                <Button
                  variant="primary"
                  class="w-full"
                  onPress={() => {
                    returnTo.set("choice");
                    go(afterLanguage(withSecure()));
                  }}
                >
                  {t("common.action.continue")}
                  <Icon icon={ArrowRight} size={16} class="rtl:-scale-x-100" />
                </Button>
              </div>
            ));
          case "secure":
            return untrack(() => (
              <div class="flex flex-col gap-4">
                <p class="text-sm text-muted">{t("auth.onboarding.secure_intro")}</p>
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
                  {probe() === "failed" && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Description>{t("auth.onboarding.secure_not_trusted")}</Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                  <Button variant="primary" class="w-full" isPending={probe() === "checking"} onPress={() => void continueSecure()}>
                    <Icon icon={ShieldCheck} size={16} />
                    {t("auth.onboarding.secure_continue")}
                  </Button>
                  {probe() === "failed" && (
                    <Button variant="ghost" size="sm" class="self-center" onPress={() => (window.location.href = secureUrl())}>
                      <Icon icon={ExternalLink} size={14} />
                      {t("auth.onboarding.secure_open_anyway")}
                    </Button>
                  )}
                  <p class="text-xs text-muted">{t("auth.onboarding.secure_warning_hint")}</p>
                </section>
                <div class="flex flex-col items-center gap-1 border-t border-separator pt-3">
                  <Button variant="secondary" class="w-full" onPress={() => go(returnTo())}>
                    {t("auth.onboarding.secure_skip")}
                    <Icon icon={ArrowRight} size={16} class="rtl:-scale-x-100" />
                  </Button>
                  <p class="text-center text-xs text-muted">{t("auth.onboarding.secure_skip_hint")}</p>
                </div>
                {returnTo() === "choice" && back("language")}
              </div>
            ));
          case "choice":
            return untrack(() => (
              <div class="flex flex-col gap-3">
                <Button variant="secondary" class="h-auto w-full flex-col items-start gap-1 whitespace-normal py-3 text-start" onPress={() => go("account")}>
                  <span class="flex items-center gap-2 font-medium">
                    <Icon icon={Home} size={16} />
                    {t("auth.onboarding.new_home")}
                  </span>
                  <span class="text-xs font-normal text-muted">{t("auth.onboarding.new_home_hint")}</span>
                </Button>
                <Button variant="secondary" class="h-auto w-full flex-col items-start gap-1 whitespace-normal py-3 text-start" onPress={() => go("restore")}>
                  <span class="flex items-center gap-2 font-medium">
                    <Icon icon={ArchiveRestore} size={16} />
                    {t("auth.onboarding.restore")}
                  </span>
                  <span class="text-xs font-normal text-muted">{t("auth.onboarding.restore_hint")}</span>
                </Button>
                {back(beforeChoice(withSecure()))}
              </div>
            ));
          case "account":
            return untrack(() => (
              <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={accountNext}>
                {codeField()}
                <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.your_name")} value={name} autoComplete="name" isRequired autoFocus={!setupCodeRequired()} />
                <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.username")} value={username} autoComplete="username" isRequired />
                <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
                  <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.password")} type="password" value={password} autoComplete="new-password" isRequired />
                  <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.confirm")} type="password" value={password2} autoComplete="new-password" isRequired />
                </div>
                <Button type="submit" variant="primary" class="w-full">
                  {t("common.action.next")}
                  <Icon icon={ArrowRight} size={16} class="rtl:-scale-x-100" />
                </Button>
                {back("choice")}
              </form>
            ));
          case "home":
            return untrack(() => (
              <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={create}>
                <p class="flex items-center gap-2 text-sm font-medium">
                  <Icon icon={MapPin} size={16} class="text-muted" />
                  {t("auth.onboarding.home_location")}
                </p>
                <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.location_name")} value={location} />
                <div class="grid grid-cols-2 gap-3">
                  <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.latitude")} value={lat} inputMode="decimal" />
                  <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.longitude")} value={lon} inputMode="decimal" />
                </div>
                <LocateButton lat={lat} lon={lon} size="sm" variant="tertiary" isDisabled={busy()} onSecure={withSecure() ? () => toSecure("home") : undefined} />
                {(!lat().trim() || !lon().trim()) && (
                  <p class="-mt-2 text-xs text-muted" role="status">
                    {t("auth.onboarding.location_unset")}
                  </p>
                )}
                <TimeZonePicker value={tz} isReadOnly={busy()} />
                <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
                  <Icon icon={Sparkles} size={16} />
                  {t("auth.onboarding.create_account")}
                </Button>
                {back("account")}
              </form>
            ));
          case "restore":
            return untrack(() => (
              <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={restore}>
                {codeField()}
                <div class="flex flex-col gap-2">
                  <p class="text-sm font-medium">{t("auth.onboarding.restore_file")}</p>
                  <input ref={fileInput} type="file" accept=".gz,.enc,application/gzip,application/octet-stream" class="hidden" onChange={(e) => void chooseFile((e.currentTarget as HTMLInputElement).files?.[0])} />
                  <Button
                    variant="secondary"
                    class="w-full justify-start"
                    isDisabled={busy()}
                    onPress={() => {
                      const el = fileInput();
                      if (el) {
                        el.value = "";
                        el.click();
                      }
                    }}
                  >
                    <Icon icon={Upload} size={16} />
                    <span class="truncate">{backup() ? t("auth.onboarding.restore_selected", { name: backup()!.name, size: bytes(backup()!.size) }) : t("auth.onboarding.restore_choose")}</span>
                  </Button>
                  <p class="text-xs text-muted">{t("auth.onboarding.restore_file_hint")}</p>
                </div>
                {backup()?.encrypted && (
                  <TextField
                    isReadOnly={busy()}
                    variant={FIELD}
                    label={t("auth.onboarding.restore_password")}
                    type="password"
                    value={backupPassword}
                    autoComplete="off"
                    isRequired
                    description={t("auth.onboarding.restore_encrypted")}
                  />
                )}
                <Button type="submit" variant="primary" class="w-full" isPending={busy()} isDisabled={!backup()}>
                  <Icon icon={ArchiveRestore} size={16} />
                  {busy() ? t("auth.onboarding.restoring_upload") : t("auth.onboarding.restore_start")}
                </Button>
                {back("choice")}
              </form>
            ));
          default:
            return untrack(() => (
              <div class="flex flex-col items-center gap-4 text-center" role="status" aria-live="polite">
                {restorePhase() === "gone" ? (
                  <>
                    <p class="text-sm text-muted">{t("auth.onboarding.restore_no_comeback")}</p>
                    <Button variant="primary" class="w-full" onPress={() => void startApp()}>
                      <Icon icon={RefreshCw} size={16} />
                      {t("common.action.try_again")}
                    </Button>
                  </>
                ) : (
                  <>
                    <Spinner size="md" />
                    <p class="text-sm text-muted">{t("auth.onboarding.restoring_wait")}</p>
                  </>
                )}
              </div>
            ));
        }
      }}
    </AuthFrame>
  );
}

export function Offline() {
  return (
    <AuthFrame title={t("auth.offline.title")} subtitle={t("auth.offline.subtitle")}>
      <div class="flex flex-col items-center gap-4 text-center">
        <div class="flex size-12 items-center justify-center rounded-full bg-danger-soft text-danger-soft-foreground">
          <Icon icon={CloudOff} size={22} />
        </div>
        <p class="text-sm text-muted">{bootError() || t("auth.offline.hint")}</p>
        <Button variant="primary" class="w-full" onPress={() => void startApp()}>
          <Icon icon={RefreshCw} size={16} />
          {t("common.action.try_again")}
        </Button>
      </div>
    </AuthFrame>
  );
}

/** A guest link was opened (`#guest=…`): redeem it, asking for the PIN when the link has one. */
export function GuestRedeem() {
  const pin = signal("");
  const needsPin = signal(false);
  const error = signal("");
  const busy = signal(false);
  // Opening a guest link in a browser that is already signed in replaces that session here.
  const signedIn = signal(!!token());

  const submit = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    if (needsPin() && !/^\d{4,8}$/.test(pin().trim())) {
      error.set(t("auth.guest.pin_invalid", { min: 4, max: 8 }));
      return;
    }
    error.set("");
    busy.set(true);
    try {
      await redeemGuest(needsPin() ? pin().trim() : undefined);
    } catch (err) {
      if (errorCode(err) === "pin_required") {
        needsPin.set(true);
      } else {
        error.set(errorMessage(err));
        pin.set("");
      }
    } finally {
      busy.set(false);
    }
  };

  const cancel = () => {
    guestCode.set(null);
    void startApp();
  };

  return (
    <AuthFrame title={t("auth.guest.title")} subtitle={needsPin() ? t("auth.guest.subtitle_pin") : t("auth.guest.subtitle")}>
      <form class="flex flex-col gap-4" onSubmit={submit}>
        {error() && (
          <Alert status="danger">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {signedIn() && !needsPin() && (
          <p class="text-sm text-muted">{t("auth.guest.signed_in_warning")}</p>
        )}
        {needsPin() && (
          <TextField
            isReadOnly={busy()}
            variant={FIELD}
            label="PIN"
            type="password"
            inputMode="numeric"
            autoComplete="off"
            value={pin}
            autoFocus
            isRequired
            maxLength={8}
          />
        )}
        <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
          <Icon icon={DoorOpen} size={16} />
          {needsPin() ? t("common.action.continue") : t("common.action.open")}
        </Button>
        <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={cancel}>
          {t("common.action.cancel")}
        </Button>
      </form>
    </AuthFrame>
  );
}

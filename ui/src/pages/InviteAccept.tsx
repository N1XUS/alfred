// i18n: strict
// A member invite was opened (`#invite=…`): show what it is for, let the person pick a username, password and language,
// create the account and sign them in. Public: the code is the only credential (single-use, throttled by the hub).
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { UserPlus } from "lucide";
import { api, errorMessage, errorStatus, token } from "../api/client.ts";
import { completeAuth, hubLocales, inviteCode, leaveInvite, startApp } from "../api/store.ts";
import type { InviteInfo } from "../api/types.ts";
import { FIELD } from "../components/common.tsx";
import { Pick } from "../components/Pick.tsx";
import { dateTime } from "../lib/format.ts";
import { LOCALES, locale, t } from "../lib/i18n.ts";
import { applyLocale } from "../lib/i18nLoad.ts";
import { accountProblem, browserLocale, MIN_PASSWORD } from "../lib/onboarding.ts";
import { AuthFrame } from "./Auth.tsx";

export function InviteAccept() {
  const info = signal<InviteInfo | null>(null);
  const state = signal<"checking" | "ready" | "invalid">("checking");
  const lang = signal(locale());
  const username = signal("");
  const password = signal("");
  const password2 = signal("");
  const error = signal("");
  const busy = signal(false);
  // Accepting in a browser that is already signed in replaces that session here.
  const signedIn = signal(!!token());

  // Only the languages this hub offers: the hub ignores a disabled one.
  const offered = () => {
    const l = hubLocales();
    return l.length ? LOCALES.filter((x) => l.some((h) => h.code === x.code && h.enabled)) : LOCALES;
  };

  const pickLanguage = async (code: string) => {
    lang.set(code);
    await applyLocale(code);
  };

  clientEffect(() => {
    const code = inviteCode();
    if (!code) return;
    void api.checkInvite(code).then(
      (i) => {
        info.set(i);
        state.set("ready");
      },
      (err) => {
        error.set(errorMessage(err));
        // Too many tries: the form stays, the person can try again later.
        state.set(errorStatus(err) === 429 ? "ready" : "invalid");
      },
    );
    // Start in the browser's language (the page itself may have started in the hub's).
    const preferred = browserLocale(navigator.language);
    if (preferred !== untrack(locale) && untrack(offered).some((l) => l.code === preferred)) void pickLanguage(preferred);
  });

  const submit = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    const code = inviteCode();
    if (!code) return;
    const key = accountProblem({ username: username(), password: password(), password2: password2() });
    if (key) return void error.set(t(key, { n: MIN_PASSWORD }));
    error.set("");
    busy.set(true);
    try {
      const res = await api.acceptInvite({ code, username: username().trim(), password: password(), language: lang() });
      leaveInvite();
      await completeAuth(res.token, res.user);
    } catch (err) {
      error.set(errorMessage(err));
      if (errorStatus(err) === 404) state.set("invalid");
    } finally {
      busy.set(false);
    }
  };

  const cancel = () => {
    leaveInvite();
    void startApp();
  };

  const subtitle = () => {
    const i = info();
    if (!i) return t("auth.invite.subtitle_plain");
    return i.name ? t("auth.invite.subtitle_named", { name: i.name, home: i.home }) : t("auth.invite.subtitle", { home: i.home });
  };

  return (
    <AuthFrame title={t("auth.invite.title")} subtitle={subtitle()}>
      {error() && (
        <Alert status="danger">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{error()}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {state() === "checking" ? (
        <div class="flex justify-center py-6">
          <Spinner size="md" />
        </div>
      ) : state() === "invalid" ? (
        <div class="flex flex-col gap-4">
          <p class="text-sm text-muted">{t("auth.invite.invalid_hint")}</p>
          <Button variant="primary" class="w-full" onPress={cancel}>
            {t("auth.invite.to_sign_in")}
          </Button>
        </div>
      ) : (
        <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={submit}>
          {info() && (
            <p class="text-sm text-muted">
              {info()!.role === "admin" ? t("auth.invite.role_admin") : t("auth.invite.role_member")}{" "}
              {t("auth.invite.until", { when: dateTime(info()!.expires_at) })}
            </p>
          )}
          {signedIn() && <p class="text-sm text-muted">{t("auth.invite.signed_in_warning")}</p>}
          <Pick label={t("auth.invite.language")} items={offered().map((l) => ({ value: l.code, label: l.name }))} value={lang} onChange={(v) => void pickLanguage(v)} />
          <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.username")} value={username} autoComplete="username" isRequired autoFocus description={t("auth.invite.username_hint")} />
          <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.field.password")} type="password" value={password} autoComplete="new-password" isRequired />
            <TextField isReadOnly={busy()} variant={FIELD} label={t("auth.onboarding.confirm")} type="password" value={password2} autoComplete="new-password" isRequired />
          </div>
          <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
            <Icon icon={UserPlus} size={16} />
            {t("auth.invite.join")}
          </Button>
          <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={cancel}>
            {t("common.action.cancel")}
          </Button>
        </form>
      )}
    </AuthFrame>
  );
}

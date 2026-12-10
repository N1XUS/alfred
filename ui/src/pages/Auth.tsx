// Sign-in, first-run onboarding and the "hub unreachable" screen.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Card } from "@rivetjs/ui/card";
import { TextField } from "@rivetjs/ui/textfield";
import { ArrowLeft, CloudOff, DoorOpen, KeyRound, LogIn, MapPin, RefreshCw, ShieldCheck, Sparkles } from "lucide";
import { api, errorCode, errorMessage, token } from "../api/client.ts";
import { bootError, completeAuth, guestCode, redeemGuest, setupCodeRequired, startApp } from "../api/store.ts";
import { FIELD } from "../components/common.tsx";
import { LocateButton } from "../components/LocateButton.tsx";
import { OtpField } from "../components/OtpField.tsx";
import { TimeZonePicker } from "../components/TimeZonePicker.tsx";

function AuthFrame(props: { title: string; subtitle: string; children?: Content }) {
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
    <AuthFrame title={challenge() ? "Two-factor sign-in" : "Welcome back"} subtitle={challenge() ? "One more step to sign in" : "Sign in to your Alfred hub"}>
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
                label="Recovery code"
                value={code}
                autoComplete="off"
                spellCheck={false}
                autoFocus
                isRequired
                name="code"
                placeholder="abcd-efgh"
                description="One of the codes you saved when you turned on two-factor. Each works once."
              />
            ) : (
              <OtpField label="Code from your authenticator app" value={code} autoFocus isDisabled={busy()} onComplete={() => void submit()} />
            )}
            <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
              <Icon icon={ShieldCheck} size={16} />
              Verify
            </Button>
            <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={back}>
              <Icon icon={ArrowLeft} size={14} />
              Use a different account
            </Button>
            <Button variant="ghost" size="sm" class="self-center -mt-3" isDisabled={busy()} onPress={toggleRecovery}>
              <Icon icon={KeyRound} size={14} />
              {recovery() ? "Use the authenticator app" : "Use a recovery code"}
            </Button>
          </>
        ) : (
          <>
            <TextField isReadOnly={busy()} variant={FIELD} label="Username" value={username} autoComplete="username" autoFocus isRequired name="username" />
            <TextField isReadOnly={busy()} variant={FIELD} label="Password" type="password" value={password} autoComplete="current-password" isRequired name="password" />
            <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
              <Icon icon={LogIn} size={16} />
              Sign in
            </Button>
          </>
        )}
      </form>
    </AuthFrame>
  );
}

export function Onboarding() {
  const name = signal("");
  const username = signal("");
  const password = signal("");
  const password2 = signal("");
  const location = signal("Home");
  const lat = signal("");
  const lon = signal("");
  const tz = signal(Intl.DateTimeFormat().resolvedOptions().timeZone ?? "UTC");
  const error = signal("");
  const busy = signal(false);
  const setupCode = signal("");


  const submit = async (e?: Event) => {
    e?.preventDefault();
    if (busy()) return;
    error.set("");
    if (password() !== password2()) {
      error.set("Passwords do not match.");
      return;
    }
    if (password().length < 8) {
      error.set("Use at least 8 characters for the password.");
      return;
    }
    if (setupCodeRequired() && !setupCode().trim()) {
      error.set("Enter the setup code from the hub's log.");
      return;
    }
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
      });
      await completeAuth(res.token, res.user);
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };

  return (
    <AuthFrame title="Welcome to Alfred" subtitle="Create the owner account to set up your hub">
      <form class="flex flex-col gap-4" aria-busy={busy()} onSubmit={submit}>
        {error() && (
          <Alert status="danger">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {setupCodeRequired() && (
          <TextField isReadOnly={busy()}
            variant={FIELD}
            label="Setup code"
            value={setupCode}
            autoComplete="one-time-code"
            spellCheck={false}
            isRequired
            autoFocus
            description="Printed in the hub's log/console at startup."
          />
        )}
        <TextField isReadOnly={busy()} variant={FIELD} label="Your name" value={name} autoComplete="name" isRequired autoFocus={!setupCodeRequired()} />
        <TextField isReadOnly={busy()} variant={FIELD} label="Username" value={username} autoComplete="username" isRequired />
        <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <TextField isReadOnly={busy()} variant={FIELD} label="Password" type="password" value={password} autoComplete="new-password" isRequired />
          <TextField isReadOnly={busy()} variant={FIELD} label="Confirm" type="password" value={password2} autoComplete="new-password" isRequired />
        </div>
        <div class="mt-1 border-t border-separator pt-4">
          <p class="mb-3 flex items-center gap-2 text-sm font-medium">
            <Icon icon={MapPin} size={16} class="text-muted" />
            Home location
          </p>
          <div class="flex flex-col gap-4">
            <TextField isReadOnly={busy()} variant={FIELD} label="Name" value={location} />
            <div class="grid grid-cols-2 gap-3">
              <TextField isReadOnly={busy()} variant={FIELD} label="Latitude" value={lat} inputMode="decimal" />
              <TextField isReadOnly={busy()} variant={FIELD} label="Longitude" value={lon} inputMode="decimal" />
            </div>
            <LocateButton lat={lat} lon={lon} size="sm" variant="tertiary" isDisabled={busy()} />
            <TimeZonePicker value={tz} isReadOnly={busy()} />
          </div>
        </div>
        <Button type="submit" variant="primary" class="w-full" isPending={busy()}>
          <Icon icon={Sparkles} size={16} />
          Create account
        </Button>
      </form>
    </AuthFrame>
  );
}

export function Offline() {
  return (
    <AuthFrame title="Hub unreachable" subtitle="Alfred could not be contacted">
      <div class="flex flex-col items-center gap-4 text-center">
        <div class="flex size-12 items-center justify-center rounded-full bg-danger-soft text-danger-soft-foreground">
          <Icon icon={CloudOff} size={22} />
        </div>
        <p class="text-sm text-muted">{bootError() || "Check that the hub is running and that you are on the right network."}</p>
        <Button variant="primary" class="w-full" onPress={() => void startApp()}>
          <Icon icon={RefreshCw} size={16} />
          Try again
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
      error.set("The PIN is 4 to 8 digits");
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
    <AuthFrame title="Guest access" subtitle={needsPin() ? "Enter the PIN you were given" : "You were invited to use this home"}>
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
          <p class="text-sm text-muted">This browser is signed in already. Continuing signs it in as the guest instead; use a private window to keep your own session.</p>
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
          {needsPin() ? "Continue" : "Open"}
        </Button>
        <Button variant="ghost" size="sm" class="self-center" isDisabled={busy()} onPress={cancel}>
          Cancel
        </Button>
      </form>
    </AuthFrame>
  );
}

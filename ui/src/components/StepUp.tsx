// Step-up from away: the hub answers 401 `step_up_required` to an unlock / disarm / open through remote access until
// the user re-enters their password or an authenticator code (Settings › Security). The API client asks here, then
// retries the action once. `<StepUpHost />` is rendered once in the shell.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { TextField } from "@rivetjs/ui/textfield";
import { ShieldCheck } from "lucide";
import { api, errorMessage, onStepUp } from "../api/client.ts";
import type { StepUpChallenge } from "../api/types.ts";
import { FIELD } from "./common.tsx";
import { OtpField } from "./OtpField.tsx";

const open = signal(false);
const challenge = signal<StepUpChallenge>({ action: "", window_minutes: 5, methods: ["password"] });
const method = signal<"password" | "totp">("password");
const password = signal("");
const code = signal("");
const busy = signal(false);
const error = signal("");
let resolver: ((ok: boolean) => void) | null = null;

/** "unlock the door" style wording for the challenge's service. */
function actionText(action: string): string {
  if (action === "system.factory_reset") return "reset the hub";
  const svc = action.split(".")[1] ?? "";
  if (svc.includes("disarm")) return "disarm the alarm";
  if (svc.startsWith("unlock")) return "unlock it";
  if (svc.startsWith("open")) return "open it";
  return "do this";
}

function ask(c: StepUpChallenge): Promise<boolean> {
  resolver?.(false);
  challenge.set(c);
  method.set(c.methods.includes("totp") ? "totp" : "password");
  password.set("");
  code.set("");
  error.set("");
  open.set(true);
  return new Promise((resolve) => {
    resolver = resolve;
  });
}

onStepUp(ask);

function settle(ok: boolean): void {
  const r = resolver;
  resolver = null;
  open.set(false);
  password.set("");
  code.set("");
  r?.(ok);
}

async function submit(): Promise<void> {
  const body = method() === "totp" ? { code: code().trim() } : { password: password() };
  if (!body.code && !body.password) return;
  busy.set(true);
  error.set("");
  try {
    await api.stepUp(body);
    settle(true);
  } catch (err) {
    error.set(errorMessage(err));
    code.set("");
  } finally {
    busy.set(false);
  }
}

export function StepUpHost() {
  return (
    <Modal.Content isOpen={open} onOpenChange={(o: boolean) => !o && settle(false)} size="sm" placement="center">
      <Modal.Header>
        <Modal.Heading>Confirm it's you</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <p class="text-sm text-muted">
            {challenge().action === "system.factory_reset" ? "Resetting erases data." : "You're connected from away."} To {actionText(challenge().action)}, enter {method() === "totp" ? "the code from your authenticator app" : "your password"}. Alfred
            won't ask again for {challenge().window_minutes} minutes on this device.
          </p>
          {method() === "totp" ? (
            <OtpField label="Code from your app" value={code} autoFocus isDisabled={busy()} isInvalid={!!error()} onComplete={() => void submit()} />
          ) : (
            <TextField variant={FIELD} label="Your password" type="password" value={password} autoComplete="current-password" autoFocus isRequired isInvalid={!!error()} />
          )}
          {error() && (
            <p class="text-sm text-danger" role="alert">
              {error()}
            </p>
          )}
          {challenge().methods.length > 1 && (
            <Button
              variant="ghost"
              size="sm"
              class="self-start"
              onPress={() => {
                method.set(method() === "totp" ? "password" : "totp");
                error.set("");
              }}
            >
              {method() === "totp" ? "Use my password instead" : "Use an authenticator code instead"}
            </Button>
          )}
          <button type="submit" class="hidden" />
        </form>
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" onPress={() => settle(false)}>
          Cancel
        </Button>
        <Button variant="primary" isPending={busy()} onPress={() => void submit()}>
          <Icon icon={ShieldCheck} size={14} />
          Confirm
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

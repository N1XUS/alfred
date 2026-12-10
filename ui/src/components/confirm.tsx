// i18n: strict
// App-wide confirmation dialog: `await confirm({ … })` from any handler; `<ConfirmHost />` is rendered once in App.
import { signal } from "@rivetjs/reactivity";
import { AlertDialog } from "@rivetjs/ui/alert-dialog";
import { Button } from "@rivetjs/ui/button";
import { t } from "../lib/i18n.ts";

interface ConfirmRequest {
  title: string;
  body?: string;
  confirmLabel?: string;
  danger?: boolean;
}

const open = signal(false);
const req = signal<ConfirmRequest>({ title: "" });
let resolver: ((ok: boolean) => void) | null = null;

export function confirm(r: ConfirmRequest): Promise<boolean> {
  resolver?.(false);
  req.set(r);
  open.set(true);
  return new Promise((resolve) => {
    resolver = resolve;
  });
}

function settle(ok: boolean): void {
  const r = resolver;
  resolver = null;
  open.set(false);
  r?.(ok);
}

export function ConfirmHost() {
  return (
    <AlertDialog.Backdrop isOpen={open} onOpenChange={(o: boolean) => !o && settle(false)}>
      <AlertDialog.Container>
        <AlertDialog.Dialog class="sm:max-w-[420px]">
          <AlertDialog.Header>
            <AlertDialog.Icon status={req().danger === false ? "accent" : "danger"} />
            <AlertDialog.Heading>{req().title}</AlertDialog.Heading>
          </AlertDialog.Header>
          <AlertDialog.Body>{req().body && <p class="text-sm text-muted">{req().body}</p>}</AlertDialog.Body>
          <AlertDialog.Footer>
            <Button variant="tertiary" onPress={() => settle(false)}>
              {t("common.action.cancel")}
            </Button>
            <Button variant={req().danger === false ? "primary" : "danger"} onPress={() => settle(true)}>
              {req().confirmLabel ?? t("common.action.delete")}
            </Button>
          </AlertDialog.Footer>
        </AlertDialog.Dialog>
      </AlertDialog.Container>
    </AlertDialog.Backdrop>
  );
}

// i18n: strict
// Settings › System › Terminal (owner only): a real shell on the hub's machine (docs/terminal.md). Off until the owner
// turns it on; turning it on and every opening ask for the password again (and a code with two-factor on). Only on the
// home network. The hub enforces all of it; this only words it. The emulator is a lazy chunk (terminal/xterm.ts).
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, SquareTerminal, X } from "lucide";
import { api, errorMessage, terminalUrl, token } from "../api/client.ts";
import type { TerminalStatus } from "../api/types.ts";
import { dateTime } from "../lib/format.ts";
import { hubText, t, tOr } from "../lib/i18n.ts";
import { recoverFromChunkError } from "../lib/chunks.ts";
import type { TerminalKey } from "../lib/terminalKeys.ts";
import { resolvedTheme } from "../lib/theme.ts";
import { FIELD, FormDialog, Loaded, Panel, useLoad } from "./common.tsx";
import { OtpField } from "./OtpField.tsx";
import type { TerminalExit, TerminalHandle } from "./terminal/xterm.ts";

const READER_KEY = "terminal-screen-reader";

function storedReader(): boolean {
  try {
    return localStorage.getItem(READER_KEY) === "1";
  } catch {
    return false;
  }
}

/** Why a session ended, in words. */
function exitText(e: TerminalExit): string {
  if (e.reason === "refused") return hubText(e, "message");
  return tOr(`admin.terminal.exit.${e.reason}`, t("admin.terminal.exit.disconnected"));
}

/** The open shell. Leaving this view (or the page) ends it. */
function Session(props: { ticket: string; onEnd: (e: TerminalExit | null) => void }) {
  const host = ref<HTMLDivElement>();
  const bar = ref<HTMLDivElement>();
  const root = ref<HTMLDivElement>();
  const ready = signal(false);
  const ctrl = signal(false);
  const reader = signal(storedReader());
  let term: TerminalHandle | undefined;

  clientEffect(() => {
    const parent = host();
    if (!parent) return;
    let dead = false;
    import("./terminal/xterm.ts")
      .then((m) => {
        if (dead) return;
        term = m.openTerminal(parent, {
          url: terminalUrl(),
          accessToken: token() ?? "",
          ticket: props.ticket,
          dark: resolvedTheme() === "dark",
          screenReader: storedReader(),
          label: t("admin.terminal.label"),
          tooMuchOutput: t("admin.terminal.too_much_output"),
          onReady: () => {
            ready.set(true);
            root()?.scrollIntoView({ block: "nearest" });
          },
          onExit: (e) => props.onEnd(e),
          onCtrlUsed: () => ctrl.set(false),
          onLeave: () => bar()?.querySelector<HTMLElement>("button")?.focus(),
        });
      })
      .catch((err: unknown) => {
        if (dead) return;
        recoverFromChunkError(err);
        props.onEnd({ reason: "not_loaded" });
      });
    return () => {
      dead = true;
      term?.close();
      term = undefined;
    };
  });
  clientEffect(() => {
    const dark = resolvedTheme() === "dark";
    if (ready()) term?.setDark(dark);
  });

  const key = (k: TerminalKey, label: string, content: unknown) => (
    <Button size="sm" variant="secondary" aria-label={label} onPress={() => term?.press(k)} isDisabled={!ready()}>
      {content as string}
    </Button>
  );

  return (
    <div ref={root} class="mt-4 flex scroll-my-4 flex-col gap-3">
      <div class="relative h-[55dvh] min-h-64 overflow-hidden rounded-xl border border-border bg-white p-2 dark:bg-[#0d1117]" dir="ltr">
        <div ref={host} class="h-full" />
        {!ready() && (
          <div class="absolute inset-0 grid place-items-center" role="status" aria-label={t("admin.terminal.connecting")}>
            <Spinner size="md" />
          </div>
        )}
      </div>
      <div ref={bar} class="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="danger-soft" onPress={() => props.onEnd(null)}>
          <Icon icon={X} size={14} />
          {t("admin.terminal.close")}
        </Button>
        <div class="flex flex-wrap gap-1.5" role="group" aria-label={t("admin.terminal.keys")} dir="ltr">
          {key("esc", "Esc", "Esc") /* i18n-ignore */}
          {key("tab", "Tab", "Tab") /* i18n-ignore */}
          <Button
            size="sm"
            variant={ctrl() ? "primary" : "secondary"}
            aria-pressed={ctrl()}
            isDisabled={!ready()}
            onPress={() => {
              ctrl.update((v) => !v);
              term?.setCtrl(ctrl());
            }}
          >
            {"Ctrl" /* i18n-ignore */}
          </Button>
          {key("left", t("admin.terminal.key.left"), <Icon icon={ArrowLeft} size={14} />)}
          {key("up", t("admin.terminal.key.up"), <Icon icon={ArrowUp} size={14} />)}
          {key("down", t("admin.terminal.key.down"), <Icon icon={ArrowDown} size={14} />)}
          {key("right", t("admin.terminal.key.right"), <Icon icon={ArrowRight} size={14} />)}
        </div>
      </div>
      <Switch
        isSelected={reader}
        onChange={(v: boolean) => {
          try {
            localStorage.setItem(READER_KEY, v ? "1" : "0");
          } catch {
            /* private mode: lasts this visit */
          }
          term?.setScreenReader(v);
        }}
        label={t("admin.terminal.screen_reader")}
        description={t("admin.terminal.leave_hint")}
      />
    </div>
  );
}

export function TerminalPanel() {
  const status = useLoad<TerminalStatus>(() => api.terminal());
  const asking = signal(false);
  const purpose = signal<"enable" | "open">("open");
  const password = signal("");
  const code = signal("");
  const busy = signal(false);
  const error = signal("");
  const ticket = signal("");
  const ended = signal<TerminalExit | null>(null);
  const closing = signal(false);

  const ask = (what: "enable" | "open") => {
    purpose.set(what);
    password.set("");
    code.set("");
    error.set("");
    ended.set(null);
    asking.set(true);
  };
  const submit = async () => {
    const body = { password: password(), code: code().trim() };
    if (busy() || !body.password || (status.data()?.code_required && body.code.length !== 6)) return;
    busy.set(true);
    error.set("");
    try {
      if (purpose() === "enable") status.data.set(await api.enableTerminal(body));
      else ticket.set((await api.terminalTicket(body)).ticket);
      password.set("");
      asking.set(false);
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      code.set("");
      busy.set(false);
    }
  };
  /** Turn off / end the other session; no password needed. */
  const act = async (f: () => Promise<unknown>) => {
    error.set("");
    try {
      await f();
    } catch (err) {
      error.set(errorMessage(err));
    }
    await status.reload();
  };
  const onEnd = async (e: TerminalExit | null) => {
    ended.set(e);
    closing.set(true);
    ticket.set("");
    // The hub takes a moment to stop the programs; until then it still reports the session that just closed.
    for (let i = 0; i < 6; i++) {
      await status.reload();
      if (!status.data()?.active || e?.reason === "refused") break;
      await new Promise((r) => setTimeout(r, 400));
    }
    closing.set(false);
  };

  const facts = (s: TerminalStatus) => (
    <ul class="list-disc space-y-1 ps-5 text-sm">
      <li>{t("admin.terminal.fact.reads_all")}</li>
      <li>{t("admin.terminal.fact.limits")}</li>
      <li>{t("admin.terminal.fact.home_only")}</li>
      <li>{t("admin.terminal.fact.session", { idle: Math.round(s.idle_secs / 60), max: Math.round(s.max_secs / 60) })}</li>
    </ul>
  );

  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("admin.terminal.title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("admin.terminal.intro")}</p>
      <Loaded of={status} keepData>
        {(s) => (
          <div class="flex flex-col gap-3">
            {s().blocked && (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Title>{t("admin.terminal.blocked.title")}</Alert.Title>
                  <Alert.Description>{tOr(`hub.terminal.error.${s().blocked}`, t("admin.terminal.blocked.title"))}</Alert.Description>
                </Alert.Content>
              </Alert>
            )}
            {!s().blocked && !s().enabled && (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Title>{t("admin.terminal.before.title")}</Alert.Title>
                  <Alert.Description>{facts(s())}</Alert.Description>
                </Alert.Content>
              </Alert>
            )}
            {!ticket() && !closing() && s().active && (
              <p class="text-sm">{t("admin.terminal.active", { since: dateTime(s().active!.since), ip: s().active!.ip })}</p>
            )}
            {!ticket() && ended() && (
              <p class="text-sm" role="status">
                {exitText(ended()!)}
              </p>
            )}
            {!asking() && error() && (
              <p class="text-sm text-danger" role="alert">
                {error()}
              </p>
            )}
            {!ticket() && (
              <div class="flex flex-wrap gap-2">
                {!s().blocked && !s().enabled && (
                  <Button variant="secondary" onPress={() => ask("enable")}>
                    <Icon icon={SquareTerminal} size={16} />
                    {t("admin.terminal.enable")}
                  </Button>
                )}
                {!s().blocked && s().enabled && (closing() || !s().active) && (
                  <Button variant="primary" isPending={closing()} onPress={() => ask("open")}>
                    <Icon icon={SquareTerminal} size={16} />
                    {t("admin.terminal.open")}
                  </Button>
                )}
                {!closing() && s().active && s().blocked !== "session" && (
                  <Button variant="danger-soft" onPress={() => void act(() => api.endTerminal())}>
                    {t("admin.terminal.end_other")}
                  </Button>
                )}
                {s().enabled && s().blocked !== "session" && (
                  <Button variant="secondary" onPress={() => void act(() => api.disableTerminal())}>
                    {t("admin.terminal.disable")}
                  </Button>
                )}
              </div>
            )}
            {!ticket() && !s().blocked && s().enabled && (
              <details class="text-sm text-muted">
                <summary class="cursor-pointer">{t("admin.terminal.about")}</summary>
                <div class="mt-2">{facts(s())}</div>
              </details>
            )}
          </div>
        )}
      </Loaded>
      {ticket() && <Session ticket={ticket()} onEnd={(e) => void onEnd(e)} />}

      <FormDialog
        open={asking}
        size="sm"
        placement="center"
        title={purpose() === "enable" ? t("admin.terminal.enable") : t("admin.terminal.open")}
        saveLabel={purpose() === "enable" ? t("admin.terminal.enable") : t("admin.terminal.open")}
        pending={busy()}
        isDisabled={!password() || (!!status.data()?.code_required && code().length !== 6)}
        onSave={() => void submit()}
      >
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <p class="text-sm text-muted">{status.data()?.code_required ? t("admin.terminal.confirm_code") : t("admin.terminal.confirm")}</p>
          <TextField
            variant={FIELD}
            label={t("shell.step_up.password_label")}
            type="password"
            value={password}
            autoComplete="current-password"
            autoFocus
            isRequired
            isInvalid={!!error()}
          />
          {status.data()?.code_required && (
            <OtpField label={t("shell.step_up.code_label")} value={code} isDisabled={busy()} isInvalid={!!error()} onComplete={() => void submit()} />
          )}
          {error() && (
            <p class="text-sm text-danger" role="alert">
              {error()}
            </p>
          )}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </Panel>
  );
}

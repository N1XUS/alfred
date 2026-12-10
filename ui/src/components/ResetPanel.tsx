// Settings › System › Reset (owner only): a checklist of every kind of data the hub keeps; tick what to erase, untick
// what to keep. Presets set the boxes, dependency warnings explain what a kept box loses, a backup can be made first,
// the hub's name is typed to confirm and the password asked again (step-up, even at home). Then the hub restarts and
// applies the reset; this page waits for the new process and reloads into the app (or first-time setup).
// Logic: lib/reset.ts; hub: docs/reset.md.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Checkbox } from "@rivetjs/ui/checkbox";
import { Modal } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { RotateCcw, TriangleAlert } from "lucide";
import { api, errorMessage, setToken } from "../api/client.ts";
import type { ResetCategory, ResetPlan, ResetStarted, ResetUser } from "../api/types.ts";
import { bytes } from "../lib/format.ts";
import {
  accountsState,
  blocker,
  emptySelection,
  erasedBytes,
  erasedIds,
  goesToOnboarding,
  isEverything,
  matchingPreset,
  PRESETS,
  presetSelection,
  requestBody,
  staysSignedIn,
  toggleAccounts,
  toggleBox,
  toggleUser,
  warningsFor,
  type ResetSelection,
} from "../lib/reset.ts";
import { FIELD, Panel } from "./common.tsx";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function CategoryRow(props: { cat: ResetCategory; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <li class="flex items-start justify-between gap-3 py-2.5">
      <Checkbox variant={FIELD} isSelected={() => props.checked} onChange={(v: boolean) => props.onChange(v)} label={props.cat.label} description={props.cat.description} />
      <span class="w-28 shrink-0 pt-0.5 text-right text-xs text-muted tabular-nums sm:w-40">
        {props.cat.summary}
        {props.cat.bytes > 0 && <span class="block">{bytes(props.cat.bytes)}</span>}
      </span>
    </li>
  );
}

function UserRow(props: { user: ResetUser; erased: boolean; onChange: (v: boolean) => void }) {
  return (
    <li class="py-1">
      <Checkbox
        variant={FIELD}
        isSelected={() => props.erased}
        onChange={(v: boolean) => props.onChange(v)}
        label={`Erase ${props.user.name}'s account${props.user.is_you ? " (you)" : ""}`}
        description={`${props.user.username} · ${props.user.role}`}
      />
    </li>
  );
}

export function ResetPanel() {
  const open = signal(false);
  const plan = signal<ResetPlan | null>(null);
  const loadError = signal("");
  const sel = signal<ResetSelection>(emptySelection());
  const typed = signal("");
  const busy = signal(false);
  const error = signal("");
  const started = signal<ResetStarted | null>(null);
  const slow = signal(false);

  const warnings = computed(() => {
    const p = plan();
    return p ? warningsFor(p.dependencies, erasedIds(sel())) : [];
  });
  const why = computed(() => {
    const p = plan();
    return p ? blocker(sel(), p, typed()) : "Loading…";
  });

  const openIt = async () => {
    plan.set(null);
    loadError.set("");
    error.set("");
    typed.set("");
    sel.set(emptySelection());
    open.set(true);
    try {
      plan.set(await api.resetPlan());
    } catch (err) {
      loadError.set(errorMessage(err));
    }
  };

  // Wait for a new hub process (uptime shorter than the time since the request), then reload.
  const waitForHub = async (r: ResetStarted) => {
    const since = Date.now();
    for (let i = 0; i < 150; i++) {
      await sleep(2000);
      if (i === 45) slow.set(true);
      try {
        const h = await api.health();
        if (h.uptime_s !== undefined && h.uptime_s * 1000 < Date.now() - since) {
          if (!r.signed_in) setToken(null);
          location.hash = "#/";
          location.reload();
          return;
        }
      } catch {
        // Restarting.
      }
    }
    slow.set(true);
  };

  const submit = async () => {
    const p = plan();
    if (!p || why()) return;
    busy.set(true);
    error.set("");
    try {
      // The hub asks for the password first (401 step_up_required): the step-up dialog opens, then this retries.
      const r = await api.reset(requestBody(sel(), p, typed()));
      open.set(false);
      started.set(r);
      void waitForHub(r);
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };

  return (
    <Panel>
      <h2 class="mb-1 font-semibold">Reset</h2>
      <p class="mb-3 text-sm text-muted">
        Erase some or all of what Alfred keeps: tick what to erase, keep the rest. For example, start fresh but keep your account and AI keys. Only works from your home network.
      </p>
      <Button variant="danger-soft" onPress={() => void openIt()}>
        <Icon icon={RotateCcw} size={16} />
        Choose what to erase…
      </Button>

      <Modal.Content isOpen={open} size="lg" scroll="inside" isDismissable={!busy()}>
        <Modal.Header>
          <Modal.Icon class="bg-danger-soft text-danger">
            <Icon icon={TriangleAlert} size={20} />
          </Modal.Icon>
          <Modal.Heading>Reset Alfred</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-5">
          {() => {
            const p = plan();
            if (loadError())
              return (
                <Alert status="danger">
                  <Alert.Content>
                    <Alert.Title>Could not load what the hub keeps</Alert.Title>
                    <Alert.Description>{loadError()}</Alert.Description>
                  </Alert.Content>
                </Alert>
              );
            if (!p)
              return (
                <div class="grid place-items-center py-10">
                  <Spinner size="md" />
                </div>
              );
            return (
              <>
                {!p.allowed_here && (
                  <Alert status="warning">
                    <Alert.Content>
                      <Alert.Title>Only from your home network</Alert.Title>
                      <Alert.Description>You're connected through remote access. Connect to your home Wi-Fi to reset.</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                {p.last && !p.last.ok && (
                  <Alert status="danger">
                    <Alert.Content>
                      <Alert.Title>The last reset didn't finish</Alert.Title>
                      <Alert.Description>Nothing was erased. {p.last.error ?? ""}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                <section>
                  <h3 class="mb-2 text-sm font-medium">Start from</h3>
                  <div class="flex flex-wrap gap-2">
                    {PRESETS.map((pr) => (
                      <Button size="sm" variant={matchingPreset(sel(), p) === pr.id ? "primary" : "secondary"} onPress={() => sel.set(presetSelection(pr.id, p))}>
                        {pr.label}
                      </Button>
                    ))}
                  </div>
                  <p class="mt-2 text-xs text-muted">{PRESETS.find((pr) => pr.id === matchingPreset(sel(), p))?.description ?? "Or tick the boxes yourself."}</p>
                </section>

                <section>
                  <h3 class="mb-1 text-sm font-medium">Erase</h3>
                  <ul class="divide-y divide-separator">
                    {p.categories.map((c) =>
                      c.id === "accounts" ? (
                        <li class="py-2.5">
                          <div class="flex items-start justify-between gap-3">
                            <Checkbox
                              variant={FIELD}
                              isSelected={() => accountsState(sel(), p) === "all"}
                              isIndeterminate={() => accountsState(sel(), p) === "some"}
                              onChange={(v: boolean) => sel.set(toggleAccounts(sel(), p, v))}
                              label={c.label}
                              description={c.description}
                            />
                            <span class="shrink-0 pt-0.5 text-xs text-muted tabular-nums">{c.summary}</span>
                          </div>
                          <ul class="mt-1 pl-7">
                            {p.users.map((u) => (
                              <UserRow user={u} erased={sel().eraseUsers.includes(u.id)} onChange={(v) => sel.set(toggleUser(sel(), u.id, v))} />
                            ))}
                          </ul>
                        </li>
                      ) : (
                        <CategoryRow cat={c} checked={sel().erase.includes(c.id)} onChange={(v) => sel.set(toggleBox(sel(), c.id, v))} />
                      ),
                    )}
                  </ul>
                </section>

                {warnings().length > 0 && (
                  <Alert status="warning">
                    <Alert.Content>
                      <Alert.Title>Things you keep that use what you erase</Alert.Title>
                      <Alert.Description>
                        <ul class="mt-1 list-disc pl-4">
                          {warnings().map((w) => (
                            <li>{w.message}</li>
                          ))}
                        </ul>
                      </Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}

                <section class="flex flex-col gap-3">
                  <Switch
                    isSelected={() => sel().backupFirst && !sel().erase.includes("backups")}
                    isDisabled={sel().erase.includes("backups")}
                    onChange={(v: boolean) => sel.set({ ...sel(), backupFirst: v })}
                    label="Make a backup first"
                    description={
                      sel().erase.includes("backups")
                        ? "Backups is ticked, so a backup made now would be erased too. Download one from Backups first if you want a copy."
                        : "Saved in Backups before anything is erased; the reset waits for it."
                    }
                  />
                  <p class="text-sm">
                    {erasedIds(sel()).length === 0
                      ? "Nothing ticked yet."
                      : `Erasing ${erasedIds(sel()).length} of ${p.categories.length} kinds of data (${bytes(erasedBytes(sel(), p))}). `}
                    {erasedIds(sel()).length > 0 &&
                      (goesToOnboarding(sel(), p)
                        ? "No account is kept: Alfred starts with first-time setup."
                        : staysSignedIn(sel(), p)
                          ? "You stay signed in on this device."
                          : "")}
                    {erasedIds(sel()).length > 0 &&
                      (isEverything(sel(), p) ? " No copy is kept; this can't be undone." : " A copy of the erased data stays on the hub for 24 hours, then it's deleted.")}
                  </p>
                  <TextField variant={FIELD} label={`Type ${p.hub_name} to confirm`} value={typed} autoComplete="off" />
                </section>
                {error() && (
                  <Alert status="danger">
                    <Alert.Content>
                      <Alert.Title>Could not reset</Alert.Title>
                      <Alert.Description>{error()}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
              </>
            );
          }}
        </Modal.Body>
        <Modal.Footer class="items-center">
          <span class="mr-auto text-xs text-muted">{why()}</span>
          <Button slot="close" variant="secondary" isDisabled={busy()}>
            Cancel
          </Button>
          <Button variant="danger" isPending={busy()} isDisabled={!!why()} onPress={() => void submit()}>
            Erase and restart
          </Button>
        </Modal.Footer>
      </Modal.Content>

      {started() && (
        <div class="fixed inset-0 z-50 grid place-items-center bg-surface p-6" role="status" aria-live="polite">
          <div class="flex max-w-sm flex-col items-center gap-4 text-center">
            <Spinner size="md" />
            <h2 class="text-xl font-semibold">Resetting…</h2>
            <p class="text-sm text-muted">
              {started()!.backup ? `Backup ${started()!.backup} is saved. ` : ""}Alfred will restart and erase what you ticked. This page reloads when it's back
              {started()!.onboarding ? " and opens first-time setup." : "."}
            </p>
            {slow() && <p class="text-sm text-warning">This is taking longer than usual. Check that the hub is powered and on the network; the page keeps trying.</p>}
          </div>
        </div>
      )}
    </Panel>
  );
}

// i18n: strict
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
import { restartDone, type RestartWatch } from "../lib/hubRestart.ts";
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
  type Blocker,
  type ResetSelection,
} from "../lib/reset.ts";
import { hubText, t, tOr } from "../lib/i18n.ts";
import { FIELD, Panel } from "./common.tsx";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Text for a blocker code (lib/reset.ts). */
function blockerText(code: Blocker, hubName: string): string {
  switch (code) {
    case "":
      return "";
    case "not_home":
      return t("admin.reset.blocker.not_home");
    case "staged":
      return t("admin.reset.blocker.staged");
    case "nothing":
      return t("admin.reset.blocker.nothing");
    case "keep_yourself":
      return t("admin.reset.blocker.keep_yourself");
    case "backup_erased":
      return t("admin.reset.blocker.backup_erased");
    case "type_name":
      return t("admin.reset.blocker.type_name", { name: hubName });
  }
}

function CategoryRow(props: { cat: ResetCategory; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <li class="flex items-start justify-between gap-3 py-2.5">
      <Checkbox variant={FIELD} isSelected={() => props.checked} onChange={(v: boolean) => props.onChange(v)} label={hubText(props.cat, "label")} description={hubText(props.cat, "description")} />
      <span class="w-28 shrink-0 pt-0.5 text-end text-xs text-muted tabular-nums sm:w-40">
        {hubText(props.cat, "summary")}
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
        label={props.user.is_you ? t("admin.reset.user.erase_you", { name: props.user.name }) : t("admin.reset.user.erase", { name: props.user.name })}
        description={`${props.user.username} · ${tOr(`common.role.${props.user.role}`, props.user.role)}`}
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
    return p ? blockerText(blocker(sel(), p, typed()), p.hub_name) : t("common.status.loading");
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
  const waitForHub = async (r: ResetStarted, boot?: string) => {
    const watch: RestartWatch = { since: Date.now(), wentDown: false, boot };
    for (let i = 0; i < 150; i++) {
      await sleep(2000);
      if (i === 45) slow.set(true);
      try {
        const h = await api.health();
        if (restartDone(watch, h, Date.now())) {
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
      const before = (await api.health().catch(() => null))?.boot_id;
      const r = await api.reset(requestBody(sel(), p, typed()));
      open.set(false);
      started.set(r);
      void waitForHub(r, before);
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };

  return (
    <Panel class="border-danger/50!">
      <h2 class="mb-1 font-semibold text-danger">{t("admin.reset.title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("admin.reset.intro")}</p>
      <Button variant="danger-soft" onPress={() => void openIt()}>
        <Icon icon={RotateCcw} size={16} />
        {t("admin.reset.open")}
      </Button>

      <Modal.Content isOpen={open} size="lg" scroll="inside" isDismissable={!busy()}>
        <Modal.Header>
          <Modal.Icon class="bg-danger-soft text-danger">
            <Icon icon={TriangleAlert} size={20} />
          </Modal.Icon>
          <Modal.Heading>{t("admin.reset.heading")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-5">
          {() => {
            const p = plan();
            if (loadError())
              return (
                <Alert status="danger">
                  <Alert.Content>
                    <Alert.Title>{t("admin.reset.load_failed")}</Alert.Title>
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
                      <Alert.Title>{t("admin.reset.home_only.title")}</Alert.Title>
                      <Alert.Description>{t("admin.reset.home_only.body")}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                {p.last && !p.last.ok && (
                  <Alert status="danger">
                    <Alert.Content>
                      <Alert.Title>{t("admin.reset.last_failed.title")}</Alert.Title>
                      <Alert.Description>
                        {t("admin.reset.last_failed.body")} {p.last.error ?? ""}
                      </Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                <section>
                  <h3 class="mb-2 text-sm font-medium">{t("admin.reset.start_from")}</h3>
                  <div class="flex flex-wrap gap-2">
                    {PRESETS.map((pr) => (
                      <Button size="sm" variant={matchingPreset(sel(), p) === pr.id ? "primary" : "secondary"} onPress={() => sel.set(presetSelection(pr.id, p))}>
                        {t(pr.labelKey)}
                      </Button>
                    ))}
                  </div>
                  <p class="mt-2 text-xs text-muted">
                    {(() => {
                      const pr = PRESETS.find((x) => x.id === matchingPreset(sel(), p));
                      return pr ? t(pr.descriptionKey) : t("admin.reset.preset.custom_hint");
                    })()}
                  </p>
                </section>

                <section>
                  <h3 class="mb-1 text-sm font-medium">{t("admin.reset.erase")}</h3>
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
                              label={hubText(c, "label")}
                              description={hubText(c, "description")}
                            />
                            <span class="shrink-0 pt-0.5 text-xs text-muted tabular-nums">{hubText(c, "summary")}</span>
                          </div>
                          <ul class="mt-1 ps-7">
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
                      <Alert.Title>{t("admin.reset.warnings_title")}</Alert.Title>
                      <Alert.Description>
                        <ul class="mt-1 list-disc ps-4">
                          {warnings().map((w) => (
                            <li>{hubText(w, "message")}</li>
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
                    label={t("admin.reset.backup_first")}
                    description={sel().erase.includes("backups") ? t("admin.reset.backup_first_erased_hint") : t("admin.reset.backup_first_hint")}
                  />
                  <p class="text-sm">
                    {(() => {
                      const n = erasedIds(sel()).length;
                      if (n === 0) return t("admin.reset.summary.none");
                      const parts = [t("admin.reset.summary.count", { n, total: p.categories.length, size: bytes(erasedBytes(sel(), p)) })];
                      if (goesToOnboarding(sel(), p)) parts.push(t("admin.reset.summary.onboarding"));
                      else if (staysSignedIn(sel(), p)) parts.push(t("admin.reset.summary.signed_in"));
                      parts.push(isEverything(sel(), p) ? t("admin.reset.summary.no_copy") : t("admin.reset.summary.copy_24h"));
                      return parts.join(" ");
                    })()}
                  </p>
                  <TextField variant={FIELD} label={t("admin.reset.confirm_label", { name: p.hub_name })} value={typed} autoComplete="off" />
                </section>
                {error() && (
                  <Alert status="danger">
                    <Alert.Content>
                      <Alert.Title>{t("admin.reset.failed")}</Alert.Title>
                      <Alert.Description>{error()}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
              </>
            );
          }}
        </Modal.Body>
        <Modal.Footer class="items-center">
          <span class="me-auto text-xs text-muted">{why()}</span>
          <Button slot="close" variant="secondary" isDisabled={busy()}>
            {t("common.action.cancel")}
          </Button>
          <Button variant="danger" isPending={busy()} isDisabled={!!why()} onPress={() => void submit()}>
            {t("admin.reset.submit")}
          </Button>
        </Modal.Footer>
      </Modal.Content>

      {started() && (
        <div class="fixed inset-0 z-50 grid place-items-center bg-surface p-6" role="status" aria-live="polite">
          <div class="flex max-w-sm flex-col items-center gap-4 text-center">
            <Spinner size="md" />
            <h2 class="text-xl font-semibold">{t("admin.reset.restarting.title")}</h2>
            <p class="text-sm text-muted">
              {started()!.backup ? `${t("admin.reset.restarting.backup", { name: started()!.backup })} ` : ""}
              {started()!.onboarding ? t("admin.reset.restarting.body_onboarding") : t("admin.reset.restarting.body")}
            </p>
            {slow() && <p class="text-sm text-warning">{t("admin.reset.restarting.slow")}</p>}
          </div>
        </div>
      )}
    </Panel>
  );
}

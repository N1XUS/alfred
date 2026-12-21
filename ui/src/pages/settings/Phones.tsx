// i18n: strict
// Settings › Phones (docs/mobile-api.md): pair the Alfred app with a QR code or short code (the one pairing flow
// for the app; Settings › Remote access only makes browser sign-in links), the paired phones (rename, test
// notification, revoke), who may see your location, and the phone settings admins manage (home Wi-Fi, accuracy,
// history retention, Apple push key).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { Alert } from "@rivetjs/ui/alert";
import { ArrowRight, BellRing, CircleCheck, Copy, Pencil, Plus, Save, Smartphone, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { mobileApi, type LocationVisibility, type PairCode, type Phone } from "../../api/mobile.ts";
import { attempt, isAdmin, isAdminRole, roleOf, user } from "../../api/store.ts";
import type { User } from "../../api/types.ts";
import { FIELD, FormDialog, Loaded, Panel, useLoad } from "../../components/common.tsx";
import { poll, ticker } from "../../components/live.tsx";
import { confirm } from "../../components/confirm.tsx";
import { PairingQr } from "../../components/PairingQr.tsx";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { copy } from "../../lib/clipboard.ts";
import { dateTime, mmss, relativeTime, timeOnly } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { newPhone } from "../../lib/pairing.ts";
import { navigate } from "../../router.ts";

/** How often the open Add phone dialog checks whether the phone has registered. */
const PAIRED_POLL_MS = 2000;
/** How long the "Paired" confirmation shows before the dialog closes itself. */
const PAIRED_CLOSE_MS = 1500;

export function PhonesSection() {
  const loader = useLoad(() => mobileApi.phones());
  const { data: list, reload } = loader;
  return (
    <div class="flex flex-col gap-5">
      <AddPhone onClosed={() => void reload()} />
      <Loaded of={loader} empty={() => <p class="text-sm text-muted">{t("settings.phones.none")}</p>}>
        {(phones) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={phones()} by={(p) => p.id}>
              {(p) => <PhoneRow phone={p()} onChange={() => void reload()} onRemoved={(id) => list.update((l) => (l ?? []).filter((x) => x.id !== id))} />}
            </For>
          </ul>
        )}
      </Loaded>
      <Privacy />
      {isAdmin() && <PhoneSettingsPanel />}
    </div>
  );
}

/** "Add phone": the pairing QR / short-code dialog. `bare`: no panel, the dialog opens right away (the setup journey's
 *  phone step, components/SetupSheet.tsx); `onClosed` also runs when no code could be made. */
export function AddPhone(props: { onClosed: () => void; bare?: boolean }) {
  const open = signal(false);
  const code = signal<PairCode | null>(null);
  const busy = signal(false);
  const forUser = signal("");
  const users = signal<User[]>([]);
  // Phones that existed when the code was made (null: not known yet, the first check takes them), and the one that
  // paired with it (shows the "Paired" state).
  let before: Phone[] | null = null;
  const paired = signal<Phone | null>(null);
  const start = async () => {
    if (isAdmin() && users().length === 0) {
      const u = await attempt(() => api.users(), t("settings.phones.pair_failed"));
      if (u) users.set(u);
    }
    if (!forUser()) forUser.set(user()?.id ?? "");
    if (!(await make()) && props.bare) props.onClosed();
  };
  const make = async (): Promise<boolean> => {
    before = await mobileApi.phones().catch(() => null);
    const c = await attempt(() => mobileApi.pair(forUser() || undefined), t("settings.phones.pair_failed"), undefined, busy);
    if (!c) return false;
    lockedUntil.set(c.short_locked_until);
    paired.set(null);
    code.set(c);
    open.set(true);
    return true;
  };
  if (props.bare) clientEffect(() => void untrack(start));
  // Success: poll the phones list while the dialog is open (no hub event fires on registration) and the tab is
  // visible; a phone that was not there before, for the code's user, means the code was used.
  let checking = false;
  const check = async () => {
    const c = code();
    if (checking || !c || paired() || document.visibilityState !== "visible") return;
    checking = true;
    try {
      const now = await mobileApi.phones();
      if (!before) before = now;
      const found = newPhone(before, now, c.user_id);
      if (found && open()) paired.set(found);
    } catch {
      // Next tick retries; the dialog keeps showing the code.
    } finally {
      checking = false;
    }
  };
  poll(PAIRED_POLL_MS, () => void check(), { when: () => open() && !paired() });
  clientEffect(() => {
    if (!paired()) return;
    const id = setTimeout(() => open.set(false), PAIRED_CLOSE_MS);
    return () => clearTimeout(id);
  });
  // Closed by any means (Done, Esc, backdrop, the close button, auto-close after pairing): drop the code and
  // reload the list.
  let wasOpen = false;
  clientEffect(() => {
    const now = open();
    if (wasOpen && !now) {
      code.set(null);
      paired.set(null);
      props.onClosed();
    }
    wasOpen = now;
  });
  // The phone acts as its user: admins add phones only for users they manage (the owner: anyone).
  const manageable = (u: User) => {
    const me = user();
    return u.id === me?.id || roleOf(me) === "owner" || !isAdminRole(roleOf(u));
  };
  const userItems = computed(() => users().filter(manageable).map((u) => ({ value: u.id, label: u.name || u.username })));
  // Countdown to expiry; short-code lockout (too many wrong codes hub-wide) noticed while the dialog is open.
  const clock = ticker(1000, () => open());
  const lockedUntil = signal<string | null>(null);
  poll(
    5000,
    () =>
      void mobileApi
        .pairStatus()
        .then((st) => lockedUntil.set(st.short_locked_until))
        .catch(() => undefined),
    { when: () => open() && !paired() },
  );
  const left = computed(() => {
    const exp = code()?.expires_at;
    return exp && clock() ? Math.max(0, Math.round((Date.parse(exp) - clock()) / 1000)) : null;
  });
  const locked = computed(() => lockedUntil() ?? code()?.short_locked_until ?? null);
  const shortCode = computed(() => (locked() ? null : (code()?.short_code ?? null)));
  const hubAddress = computed(() => (code()?.payload.local_url ?? "").replace(/^http:\/\//, ""));
  const remoteAddress = computed(() => (code()?.payload.remote_url ?? "").replace(/^https?:\/\//, ""));
  const checkCode = computed(() => {
    const c = code()?.check_code ?? "";
    return c.length === 6 ? `${c.slice(0, 3)} ${c.slice(3)}` : c;
  });
  const dialog = (
      <Modal.Content isOpen={open} size="md">
        <Modal.Header>
          <Modal.Heading>{t("settings.phones.add_title")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <Show
            when={paired()}
            keyed
            fallback={
              <div class="flex flex-col items-center gap-4">
                {isAdmin() && userItems().length > 1 && (
                  <Pick
                    class="w-full"
                    label={t("settings.phones.for_user")}
                    items={userItems()}
                    value={forUser}
                    onChange={() => void make()}
                  />
                )}
                <Show when={code()?.qr} keyed>
                  {(qr) => (
                    <PairingQr value={qr()} size={208} label={t("settings.phones.qr")}>
                      {remoteAddress() && (
                        <p class="text-center text-xs text-muted">
                          {t("settings.phones.remote_in_code")}{" "}
                          <span class="font-mono" dir="ltr">
                            {remoteAddress()}
                          </span>
                        </p>
                      )}
                    </PairingQr>
                  )}
                </Show>
                <Show when={shortCode()} keyed>
                  {(sc) => (
                    <div class="flex flex-col items-center gap-2 self-stretch rounded-xl border border-separator px-3 py-3">
                      <p class="text-sm text-muted">{t("settings.phones.short_title")}</p>
                      <div class="flex items-center gap-1" dir="ltr">
                        <span
                          class="select-all font-mono text-3xl font-semibold tracking-[0.18em] tabular-nums"
                          aria-label={t("settings.phones.short_aria", { code: sc().split("").join(" ") })}
                        >
                          {sc()}
                        </span>
                        <Tip label={t("settings.phones.short_copy")}>
                          <Button isIconOnly size="sm" variant="ghost" aria-label={t("settings.phones.short_copy")} onPress={() => void copy(sc().replace("-", ""))}>
                            <Icon icon={Copy} size={16} />
                          </Button>
                        </Tip>
                      </div>
                      <p class="text-sm">
                        {t("settings.phones.hub_address")}{" "}
                        <span class="font-mono font-semibold" dir="ltr">
                          {hubAddress()}
                        </span>
                      </p>
                      <p class="text-sm">
                        {t("settings.phones.check_label")}{" "}
                        <span class="font-mono font-semibold tabular-nums" dir="ltr">
                          {checkCode()}
                        </span>
                      </p>
                      <p class="text-center text-xs text-muted">{t("settings.phones.check_hint")}</p>
                    </div>
                  )}
                </Show>
                <Show when={locked()} keyed>
                  {(until) => (
                    <Alert status="warning" class="self-stretch">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Description>{t("settings.phones.short_locked", { time: timeOnly(until()) })}</Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                </Show>
                <ol class="list-decimal self-stretch ps-5 text-sm text-muted">
                  <li>{t("settings.phones.step1")}</li>
                  <li>{shortCode() ? t("settings.phones.step2_short") : t("settings.phones.step2_qr")}</li>
                  <li>{t("settings.phones.step3")}</li>
                </ol>
                <p class="text-xs text-muted" aria-live="polite">
                  {left() === 0
                    ? t("settings.phones.short_expired")
                    : left() != null
                      ? `${t("settings.phones.expires_in", { time: mmss(left() ?? 0) })} ${t("settings.phones.waiting")}`
                      : t("settings.phones.expires", { time: dateTime(code()?.expires_at ?? "") })}
                </p>
                <div class="flex flex-wrap items-center gap-x-2 self-stretch text-xs text-muted">
                  <span>{t("settings.phones.browser_hint")}</span>
                  <Button
                    variant="ghost"
                    size="sm"
                    onPress={() => {
                      open.set(false);
                      navigate("/settings/remote");
                    }}
                  >
                    {t("settings.phones.browser_link")}
                    <Icon icon={ArrowRight} size={14} class="rtl:-scale-x-100" />
                  </Button>
                </div>
              </div>
            }
          >
            {(p) => (
              <div class="flex flex-col items-center gap-3 py-6 text-center" role="status">
                <Icon icon={CircleCheck} size={48} class="text-success" />
                <p class="text-lg font-semibold">{t("settings.phones.paired")}</p>
                <p class="text-sm text-muted">{t("settings.phones.paired_body", { name: p().name })}</p>
              </div>
            )}
          </Show>
        </Modal.Body>
        <Modal.Footer>
          {!paired() && (
            <>
              <Button variant="secondary" isPending={busy()} onPress={make}>
                {t("settings.phones.new_code")}
              </Button>
              <Button variant="tertiary" isDisabled={!code()?.qr} onPress={() => void copy(code()?.qr ?? "")}>
                {t("settings.phones.copy_code")}
              </Button>
            </>
          )}
          <Button slot="close" variant="primary">
            {t("common.action.done")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
  );
  if (props.bare) return dialog;
  return (
    <Panel>
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div class="min-w-[14rem] flex-1">
          <h2 class="mb-1 font-semibold">{t("settings.phones.app_title")}</h2>
          <p class="text-sm text-muted">{t("settings.phones.app_hint")}</p>
        </div>
        <Button variant="primary" isPending={busy()} onPress={start}>
          <Icon icon={Plus} size={16} />
          {t("settings.phones.add")}
        </Button>
      </div>
      {dialog}
    </Panel>
  );
}

function PhoneRow(props: { phone: Phone; onChange: () => void; onRemoved: (id: string) => void }) {
  const renameOpen = signal(false);
  const name = signal("");
  const saving = signal(false);
  const testing = signal(false);
  const p = () => props.phone;
  const details = () =>
    [
      p().model,
      p().os && `${p().os} ${p().os_version}`.trim(),
      p().app_version && t("settings.phones.app_version", { version: p().app_version }),
      p().battery != null && t("settings.phones.battery", { n: p().battery ?? 0 }),
    ]
      .filter(Boolean)
      .join(" · ");
  const rename = async () => {
    const n = name().trim();
    if (!n) return;
    const ok = await attempt(() => mobileApi.rename(p().id, n), t("settings.phones.rename_failed"), undefined, saving);
    if (ok) {
      renameOpen.set(false);
      props.onChange();
    }
  };
  const revoke = async () => {
    const yes = await confirm({
      title: t("settings.phones.revoke_q", { name: p().name }),
      body: t("settings.phones.revoke_body"),
      confirmLabel: t("settings.phones.revoke"),
    });
    if (!yes) return;
    const ok = await attempt(() => mobileApi.revoke(p().id), t("settings.phones.revoke_failed"), t("settings.phones.revoked"));
    if (ok) props.onRemoved(p().id);
  };
  const test = () => attempt(() => mobileApi.test(p().id), t("settings.phones.test_failed"), t("settings.phones.test_sent"), testing);
  return (
    <li class="flex flex-wrap items-center gap-3 px-4 py-3">
      <Icon icon={Smartphone} size={18} class="shrink-0 text-muted" />
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-medium">
          {p().name}
          {isAdmin() && p().user_name && <span class="ms-2 text-xs font-normal text-muted">{p().user_name}</span>}
        </p>
        <p class="truncate text-xs text-muted">{details()}</p>
        <p class="truncate text-xs text-muted">
          {p().last_seen ? t("settings.phones.last_seen", { when: relativeTime(p().last_seen) }) : t("settings.phones.never_seen")}
        </p>
      </div>
      <Chip size="sm" variant="soft" color={p().push ? "success" : "default"}>
        {p().push ? t("settings.phones.push_on") : t("settings.phones.push_off")}
      </Chip>
      <Tip label={t("settings.phones.test")}>
        <Button isIconOnly size="sm" variant="ghost" aria-label={t("settings.phones.test")} isDisabled={!p().push} isPending={testing()} onPress={test}>
          <Icon icon={BellRing} size={14} />
        </Button>
      </Tip>
      <Tip label={t("settings.phones.rename")}>
        <Button
          isIconOnly
          size="sm"
          variant="ghost"
          aria-label={t("settings.phones.rename")}
          onPress={() => {
            name.set(p().name);
            renameOpen.set(true);
          }}
        >
          <Icon icon={Pencil} size={14} />
        </Button>
      </Tip>
      <Tip label={t("settings.phones.revoke")}>
        <Button isIconOnly size="sm" variant="ghost" aria-label={t("settings.phones.revoke_named", { name: p().name })} onPress={revoke}>
          <Icon icon={Trash2} size={14} />
        </Button>
      </Tip>
      <FormDialog open={renameOpen} title={t("settings.phones.rename")} pending={saving()} isDisabled={!name().trim()} onSave={rename}>
        <TextField variant={FIELD} label={t("settings.phones.name")} value={name} autoComplete="off" />
      </FormDialog>
    </li>
  );
}

function Privacy() {
  const vis = signal<string>("everyone");
  useLoad(() => mobileApi.privacy(), { onLoad: (v) => vis.set(v.visibility) });
  const items = [
    { value: "everyone", label: t("settings.phones.vis_everyone") },
    { value: "admins", label: t("settings.phones.vis_admins") },
    { value: "only_me", label: t("settings.phones.vis_only_me") },
  ];
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("settings.phones.privacy_title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("settings.phones.privacy_hint")}</p>
      <Pick
        aria-label={t("settings.phones.privacy_title")}
        items={items}
        value={vis}
        onChange={(v) => void attempt(() => mobileApi.setPrivacy(v as LocationVisibility), t("settings.phones.save_failed"), t("settings.phones.saved"))}
      />
    </Panel>
  );
}

function PhoneSettingsPanel() {
  const ssids = signal("");
  const accuracy = signal("200");
  const retention = signal("30");
  const keyId = signal("");
  const teamId = signal("");
  const bundleId = signal("");
  const env = signal("production");
  const keyP8 = signal("");
  const keySet = signal(false);
  const saving = signal(false);
  const fill = (s: Awaited<ReturnType<typeof mobileApi.settings>>) => {
    ssids.set(s.home_ssids.join(", "));
    accuracy.set(String(s.min_accuracy_m));
    retention.set(String(s.location_retention_days));
    keyId.set(s.apns.key_id);
    teamId.set(s.apns.team_id);
    bundleId.set(s.apns.bundle_id);
    env.set(s.apns.environment);
    keySet.set(s.apns.key_set);
    keyP8.set("");
  };
  useLoad(() => mobileApi.settings(), { onLoad: fill });
  const save = async () => {
    const s = await attempt(
      () =>
        mobileApi.saveSettings({
          home_ssids: ssids()
            .split(",")
            .map((x) => x.trim())
            .filter(Boolean),
          min_accuracy_m: Number(accuracy()) || 200,
          location_retention_days: Math.round(Number(retention()) || 30),
          apns: { key_id: keyId(), team_id: teamId(), bundle_id: bundleId(), environment: env(), key_p8: keyP8().trim() || undefined },
        }),
      t("settings.phones.save_failed"),
      t("settings.phones.saved"),
      saving,
    );
    if (s) fill(s);
  };
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("settings.phones.settings_title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("settings.phones.settings_hint")}</p>
      <div class="grid gap-3 sm:grid-cols-2">
        <div class="sm:col-span-2">
          <TextField variant={FIELD} label={t("settings.phones.home_ssids")} description={t("settings.phones.home_ssids_hint")} value={ssids} autoComplete="off" />
        </div>
        <TextField variant={FIELD} type="number" label={t("settings.phones.accuracy")} description={t("settings.phones.accuracy_hint")} value={accuracy} />
        <TextField variant={FIELD} type="number" label={t("settings.phones.retention")} description={t("settings.phones.retention_hint")} value={retention} />
      </div>
      <h3 class="mb-1 mt-5 text-sm font-semibold">{t("settings.phones.apns_title")}</h3>
      <p class="mb-3 text-sm text-muted">{t("settings.phones.apns_hint")}</p>
      <div class="grid gap-3 sm:grid-cols-2">
        <TextField variant={FIELD} label={t("settings.phones.key_id")} value={keyId} autoComplete="off" />
        <TextField variant={FIELD} label={t("settings.phones.team_id")} value={teamId} autoComplete="off" />
        <TextField variant={FIELD} label={t("settings.phones.bundle_id")} value={bundleId} autoComplete="off" />
        <Pick
          label={t("settings.phones.environment")}
          items={[
            { value: "production", label: t("settings.phones.env_production") },
            { value: "sandbox", label: t("settings.phones.env_sandbox") },
          ]}
          value={env}
        />
        <div class="flex flex-col gap-1 sm:col-span-2">
          <span class="text-sm font-medium">{t("settings.phones.key_p8")}</span>
          <TextArea
            variant={FIELD}
            aria-label={t("settings.phones.key_p8")}
            class="min-h-[6rem] w-full font-mono text-xs"
            placeholder={keySet() ? t("settings.phones.key_stored") : t("settings.phones.key_placeholder")}
            value={() => keyP8()}
            onInput={(e) => keyP8.set(e.currentTarget.value)}
          />
        </div>
      </div>
      <div class="mt-4">
        <Button variant="primary" isPending={saving()} onPress={save}>
          <Icon icon={Save} size={16} />
          {t("common.action.save")}
        </Button>
      </div>
    </Panel>
  );
}

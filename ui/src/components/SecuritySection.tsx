// i18n: strict
// Settings → Security: two-factor sign-in (TOTP enrol, recovery codes, turn off) and, for admins, protection settings
// (step-up from away, history windows, log retention, guest cleanup), home networks, the access log and login sources
// that are being slowed down after failed sign-ins.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { QRCode } from "@rivetjs/ui/qr-code";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { Copy, Download, House, KeyRound, Plus, RefreshCw, ShieldCheck, ShieldOff, Unlock, X } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, entityName, isAdmin, user } from "../api/store.ts";
import type { AccessEntry, BlockedLogin, HistoryWindows, SecuritySettings } from "../api/types.ts";
import { FIELD, Panel, Loaded, useLoad, FormDialog } from "./common.tsx";
import { OtpField } from "./OtpField.tsx";
import { Pick } from "./Pick.tsx";
import { dateTime, relativeTime } from "../lib/format.ts";
import { accessSentence, KIND_LABEL, outcomeColor } from "../lib/access.ts";
import { copy } from "../lib/clipboard.ts";
import { t } from "../lib/i18n.ts";

export function SecuritySection() {
  return (
    <div class="flex flex-col gap-5">
      <TwoFactorPanel />
      {untrack(isAdmin) && <SecuritySettingsPanel />}
      {untrack(isAdmin) && <TrustedNetworksPanel />}
      {untrack(isAdmin) && <AccessLogPanel />}
      {untrack(isAdmin) && <FailedLoginsPanel />}
    </div>
  );
}

/** Pick options from `values` (plus the current value when it is not one of them). */
function choices(values: readonly (number | null)[], current: number | null, label: (v: number | null) => string): { value: string; label: string }[] {
  const all = values.includes(current) ? values : [...values, current].sort((a, b) => (a ?? Infinity) - (b ?? Infinity));
  return all.map((v) => ({ value: v === null ? "" : String(v), label: label(v) }));
}

const hoursLabel = (h: number | null): string =>
  h === null ? t("admin.security.unit.unlimited") : h >= 24 && h % 24 === 0 ? t("admin.security.unit.days", { n: h / 24 }) : t("admin.security.unit.hours", { n: h });
const daysLabel = (d: number | null): string => t("admin.security.unit.days", { n: d ?? 0 });
const minutesLabel = (m: number | null): string => t("admin.security.unit.minutes", { n: m ?? 0 });

/** Admins: step-up from away, log retention, history window per role, guest cleanup. */
function SecuritySettingsPanel() {
  const loader = useLoad(() => api.security());
  const data = loader.data;
  const saving = signal(false);
  const save = async (patch: Partial<SecuritySettings>) => {
    const cur = data();
    if (!cur) return;
    const { audit_entries: _, ...rest } = cur;
    const r = await attempt(() => api.saveSecurity({ ...rest, ...patch }), t("admin.security.save_failed"), t("common.status.saved"), saving);
    if (r) data.set(r);
  };
  const setWindow = (role: keyof HistoryWindows, v: string) => {
    const cur = data();
    if (cur) void save({ history_hours: { ...cur.history_hours, [role]: v === "" ? null : Number(v) } });
  };
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("admin.security.protection.title")}</h2>
      <p class="mb-4 text-sm text-muted">{t("admin.security.protection.intro")}</p>
      <Loaded of={loader}>
        {() => (
          <div class="flex flex-col gap-5">
            <div class="flex flex-col gap-3">
              <Switch
                isSelected={() => data()!.step_up}
                isDisabled={saving()}
                onChange={(v: boolean) => void save({ step_up: v })}
                label={t("admin.security.step_up.label")}
              />
              <p class="-mt-1 text-xs text-muted">{t("admin.security.step_up.hint")}</p>
              {data()!.step_up && (
                <Pick
                  class="max-w-xs"
                  label={t("admin.security.step_up.minutes")}
                  items={choices([1, 2, 5, 10, 15, 30, 60], data()!.step_up_minutes, minutesLabel)}
                  value={String(data()!.step_up_minutes)}
                  isDisabled={saving()}
                  onChange={(v) => void save({ step_up_minutes: Number(v) })}
                />
              )}
            </div>
            <div class="flex flex-col gap-2">
              <h3 class="text-sm font-medium">{t("admin.security.history.title")}</h3>
              <p class="text-xs text-muted">{t("admin.security.history.hint")}</p>
              <div class="grid gap-3 sm:grid-cols-3">
                <Pick
                  label={t("admin.security.history.members")}
                  items={choices([null, 24, 72, 168, 720, 8760], data()!.history_hours.member, hoursLabel)}
                  value={data()!.history_hours.member === null ? "" : String(data()!.history_hours.member)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("member", v)}
                />
                <Pick
                  label={t("admin.security.history.restricted")}
                  items={choices([1, 6, 12, 24, 72, 168, 720], data()!.history_hours.restricted, hoursLabel)}
                  value={String(data()!.history_hours.restricted)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("restricted", v)}
                />
                <Pick
                  label={t("admin.security.history.guests")}
                  items={choices([1, 6, 12, 24, 72, 168, 720], data()!.history_hours.guest, hoursLabel)}
                  value={String(data()!.history_hours.guest)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("guest", v)}
                />
              </div>
            </div>
            <div class="grid gap-3 sm:grid-cols-2">
              <Pick
                label={t("admin.security.audit_days")}
                items={choices([7, 30, 90, 180, 365], data()!.audit_days, daysLabel)}
                value={String(data()!.audit_days)}
                description={t("admin.security.audit_entries", { n: data()!.audit_entries ?? 0, max: 20000 })}
                isDisabled={saving()}
                onChange={(v) => void save({ audit_days: Number(v) })}
              />
              <Pick
                label={t("admin.security.guest_cleanup")}
                items={choices([1, 3, 7, 14, 30, 90], data()!.guest_cleanup_days, daysLabel)}
                value={String(data()!.guest_cleanup_days)}
                description={t("admin.security.guest_cleanup_hint")}
                isDisabled={saving()}
                onChange={(v) => void save({ guest_cleanup_days: Number(v) })}
              />
            </div>
          </div>
        )}
      </Loaded>
    </Panel>
  );
}

/** Outcome → label key. */
const OUTCOME_LABEL: Record<AccessEntry["outcome"], string> = {
  ok: "admin.security.log.allowed",
  denied: "admin.security.log.refused",
  failed: "admin.security.log.failed",
};

const outcomeItems = () => [
  { value: "", label: t("admin.security.log.any_result") },
  ...(["ok", "denied", "failed"] as const).map((o) => ({ value: o, label: t(OUTCOME_LABEL[o]) })),
];

/** Admins: who signed in, unlocked, opened links, changed access… newest first, filterable, paged. */
function AccessLogPanel() {
  const who = signal("");
  const kind = signal("");
  const outcome = signal("");
  const rows = signal<AccessEntry[]>([]);
  const kinds = signal<string[]>([]);
  const next = signal<string | null>(null);
  const loading = signal(false);
  const error = signal("");
  const people = useLoad(() => api.users());
  const load = async (more = false) => {
    loading.set(true);
    error.set("");
    try {
      const page = await api.accessLog({
        user_id: who() || undefined,
        kind: kind() || undefined,
        outcome: (outcome() || undefined) as AccessEntry["outcome"] | undefined,
        before: more ? (next() ?? undefined) : undefined,
        limit: 50,
      });
      rows.update((r) => (more ? [...r, ...page.entries] : page.entries));
      next.set(page.next);
      if (page.kinds.length) kinds.set(page.kinds);
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      loading.set(false);
    }
  };
  clientEffect(() => {
    who();
    kind();
    outcome();
    void untrack(() => load());
  });
  const userItems = () => [{ value: "", label: t("admin.security.log.everyone") }, ...(people.data() ?? []).map((u) => ({ value: u.id, label: u.name || u.username }))];
  const kindItems = () => [{ value: "", label: t("admin.security.log.everything") }, ...kinds().map((k) => ({ value: k, label: KIND_LABEL[k] ?? k.replace(/_/g, " ") }))];
  return (
    <Panel>
      <div class="mb-3 flex items-start justify-between gap-3">
        <div>
          <h2 class="mb-1 font-semibold">{t("admin.security.log.title")}</h2>
          <p class="text-sm text-muted">{t("admin.security.log.intro")}</p>
        </div>
        <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.security.refresh")} isDisabled={loading()} onPress={() => void load()}>
          <Icon icon={RefreshCw} size={14} />
        </Button>
      </div>
      <div class="mb-3 grid gap-2 sm:grid-cols-3">
        <Pick aria-label={t("admin.security.log.person")} items={userItems()} value={who} />
        <Pick aria-label={t("admin.security.log.what")} items={kindItems()} value={kind} />
        <Pick aria-label={t("admin.security.log.result")} items={outcomeItems()} value={outcome} />
      </div>
      {error() && <p class="py-2 text-sm text-danger">{error()}</p>}
      {rows().length === 0 && !loading() && !error() ? (
        <p class="py-4 text-center text-sm text-muted">{who() || kind() || outcome() ? t("admin.security.log.empty_filtered") : t("admin.security.log.empty")}</p>
      ) : (
        <ul class="divide-y divide-separator">
          <For each={rows()} by={(e) => e.id}>
            {(e) => (
              <li class="flex items-start gap-3 py-2.5">
                <div class="min-w-0 flex-1">
                  <p class="text-sm">{accessSentence(e(), (id) => entityName(id), (iso) => dateTime(iso))}</p>
                  <p class="text-xs text-muted" title={dateTime(e().at)}>
                    {[relativeTime(e().at), e().source === "relay" ? t("admin.security.log.from_away") : "", e().ip ?? ""].filter(Boolean).join(" · ")}
                  </p>
                </div>
                {e().outcome !== "ok" && (
                  <Chip size="sm" variant="soft" color={outcomeColor(e().outcome)}>
                    {t(OUTCOME_LABEL[e().outcome])}
                  </Chip>
                )}
              </li>
            )}
          </For>
        </ul>
      )}
      {next() && (
        <Button variant="secondary" size="sm" class="mt-3 self-start" isPending={loading()} onPress={() => void load(true)}>
          {t("admin.security.log.show_older")}
        </Button>
      )}
    </Panel>
  );
}

function TwoFactorPanel() {
  const loader = useLoad(() => api.mfaStatus());
  const { data: status, reload: load } = loader;

  // Enrolment dialog: QR + secret, then a code; then the recovery codes (shown once).
  const setupOpen = signal(false);
  const secret = signal("");
  const uri = signal("");
  const code = signal("");
  const busy = signal(false);
  const codes = signal<string[]>([]);
  const codesOpen = signal(false);

  const startSetup = async () => {
    const r = await attempt(() => api.mfaSetup(), t("admin.security.mfa.setup_failed"));
    if (!r) return;
    secret.set(r.secret);
    uri.set(r.uri);
    code.set("");
    setupOpen.set(true);
  };

  const finishSetup = async () => {
    if (!code().trim()) return;
    const r = await attempt(() => api.mfaEnable(code().trim()), t("admin.security.mfa.enable_failed"), t("admin.security.mfa.enabled"), busy);
    if (!r) return;
    setupOpen.set(false);
    secret.set("");
    uri.set("");
    showCodes(r.recovery_codes);
    const u = user();
    if (u) user.set({ ...u, mfa: true });
    void load();
  };

  const showCodes = (list: string[]) => {
    codes.set(list);
    codesOpen.set(true);
  };

  // New recovery codes (needs a current app code).
  const regenOpen = signal(false);
  const regenCode = signal("");
  const regenerate = async () => {
    if (!regenCode().trim()) return;
    const r = await attempt(() => api.mfaRecoveryCodes(regenCode().trim()), t("admin.security.mfa.regen_failed"), undefined, busy);
    if (!r) return;
    regenOpen.set(false);
    regenCode.set("");
    showCodes(r.recovery_codes);
    void load();
  };

  // Turn off (needs the password).
  const offOpen = signal(false);
  const password = signal("");
  const turnOff = async () => {
    if (!password()) return;
    const r = await attempt(() => api.mfaDisable(password()), t("admin.security.mfa.disable_failed"), t("admin.security.mfa.disabled"), busy);
    if (!r) return;
    offOpen.set(false);
    password.set("");
    const u = user();
    if (u) user.set({ ...u, mfa: false });
    void load();
  };

  const codesText = () => codes().join("\n");
  const copyCodes = () => copy(codesText(), t("common.action.copied"), t("admin.security.codes.copy_failed"));
  const downloadCodes = () => {
    const blob = new Blob([`${t("admin.security.codes.file_title", { name: user()?.username ?? "" })}\n${t("admin.security.codes.file_once")}\n\n${codesText()}\n`], {
      type: "text/plain",
    });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "alfred-recovery-codes.txt"; // i18n-ignore
    a.click();
    URL.revokeObjectURL(a.href);
  };

  return (
    <Panel>
      <Loaded of={loader}>
        {() => (
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div class="min-w-[14rem] flex-1">
              <h2 class="mb-1 flex items-center gap-2 font-semibold">
                {t("admin.security.mfa.title")}
                {status()!.enabled ? (
                  <Chip size="sm" variant="soft" color="success">
                    {t("common.state.on")}
                  </Chip>
                ) : (
                  <Chip size="sm" variant="soft">
                    {t("common.state.off")}
                  </Chip>
                )}
              </h2>
              <p class="text-sm text-muted">
                {status()!.enabled
                  ? t("admin.security.mfa.on_body", { n: status()!.recovery_codes_left ?? 0 })
                  : t("admin.security.mfa.off_body")}
              </p>
              {status()!.enabled && (status()!.recovery_codes_left ?? 0) <= 2 && (
                <p class="mt-1 text-xs text-warning">{t("admin.security.mfa.few_codes")}</p>
              )}
            </div>
            {status()!.enabled ? (
              <div class="flex flex-wrap gap-2">
                <Button variant="secondary" size="sm" onPress={() => regenOpen.set(true)}>
                  <Icon icon={RefreshCw} size={14} />
                  {t("admin.security.codes.new")}
                </Button>
                <Button variant="danger-soft" size="sm" onPress={() => offOpen.set(true)}>
                  <Icon icon={ShieldOff} size={14} />
                  {t("admin.security.mfa.turn_off")}
                </Button>
              </div>
            ) : (
              <Button variant="primary" onPress={startSetup}>
                <Icon icon={ShieldCheck} size={16} />
                {t("admin.security.mfa.turn_on")}
              </Button>
            )}
          </div>
        )}
      </Loaded>

      <FormDialog open={setupOpen} title={t("admin.security.mfa.setup_title")} size="sm" placement="center" saveLabel={t("admin.security.mfa.turn_on")} pending={busy()} onSave={finishSetup}>
        <form
          class="flex flex-col items-center gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void finishSetup();
          }}
        >
          <p class="text-center text-sm text-muted">{t("admin.security.mfa.scan")}</p>
          <div class="rounded-2xl bg-white p-3">
            <QRCode value={() => uri()} size={200} aria-label={t("admin.security.mfa.qr_label")} />
          </div>
          <details class="w-full text-center text-xs text-muted">
            <summary class="cursor-pointer">{t("admin.security.mfa.cant_scan")}</summary>
            <p class="mt-2 break-all font-mono text-sm text-foreground select-all" dir="ltr">{secret().replace(/(.{4})/g, "$1 ").trim()}</p>
          </details>
          <OtpField label={t("admin.security.mfa.code_label")} value={code} isDisabled={busy()} onComplete={() => void finishSetup()} />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <Modal.Content isOpen={codesOpen} size="sm" placement="center" isDismissable={false}>
        <Modal.Header>
          <Modal.Heading>{t("admin.security.codes.save_title")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <p class="mb-3 text-sm text-muted">{t("admin.security.codes.save_body")}</p>
          <ul class="grid grid-cols-2 gap-x-4 gap-y-1 rounded-xl bg-default p-3 font-mono text-sm select-all" dir="ltr">
            <For each={codes()} by={(c) => c}>
              {(c) => <li>{c()}</li>}
            </For>
          </ul>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={copyCodes}>
            <Icon icon={Copy} size={14} />
            {t("common.action.copy")}
          </Button>
          <Button variant="ghost" onPress={downloadCodes}>
            <Icon icon={Download} size={14} />
            {t("admin.security.codes.download")}
          </Button>
          <Button
            slot="close"
            variant="primary"
            onPress={() => {
              codes.set([]);
            }}
          >
            {t("admin.security.codes.saved_them")}
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <FormDialog open={regenOpen} title={t("admin.security.codes.new")} size="sm" saveIcon={KeyRound} saveLabel={t("admin.security.codes.make_new")} pending={busy()} onSave={regenerate}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void regenerate();
          }}
        >
          <p class="text-sm text-muted">{t("admin.security.codes.old_stop")}</p>
          <OtpField label={t("admin.security.codes.code_label")} value={regenCode} autoFocus isDisabled={busy()} onComplete={() => void regenerate()} />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <FormDialog open={offOpen} title={t("admin.security.mfa.turn_off_q")} size="sm" saveLabel={t("admin.security.mfa.turn_off")} danger pending={busy()} onSave={turnOff}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void turnOff();
          }}
        >
          <p class="text-sm text-muted">{t("admin.security.mfa.turn_off_body")}</p>
          <TextField variant={FIELD} label={t("admin.security.mfa.password")} type="password" value={password} autoComplete="current-password" isRequired />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </Panel>
  );
}

/** Private IPv4 address → its /24 (the usual home network); otherwise null. */
function homeNetworkOf(ip: string): string | null {
  const m = /^(?:::ffff:)?(\d+)\.(\d+)\.(\d+)\.\d+$/.exec(ip);
  if (!m) return null;
  const [a, b] = [Number(m[1]), Number(m[2])];
  const priv = a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
  return priv ? `${m[1]}.${m[2]}.${m[3]}.0/24` : null;
}

function TrustedNetworksPanel() {
  const loader = useLoad(() => api.trustedNetworks());
  const data = loader.data;
  const draft = signal("");
  const saving = signal(false);

  const save = async (networks: string[]) => {
    const r = await attempt(() => api.setTrustedNetworks(networks), t("admin.security.networks.save_failed"), t("common.status.saved"), saving);
    if (r) {
      data.set(r);
      draft.set("");
    }
  };
  const add = (n: string) => {
    const v = n.trim();
    if (v) void save([...(data()?.networks ?? []), v]);
  };
  const suggestion = () => {
    const d = data();
    if (!d || d.via_relay) return null;
    const n = homeNetworkOf(d.your_ip);
    return n && !d.networks.includes(n) ? n : null;
  };

  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("admin.security.networks.title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("admin.security.networks.intro")}</p>
      <Loaded of={loader}>
        {() => (
          <div class="flex flex-col gap-3">
            {data()!.networks.length ? (
              <ul class="flex flex-wrap gap-2">
                <For each={data()!.networks} by={(n) => n}>
                  {(n) => (
                    <li class="flex items-center gap-1 rounded-full bg-default py-1 ps-3 pe-1 font-mono text-sm" dir="ltr">
                      {n()}
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        class="size-6 min-w-6"
                        aria-label={t("admin.security.networks.remove", { network: n() })}
                        isDisabled={saving()}
                        onPress={() => save(data()!.networks.filter((x) => x !== n()))}
                      >
                        <Icon icon={X} size={12} />
                      </Button>
                    </li>
                  )}
                </For>
              </ul>
            ) : (
              <p class="text-sm text-muted">{t("admin.security.networks.none")}</p>
            )}
            <form
              class="flex items-end gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                add(draft());
              }}
            >
              <TextField
                class="flex-1"
                variant={FIELD}
                label={t("admin.security.networks.add_label")}
                value={draft}
                // i18n-ignore
                placeholder="192.168.1.0/24"
                dir="ltr"
                spellCheck={false}
                autoComplete="off"
              />
              <Button type="submit" variant="secondary" isPending={saving()} isDisabled={!draft().trim()}>
                <Icon icon={Plus} size={14} />
                {t("common.action.add")}
              </Button>
            </form>
            <p class="text-xs text-muted">
              {t(
                data()!.via_relay
                  ? "admin.security.networks.you_relay"
                  : data()!.trusted_here
                    ? "admin.security.networks.you_home"
                    : "admin.security.networks.you_other",
                { ip: data()!.your_ip },
              )}
            </p>
            {suggestion() && (
              <Button variant="tertiary" size="sm" class="self-start" isDisabled={saving()} onPress={() => add(suggestion()!)}>
                <Icon icon={House} size={14} />
                {t("admin.security.networks.add_this", { network: suggestion()! })}
              </Button>
            )}
          </div>
        )}
      </Loaded>
    </Panel>
  );
}

/** `ip|username` → "username from ip"; `mfa|id` → two-factor codes. */
function describe(b: BlockedLogin): string {
  if (b.key.startsWith("mfa|")) return t("admin.security.failed.mfa_key");
  const [ip, name] = b.key.split("|");
  return name ? t("admin.security.failed.account_from", { name, ip }) : t("admin.security.failed.any_from", { ip });
}

function FailedLoginsPanel() {
  const loader = useLoad(() => api.blockedLogins());
  const load = loader.reload;

  const unblock = async (b: BlockedLogin) => {
    const r = await attempt(() => api.unblockLogin(b.key), t("admin.security.failed.clear_failed"), t("admin.security.failed.cleared"));
    if (r) void load();
  };

  return (
    <Panel>
      <div class="mb-3 flex items-start justify-between gap-3">
        <div>
          <h2 class="mb-1 font-semibold">{t("admin.security.failed.title")}</h2>
          <p class="text-sm text-muted">{t("admin.security.failed.intro")}</p>
        </div>
        <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.security.refresh")} onPress={load}>
          <Icon icon={RefreshCw} size={14} />
        </Button>
      </div>
      <Loaded of={loader} empty={() => <p class="py-4 text-center text-sm text-muted">{t("admin.security.failed.empty")}</p>}>
        {(list) => (
          <ul class="divide-y divide-separator">
            <For each={list()} by={(b) => b.key}>
              {(b) => (
                <li class="flex items-center gap-3 py-2.5">
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{describe(b())}</p>
                    <p class="text-xs text-muted">
                      {t("admin.security.failed.count", { n: b().failures, when: relativeTime(b().last_failure) })}
                    </p>
                  </div>
                  {b().retry_in > 0 && (
                    <Chip size="sm" variant="soft" color="warning">
                      {b().retry_in < 120
                        ? t("admin.security.failed.wait_s", { n: b().retry_in })
                        : t("admin.security.failed.wait_min", { n: Math.round(b().retry_in / 60) })}
                    </Chip>
                  )}
                  <Button size="sm" variant="ghost" onPress={() => unblock(b())}>
                    <Icon icon={Unlock} size={14} />
                    {t("admin.security.failed.clear")}
                  </Button>
                </li>
              )}
            </For>
          </ul>
        )}
      </Loaded>
    </Panel>
  );
}

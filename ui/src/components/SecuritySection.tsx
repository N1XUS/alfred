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
import { count, dateTime, relativeTime } from "../lib/format.ts";
import { accessSentence, KIND_LABEL, outcomeColor } from "../lib/access.ts";
import { copy } from "../lib/clipboard.ts";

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

const hoursLabel = (h: number | null): string => (h === null ? "Unlimited" : h < 24 ? `${h} h` : h % 24 === 0 ? `${h / 24} ${h === 24 ? "day" : "days"}` : `${h} h`);
const daysLabel = (d: number | null): string => `${d} ${d === 1 ? "day" : "days"}`;

/** Admins: step-up from away, log retention, history window per role, guest cleanup. */
function SecuritySettingsPanel() {
  const loader = useLoad(() => api.security());
  const data = loader.data;
  const saving = signal(false);
  const save = async (patch: Partial<SecuritySettings>) => {
    const cur = data();
    if (!cur) return;
    const { audit_entries: _, ...rest } = cur;
    const r = await attempt(() => api.saveSecurity({ ...rest, ...patch }), "Could not save", "Saved", saving);
    if (r) data.set(r);
  };
  const setWindow = (role: keyof HistoryWindows, v: string) => {
    const cur = data();
    if (cur) void save({ history_hours: { ...cur.history_hours, [role]: v === "" ? null : Number(v) } });
  };
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">Protection</h2>
      <p class="mb-4 text-sm text-muted">How Alfred guards locks, the alarm and doors, and how long it remembers who did what.</p>
      <Loaded of={loader}>
        {() => (
          <div class="flex flex-col gap-5">
            <div class="flex flex-col gap-3">
              <Switch
                isSelected={() => data()!.step_up}
                isDisabled={saving()}
                onChange={(v: boolean) => void save({ step_up: v })}
                label="Ask for the password from away"
              />
              <p class="-mt-1 text-xs text-muted">
                Unlocking, disarming the alarm or opening the garage, a gate or a valve through remote access asks for the password or an authenticator code
                first. At home nothing changes.
              </p>
              {data()!.step_up && (
                <Pick
                  class="max-w-xs"
                  label="Don't ask again for"
                  items={choices([1, 2, 5, 10, 15, 30, 60], data()!.step_up_minutes, (m) => `${m} min`)}
                  value={String(data()!.step_up_minutes)}
                  isDisabled={saving()}
                  onChange={(v) => void save({ step_up_minutes: Number(v) })}
                />
              )}
            </div>
            <div class="flex flex-col gap-2">
              <h3 class="text-sm font-medium">History people can look back on</h3>
              <p class="text-xs text-muted">History, logbook and charts. Admins always see everything.</p>
              <div class="grid gap-3 sm:grid-cols-3">
                <Pick
                  label="Members"
                  items={choices([null, 24, 72, 168, 720, 8760], data()!.history_hours.member, hoursLabel)}
                  value={data()!.history_hours.member === null ? "" : String(data()!.history_hours.member)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("member", v)}
                />
                <Pick
                  label="Restricted"
                  items={choices([1, 6, 12, 24, 72, 168, 720], data()!.history_hours.restricted, hoursLabel)}
                  value={String(data()!.history_hours.restricted)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("restricted", v)}
                />
                <Pick
                  label="Guests"
                  items={choices([1, 6, 12, 24, 72, 168, 720], data()!.history_hours.guest, hoursLabel)}
                  value={String(data()!.history_hours.guest)}
                  isDisabled={saving()}
                  onChange={(v) => setWindow("guest", v)}
                />
              </div>
            </div>
            <div class="grid gap-3 sm:grid-cols-2">
              <Pick
                label="Keep the access log for"
                items={choices([7, 30, 90, 180, 365], data()!.audit_days, daysLabel)}
                value={String(data()!.audit_days)}
                description={`${count(data()!.audit_entries ?? 0)} entries now (at most 20,000).`}
                isDisabled={saving()}
                onChange={(v) => void save({ audit_days: Number(v) })}
              />
              <Pick
                label="Remove ended guest accounts after"
                items={choices([1, 3, 7, 14, 30, 90], data()!.guest_cleanup_days, daysLabel)}
                value={String(data()!.guest_cleanup_days)}
                description="Their links stay listed until then."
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

const OUTCOMES = [
  { value: "", label: "Any result" },
  { value: "ok", label: "Allowed" },
  { value: "denied", label: "Refused" },
  { value: "failed", label: "Failed" },
];

const OUTCOME_LABEL: Record<AccessEntry["outcome"], string> = { ok: "Allowed", denied: "Refused", failed: "Failed" };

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
  const userItems = () => [{ value: "", label: "Everyone" }, ...(people.data() ?? []).map((u) => ({ value: u.id, label: u.name || u.username }))];
  const kindItems = () => [{ value: "", label: "Everything" }, ...kinds().map((k) => ({ value: k, label: KIND_LABEL[k] ?? k.replace(/_/g, " ") }))];
  return (
    <Panel>
      <div class="mb-3 flex items-start justify-between gap-3">
        <div>
          <h2 class="mb-1 font-semibold">Access log</h2>
          <p class="text-sm text-muted">Sign-ins, guest links, access changes, and every lock, alarm, door and camera action, including refused ones.</p>
        </div>
        <Button isIconOnly size="sm" variant="ghost" aria-label="Refresh" isDisabled={loading()} onPress={() => void load()}>
          <Icon icon={RefreshCw} size={14} />
        </Button>
      </div>
      <div class="mb-3 grid gap-2 sm:grid-cols-3">
        <Pick aria-label="Person" items={userItems()} value={who} />
        <Pick aria-label="What" items={kindItems()} value={kind} />
        <Pick aria-label="Result" items={OUTCOMES} value={outcome} />
      </div>
      {error() && <p class="py-2 text-sm text-danger">{error()}</p>}
      {rows().length === 0 && !loading() && !error() ? (
        <p class="py-4 text-center text-sm text-muted">Nothing logged{who() || kind() || outcome() ? " for these filters" : " yet"}.</p>
      ) : (
        <ul class="divide-y divide-separator">
          <For each={rows()} by={(e) => e.id}>
            {(e) => (
              <li class="flex items-start gap-3 py-2.5">
                <div class="min-w-0 flex-1">
                  <p class="text-sm">{accessSentence(e(), (id) => entityName(id), (iso) => dateTime(iso))}</p>
                  <p class="text-xs text-muted" title={dateTime(e().at)}>
                    {relativeTime(e().at)}
                    {e().source === "relay" ? " · from away" : ""}
                    {e().ip ? ` · ${e().ip}` : ""}
                  </p>
                </div>
                {e().outcome !== "ok" && (
                  <Chip size="sm" variant="soft" color={outcomeColor(e().outcome)}>
                    {OUTCOME_LABEL[e().outcome]}
                  </Chip>
                )}
              </li>
            )}
          </For>
        </ul>
      )}
      {next() && (
        <Button variant="secondary" size="sm" class="mt-3 self-start" isPending={loading()} onPress={() => void load(true)}>
          Show older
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
    const r = await attempt(() => api.mfaSetup(), "Could not start setup");
    if (!r) return;
    secret.set(r.secret);
    uri.set(r.uri);
    code.set("");
    setupOpen.set(true);
  };

  const finishSetup = async () => {
    if (!code().trim()) return;
    const r = await attempt(() => api.mfaEnable(code().trim()), "Could not turn on two-factor sign-in", "Two-factor sign-in is on", busy);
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
    const r = await attempt(() => api.mfaRecoveryCodes(regenCode().trim()), "Could not make new recovery codes", undefined, busy);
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
    const r = await attempt(() => api.mfaDisable(password()), "Could not turn off two-factor sign-in", "Two-factor sign-in is off", busy);
    if (!r) return;
    offOpen.set(false);
    password.set("");
    const u = user();
    if (u) user.set({ ...u, mfa: false });
    void load();
  };

  const codesText = () => codes().join("\n");
  const copyCodes = () => copy(codesText(), "Copied", "Copy failed: select the codes and copy them manually");
  const downloadCodes = () => {
    const blob = new Blob([`Alfred recovery codes for ${user()?.username ?? ""}\nEach code works once.\n\n${codesText()}\n`], { type: "text/plain" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "alfred-recovery-codes.txt";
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
                Two-factor sign-in
                {status()!.enabled ? (
                  <Chip size="sm" variant="soft" color="success">
                    On
                  </Chip>
                ) : (
                  <Chip size="sm" variant="soft">
                    Off
                  </Chip>
                )}
              </h2>
              <p class="text-sm text-muted">
                {status()!.enabled
                  ? `Signing in asks for a code from your authenticator app. ${status()!.recovery_codes_left ?? 0} recovery codes left.`
                  : "Ask for a code from an authenticator app (1Password, Google Authenticator, Aegis…) after your password. Recommended if Alfred is reachable from the internet."}
              </p>
              {status()!.enabled && (status()!.recovery_codes_left ?? 0) <= 2 && (
                <p class="mt-1 text-xs text-warning">Few recovery codes left: make new ones so a lost phone doesn't lock you out.</p>
              )}
            </div>
            {status()!.enabled ? (
              <div class="flex flex-wrap gap-2">
                <Button variant="secondary" size="sm" onPress={() => regenOpen.set(true)}>
                  <Icon icon={RefreshCw} size={14} />
                  New recovery codes
                </Button>
                <Button variant="danger-soft" size="sm" onPress={() => offOpen.set(true)}>
                  <Icon icon={ShieldOff} size={14} />
                  Turn off
                </Button>
              </div>
            ) : (
              <Button variant="primary" onPress={startSetup}>
                <Icon icon={ShieldCheck} size={16} />
                Turn on
              </Button>
            )}
          </div>
        )}
      </Loaded>

      <FormDialog open={setupOpen} title="Set up your authenticator" size="sm" placement="center" saveLabel="Turn on" pending={busy()} onSave={finishSetup}>
        <form
          class="flex flex-col items-center gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void finishSetup();
          }}
        >
          <p class="text-center text-sm text-muted">Scan this with your authenticator app, then enter the 6-digit code it shows.</p>
          <div class="rounded-2xl bg-white p-3">
            <QRCode value={() => uri()} size={200} aria-label="Authenticator setup QR code" />
          </div>
          <details class="w-full text-center text-xs text-muted">
            <summary class="cursor-pointer">Can't scan? Enter the key</summary>
            <p class="mt-2 break-all font-mono text-sm text-foreground select-all">{secret().replace(/(.{4})/g, "$1 ").trim()}</p>
          </details>
          <OtpField label="Code from the app" value={code} isDisabled={busy()} onComplete={() => void finishSetup()} />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <Modal.Content isOpen={codesOpen} size="sm" placement="center" isDismissable={false}>
        <Modal.Header>
          <Modal.Heading>Save your recovery codes</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <p class="mb-3 text-sm text-muted">
            If you lose your phone, sign in with one of these instead of a code. Each works once. Keep them somewhere safe, like a password manager. They are not
            shown again.
          </p>
          <ul class="grid grid-cols-2 gap-x-4 gap-y-1 rounded-xl bg-default p-3 font-mono text-sm select-all">
            <For each={codes()} by={(c) => c}>
              {(c) => <li>{c()}</li>}
            </For>
          </ul>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={copyCodes}>
            <Icon icon={Copy} size={14} />
            Copy
          </Button>
          <Button variant="ghost" onPress={downloadCodes}>
            <Icon icon={Download} size={14} />
            Download
          </Button>
          <Button
            slot="close"
            variant="primary"
            onPress={() => {
              codes.set([]);
            }}
          >
            I saved them
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <FormDialog open={regenOpen} title="New recovery codes" size="sm" saveIcon={KeyRound} saveLabel="Make new codes" pending={busy()} onSave={regenerate}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void regenerate();
          }}
        >
          <p class="text-sm text-muted">Your old recovery codes stop working.</p>
          <OtpField label="Code from your app" value={regenCode} autoFocus isDisabled={busy()} onComplete={() => void regenerate()} />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <FormDialog open={offOpen} title="Turn off two-factor sign-in?" size="sm" saveLabel="Turn off" danger pending={busy()} onSave={turnOff}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void turnOff();
          }}
        >
          <p class="text-sm text-muted">Signing in will only need your password. Your recovery codes stop working.</p>
          <TextField variant={FIELD} label="Your password" type="password" value={password} autoComplete="current-password" isRequired />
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
    const r = await attempt(() => api.setTrustedNetworks(networks), "Could not save networks", "Saved", saving);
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
      <h2 class="mb-1 font-semibold">Home networks</h2>
      <p class="mb-3 text-sm text-muted">
        Signing in from these networks skips the two-factor code; the password is still needed. Connections through remote access never count as home.
      </p>
      <Loaded of={loader}>
        {() => (
          <div class="flex flex-col gap-3">
            {data()!.networks.length ? (
              <ul class="flex flex-wrap gap-2">
                <For each={data()!.networks} by={(n) => n}>
                  {(n) => (
                    <li class="flex items-center gap-1 rounded-full bg-default py-1 pr-1 pl-3 font-mono text-sm">
                      {n()}
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        class="size-6 min-w-6"
                        aria-label={`Remove ${n()}`}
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
              <p class="text-sm text-muted">None: the code is asked everywhere.</p>
            )}
            <form
              class="flex items-end gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                add(draft());
              }}
            >
              <TextField class="flex-1" variant={FIELD} label="Add a network" value={draft} placeholder="192.168.1.0/24" spellCheck={false} autoComplete="off" />
              <Button type="submit" variant="secondary" isPending={saving()} isDisabled={!draft().trim()}>
                <Icon icon={Plus} size={14} />
                Add
              </Button>
            </form>
            <p class="text-xs text-muted">
              You're connecting from <span class="font-mono">{data()!.your_ip}</span>
              {data()!.via_relay ? " through remote access." : data()!.trusted_here ? ", a home network." : ", not a home network."}
            </p>
            {suggestion() && (
              <Button variant="tertiary" size="sm" class="self-start" isDisabled={saving()} onPress={() => add(suggestion()!)}>
                <Icon icon={House} size={14} />
                Add this network ({suggestion()})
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
  if (b.key.startsWith("mfa|")) return "Two-factor codes for one account";
  const [ip, name] = b.key.split("|");
  return name ? `“${name}” from ${ip}` : `Any account from ${ip}`;
}

function FailedLoginsPanel() {
  const loader = useLoad(() => api.blockedLogins());
  const load = loader.reload;

  const unblock = async (b: BlockedLogin) => {
    const r = await attempt(() => api.unblockLogin(b.key), "Could not clear the block", "Block cleared");
    if (r) void load();
  };

  return (
    <Panel>
      <div class="mb-3 flex items-start justify-between gap-3">
        <div>
          <h2 class="mb-1 font-semibold">Failed sign-ins</h2>
          <p class="text-sm text-muted">After 5 wrong passwords for one account (or 20 for any account) from one address, Alfred waits 30 s before the next try, doubling up to an hour. Cleared on restart.</p>
        </div>
        <Button isIconOnly size="sm" variant="ghost" aria-label="Refresh" onPress={load}>
          <Icon icon={RefreshCw} size={14} />
        </Button>
      </div>
      <Loaded of={loader} empty={() => <p class="py-4 text-center text-sm text-muted">No failed sign-ins in the last 24 hours.</p>}>
        {(list) => (
          <ul class="divide-y divide-separator">
            <For each={list()} by={(b) => b.key}>
              {(b) => (
                <li class="flex items-center gap-3 py-2.5">
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{describe(b())}</p>
                    <p class="text-xs text-muted">
                      {b().failures} failed · last {relativeTime(b().last_failure)}
                    </p>
                  </div>
                  {b().retry_in > 0 && (
                    <Chip size="sm" variant="soft" color="warning">
                      Waiting {b().retry_in < 120 ? `${b().retry_in} s` : `${Math.round(b().retry_in / 60)} min`}
                    </Chip>
                  )}
                  <Button size="sm" variant="ghost" onPress={() => unblock(b())}>
                    <Icon icon={Unlock} size={14} />
                    Clear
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

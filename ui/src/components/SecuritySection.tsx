// Settings → Security: two-factor sign-in (TOTP enrol, recovery codes, turn off) and,
// for admins, login sources that are being slowed down after failed sign-ins.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { QRCode } from "@rivetjs/ui/qr-code";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Copy, Download, House, KeyRound, Plus, RefreshCw, ShieldCheck, ShieldOff, Unlock, X } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin, user } from "../api/store.ts";
import type { BlockedLogin, MfaStatus, TrustedNetworks } from "../api/types.ts";
import { FIELD, Loading, LoadError, Panel } from "./common.tsx";
import { relativeTime } from "../lib/format.ts";

export function SecuritySection() {
  return (
    <div class="flex flex-col gap-5">
      <TwoFactorPanel />
      {untrack(isAdmin) && <TrustedNetworksPanel />}
      {untrack(isAdmin) && <FailedLoginsPanel />}
    </div>
  );
}

function TwoFactorPanel() {
  const status = signal<MfaStatus | null>(null);
  const error = signal("");
  const load = async () => {
    error.set("");
    try {
      status.set(await api.mfaStatus());
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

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
    busy.set(true);
    const r = await attempt(() => api.mfaEnable(code().trim()), "Could not turn on two-factor sign-in", "Two-factor sign-in is on");
    busy.set(false);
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
    busy.set(true);
    const r = await attempt(() => api.mfaRecoveryCodes(regenCode().trim()), "Could not make new recovery codes");
    busy.set(false);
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
    busy.set(true);
    const r = await attempt(() => api.mfaDisable(password()), "Could not turn off two-factor sign-in", "Two-factor sign-in is off");
    busy.set(false);
    if (!r) return;
    offOpen.set(false);
    password.set("");
    const u = user();
    if (u) user.set({ ...u, mfa: false });
    void load();
  };

  const codesText = () => codes().join("\n");
  const copyCodes = async () => {
    try {
      await navigator.clipboard.writeText(codesText());
      toast.success("Copied");
    } catch {
      toast.warning("Copy failed: select the codes and copy them manually");
    }
  };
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
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : status() === null ? (
          <Loading />
        ) : (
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
        )
      }

      <Modal.Content isOpen={setupOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Heading>Set up your authenticator</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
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
            <TextField
              class="w-full"
              variant={FIELD}
              label="Code from the app"
              value={code}
              autoComplete="one-time-code"
              inputMode="numeric"
              spellCheck={false}
              isRequired
            />
            <button type="submit" class="hidden" />
          </form>
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={busy()} onPress={finishSetup}>
            Turn on
          </Button>
        </Modal.Footer>
      </Modal.Content>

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

      <Modal.Content isOpen={regenOpen} size="sm">
        <Modal.Header>
          <Modal.Heading>New recovery codes</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <form
            class="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void regenerate();
            }}
          >
            <p class="text-sm text-muted">Your old recovery codes stop working.</p>
            <TextField variant={FIELD} label="Code from your app" value={regenCode} autoComplete="one-time-code" inputMode="numeric" isRequired />
            <button type="submit" class="hidden" />
          </form>
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={busy()} onPress={regenerate}>
            <Icon icon={KeyRound} size={14} />
            Make new codes
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <Modal.Content isOpen={offOpen} size="sm">
        <Modal.Header>
          <Modal.Heading>Turn off two-factor sign-in?</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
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
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="danger" isPending={busy()} onPress={turnOff}>
            Turn off
          </Button>
        </Modal.Footer>
      </Modal.Content>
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
  const data = signal<TrustedNetworks | null>(null);
  const error = signal("");
  const draft = signal("");
  const saving = signal(false);
  const load = async () => {
    error.set("");
    try {
      data.set(await api.trustedNetworks());
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  const save = async (networks: string[]) => {
    saving.set(true);
    const r = await attempt(() => api.setTrustedNetworks(networks), "Could not save networks", "Saved");
    saving.set(false);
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
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : data() === null ? (
          <Loading />
        ) : (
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
        )
      }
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
  const list = signal<BlockedLogin[] | null>(null);
  const error = signal("");
  const load = async () => {
    error.set("");
    try {
      list.set(await api.blockedLogins());
    } catch (err) {
      error.set(errorMessage(err));
      list.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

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
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : list() === null ? (
          <Loading />
        ) : !list()!.length ? (
          <p class="py-4 text-center text-sm text-muted">No failed sign-ins in the last 24 hours.</p>
        ) : (
          <ul class="divide-y divide-separator">
            <For each={list()!} by={(b) => b.key}>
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
        )
      }
    </Panel>
  );
}

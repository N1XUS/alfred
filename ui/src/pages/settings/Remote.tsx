// Settings › Remote access: relay, registration and the phone pairing QR.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Modal } from "@rivetjs/ui/modal";
import { QRCode } from "@rivetjs/ui/qr-code";
import { Status } from "@rivetjs/ui/status";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Save, Smartphone } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, isAdmin } from "../../api/store.ts";
import type { RemoteStatus } from "../../api/types.ts";
import { LoadError, Loading, Panel, FIELD } from "../../components/common.tsx";
import { navigate } from "../../router.ts";
import { poll } from "../../components/live.tsx";
import { AdminOnly } from "./AdminOnly.tsx";

const REMOTE_STATUS: Record<
  RemoteStatus["status"],
  { label: string; color: "success" | "warning" | "danger" | "default" }
> = {
  connected: { label: "Connected", color: "success" },
  connecting: { label: "Connecting", color: "warning" },
  disconnected: { label: "Disconnected", color: "danger" },
  disabled: { label: "Disabled", color: "default" },
};

export function RemoteSection() {
  const status = signal<RemoteStatus | null>(null);
  const error = signal("");
  const enabled = signal(false);
  const relay = signal("");
  const regToken = signal("");
  const clearRegToken = signal(false);
  const saving = signal(false);
  const pairName = signal("My phone");
  const pairing = signal(false);
  const pairUrl = signal("");
  const pairOpen = signal(false);
  const pairLan = signal(false);
  const relayConnected = computed(
    () => status()?.status === "connected" && !!status()?.public_url,
  );

  const load = async (init = false) => {
    error.set("");
    try {
      const s = await api.remote();
      status.set(s);
      if (init) {
        enabled.set(s.enabled);
        relay.set(s.relay_url);
      }
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load(true);
  });
  poll(5000, () => void load());

  const save = async () => {
    saving.set(true);
    // Registration token: omit = keep the stored one, "" = clear it.
    const token = clearRegToken() ? "" : regToken().trim() || undefined;
    const s = await attempt(
      () =>
        api.saveRemote({
          enabled: enabled(),
          relay_url: relay().trim(),
          ...(token !== undefined ? { registration_token: token } : {}),
        }),
      "Could not save remote access",
      "Remote access saved",
    );
    saving.set(false);
    if (s) {
      status.set(s);
      regToken.set("");
      clearRegToken.set(false);
    }
  };

  const pair = async () => {
    pairing.set(true);
    // Without a connected relay the phone must reach the hub directly: pair against this page's own URL.
    const lan = !relayConnected();
    pairLan.set(lan);
    if (lan && /^(localhost|127\.|\[::1\])/.test(location.hostname)) {
      toast.warning("This page is open on localhost", {
        description:
          "A phone cannot reach that address. Open Alfred via the hub's network IP and pair from there.",
        timeout: 9000,
      });
    }
    const r = await attempt(
      () =>
        api.pair(
          pairName().trim() || "Phone",
          lan ? location.origin + location.pathname : undefined,
        ),
      "Could not create a pairing link",
    );
    pairing.set(false);
    if (!r) return;
    pairUrl.set(r.url);
    pairOpen.set(true);
  };

  const st = computed(
    () =>
      REMOTE_STATUS[status()?.status ?? "disabled"] ?? REMOTE_STATUS.disabled,
  );

  return (
    <div>
      {!isAdmin() && <AdminOnly />}
      {() =>
        error() && !status() ? (
          <LoadError message={error()} onRetry={() => load(true)} />
        ) : !status() ? (
          <Loading />
        ) : (
          untrack(() => (
            <div class="grid gap-5 lg:grid-cols-2">
              <Panel>
                <div class="mb-4 flex items-center justify-between gap-2">
                  <h2 class="font-semibold">Relay</h2>
                  <Chip size="sm" variant="soft" color={st().color}>
                    <Status
                      color={st().color}
                      size="sm"
                      pulse={status()?.status === "connecting"}
                    />
                    {st().label}
                  </Chip>
                </div>
                <div class="flex flex-col gap-4">
                  <Switch isSelected={enabled} label="Enable remote access" />
                  <TextField
                    variant={FIELD}
                    label="Relay URL"
                    value={relay}
                    placeholder="https://relay.example.com"
                    type="url"
                  />
                  {isAdmin() && (
                    <div class="flex flex-col gap-2">
                      <TextField
                        variant={FIELD}
                        label="Registration token (optional)"
                        type="password"
                        value={regToken}
                        autoComplete="off"
                        isDisabled={clearRegToken()}
                        placeholder={
                          status()?.registration_token_set
                            ? "•••••••• (saved, leave empty to keep)"
                            : "Only if the relay requires one"
                        }
                        description="Some relays only accept hubs that present a registration token."
                      />
                      {status()?.registration_token_set && (
                        <Switch
                          size="sm"
                          isSelected={clearRegToken}
                          label="Remove the saved token"
                        />
                      )}
                    </div>
                  )}
                  {status()?.shared_origin && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Title>Shared origin</Alert.Title>
                        <Alert.Description>
                          This relay serves several hubs on one web origin (
                          <code class="font-mono">/h/&lt;hub_id&gt;/</code>), so
                          their pages share browser storage and cookies. Prefer
                          a relay with per-hub subdomains.
                        </Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                  <DescriptionList class="text-sm">
                    <DescriptionList.Item>
                      <DescriptionList.Term>Hub ID</DescriptionList.Term>
                      <DescriptionList.Details class="font-mono text-xs">
                        {status()?.hub_id ?? "–"}
                      </DescriptionList.Details>
                    </DescriptionList.Item>
                    <DescriptionList.Item>
                      <DescriptionList.Term>Public URL</DescriptionList.Term>
                      <DescriptionList.Details class="break-all font-mono text-xs">
                        {status()?.public_url ? (
                          <a
                            class="text-accent hover:underline"
                            href={status()!.public_url!}
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            {status()!.public_url}
                          </a>
                        ) : (
                          "–"
                        )}
                      </DescriptionList.Details>
                    </DescriptionList.Item>
                  </DescriptionList>
                  {status()?.last_error && (
                    <p class="rounded-lg bg-danger-soft px-3 py-2 text-xs text-danger-soft-foreground">
                      {status()!.last_error}
                    </p>
                  )}
                  <div>
                    <Button
                      variant="primary"
                      isPending={saving()}
                      isDisabled={!isAdmin()}
                      onPress={save}
                    >
                      <Icon icon={Save} size={16} />
                      Save
                    </Button>
                  </div>
                </div>
              </Panel>
              <Panel>
                <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
                  <h2 class="font-semibold">Pair a phone</h2>
                  <Chip
                    size="sm"
                    variant="soft"
                    color={relayConnected() ? "success" : "warning"}
                  >
                    {relayConnected()
                      ? "Via relay: works anywhere"
                      : "LAN pairing: works on this network only"}
                  </Chip>
                </div>
                <p class="mb-4 text-sm text-muted">
                  Creates a token for the device and shows a QR code. Scan it
                  with the phone's camera to open Alfred signed in.
                </p>
                <form
                  class="flex flex-col gap-2 sm:flex-row sm:items-end"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void pair();
                  }}
                >
                  <div class="flex-1">
                    <TextField
                      variant={FIELD}
                      label="Device name"
                      value={pairName}
                      autoComplete="off"
                    />
                  </div>
                  <Button type="submit" variant="primary" isPending={pairing()}>
                    <Icon icon={Smartphone} size={16} />
                    Pair phone
                  </Button>
                </form>
                {!relayConnected() && (
                  <p class="mt-2 text-xs text-muted">
                    The relay is not connected, so the code points at this hub's
                    address as you opened it here. The phone must be on the same
                    network and able to reach that address (not{" "}
                    <code class="font-mono">localhost</code>). Connect the relay
                    for access from anywhere.
                  </p>
                )}
              </Panel>
            </div>
          ))
        )
      }
      <Modal.Content isOpen={pairOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Heading>Scan with your phone</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <div class="flex flex-col items-center gap-3">
            <div class="rounded-2xl bg-white p-3">
              <QRCode
                value={() => pairUrl()}
                size={220}
                aria-label="Pairing QR code"
              />
            </div>
            {pairLan() && (
              <Chip size="sm" variant="soft" color="warning">
                Works on this network only
              </Chip>
            )}
            <p class="break-all text-center font-mono text-[11px] text-muted">
              {pairUrl().split("#")[0]}
            </p>
            <p class="text-center text-xs text-muted">
              The code contains a sign-in token. Close this dialog once the
              phone is paired; revoke it any time under Tokens.
            </p>
          </div>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={() => navigate("/settings/tokens")}>
            Manage tokens
          </Button>
          <Button
            slot="close"
            variant="primary"
            onPress={() => {
              pairUrl.set("");
            }}
          >
            Done
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

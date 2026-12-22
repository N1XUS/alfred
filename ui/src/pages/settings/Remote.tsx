// i18n: strict
// Settings › Remote access: relay, Cloudflare Tunnel, registration and the browser sign-in link (a QR that opens the
// web UI signed in, `POST /api/remote/pair`). Pairing the Alfred app is Settings › Phones (`POST /api/mobile/pair`).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Modal } from "@rivetjs/ui/modal";
import { Status } from "@rivetjs/ui/status";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowRight, Globe, Save } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, isAdmin } from "../../api/store.ts";
import type { RemoteStatus } from "../../api/types.ts";
import { LoadError, Loading, Panel, FIELD, SETTINGS_GRID } from "../../components/common.tsx";
import { PairingQr } from "../../components/PairingQr.tsx";
import { navigate } from "../../router.ts";
import { poll } from "../../components/live.tsx";
import { AdminOnly } from "./AdminOnly.tsx";
import { CloudflareTunnel } from "./CloudflareTunnel.tsx";
import { t } from "../../lib/i18n.ts";

const REMOTE_STATUS: Record<
  RemoteStatus["status"],
  { key: string; color: "success" | "warning" | "danger" | "default" }
> = {
  connected: { key: "common.state.connected", color: "success" },
  connecting: { key: "admin.remote.status.connecting", color: "warning" },
  disconnected: { key: "common.state.disconnected", color: "danger" },
  disabled: { key: "admin.remote.status.disabled", color: "default" },
};

export function RemoteSection() {
  const status = signal<RemoteStatus | null>(null);
  const error = signal("");
  const enabled = signal(false);
  const relay = signal("");
  const regToken = signal("");
  const clearRegToken = signal(false);
  const saving = signal(false);
  const pairName = signal(t("admin.remote.pair.default_name"));
  const pairing = signal(false);
  const pairUrl = signal("");
  const pairOpen = signal(false);
  const pairLan = signal(false);
  // Relay off + Cloudflare Tunnel on: the hub pairs against the tunnel's public URL.
  const viaCloudflare = computed(
    () => !status()?.enabled && status()?.cloudflare?.status === "connected" && !!status()?.cloudflare?.public_url,
  );
  const relayConnected = computed(
    () => (status()?.status === "connected" && !!status()?.public_url) || viaCloudflare(),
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
      t("admin.remote.save_failed"),
      t("admin.remote.saved"),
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
      toast.warning(t("admin.remote.localhost.title"), {
        description: t("admin.remote.localhost.body"),
        timeout: 9000,
      });
    }
    const r = await attempt(
      () =>
        api.pair(
          pairName().trim() || t("admin.remote.pair.fallback_name"),
          lan ? location.origin + location.pathname : undefined,
        ),
      t("admin.remote.browser.failed"),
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
            <div class={SETTINGS_GRID}>
              <Panel>
                <div class="mb-4 flex items-center justify-between gap-2">
                  <h2 class="font-semibold">{t("admin.remote.relay.title")}</h2>
                  <Chip size="sm" variant="soft" color={st().color}>
                    <Status
                      color={st().color}
                      size="sm"
                      pulse={status()?.status === "connecting"}
                    />
                    {t(st().key)}
                  </Chip>
                </div>
                <div class="flex flex-col gap-4">
                  <Switch isSelected={enabled} label={t("admin.remote.relay.enable")} />
                  <TextField
                    variant={FIELD}
                    label={t("admin.remote.relay.url")}
                    value={relay}
                    // i18n-ignore
                    placeholder="https://relay.example.com"
                    dir="ltr"
                    type="url"
                  />
                  {isAdmin() && (
                    <div class="flex flex-col gap-2">
                      <TextField
                        variant={FIELD}
                        label={t("admin.remote.token.label")}
                        type="password"
                        value={regToken}
                        autoComplete="off"
                        isDisabled={clearRegToken()}
                        placeholder={
                          status()?.registration_token_set
                            ? t("admin.remote.token.saved_placeholder")
                            : t("admin.remote.token.placeholder")
                        }
                        description={t("admin.remote.token.hint")}
                      />
                      {status()?.registration_token_set && (
                        <Switch
                          size="sm"
                          isSelected={clearRegToken}
                          label={t("admin.remote.token.remove")}
                        />
                      )}
                    </div>
                  )}
                  {status()?.shared_origin && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Title>{t("admin.remote.shared_origin.title")}</Alert.Title>
                        <Alert.Description>
                          {t("admin.remote.shared_origin.body", {
                            path: "/h/<hub_id>/", // i18n-ignore
                          })}
                        </Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                  <DescriptionList class="text-sm">
                    <DescriptionList.Item>
                      <DescriptionList.Term>{t("admin.remote.hub_id")}</DescriptionList.Term>
                      <DescriptionList.Details class="font-mono text-xs" dir="ltr">
                        {status()?.hub_id ?? "–"}
                      </DescriptionList.Details>
                    </DescriptionList.Item>
                    <DescriptionList.Item>
                      <DescriptionList.Term>{t("admin.remote.public_url")}</DescriptionList.Term>
                      <DescriptionList.Details class="break-all font-mono text-xs" dir="ltr">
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
                    <Alert status="danger">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Description class="break-words text-xs">{status()!.last_error}</Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                  <div>
                    <Button
                      variant="primary"
                      isPending={saving()}
                      isDisabled={!isAdmin()}
                      onPress={save}
                    >
                      <Icon icon={Save} size={16} />
                      {t("common.action.save")}
                    </Button>
                  </div>
                </div>
              </Panel>
              <CloudflareTunnel />
              <Panel>
                <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
                  <h2 class="font-semibold">{t("admin.remote.browser.title")}</h2>
                  <Chip
                    size="sm"
                    variant="soft"
                    color={relayConnected() ? "success" : "warning"}
                  >
                    {viaCloudflare()
                      ? t("admin.remote.cf.pair_via")
                      : relayConnected()
                      ? t("admin.remote.pair.via_relay")
                      : t("admin.remote.pair.via_lan")}
                  </Chip>
                </div>
                <p class="mb-2 text-sm text-muted">
                  {t("admin.remote.browser.intro")}
                </p>
                <div class="mb-4">
                  <Button variant="ghost" size="sm" onPress={() => navigate("/settings/phones")}>
                    {t("admin.remote.browser.app_link")}
                    <Icon icon={ArrowRight} size={14} class="rtl:-scale-x-100" />
                  </Button>
                </div>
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
                      label={t("admin.remote.pair.device_name")}
                      value={pairName}
                      autoComplete="off"
                    />
                  </div>
                  <Button type="submit" variant="primary" isPending={pairing()}>
                    <Icon icon={Globe} size={16} />
                    {t("admin.remote.browser.submit")}
                  </Button>
                </form>
                {!relayConnected() && (
                  <p class="mt-2 text-xs text-muted">
                    {t("admin.remote.pair.lan_note")}
                  </p>
                )}
              </Panel>
            </div>
          ))
        )
      }
      <Modal.Content isOpen={pairOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Heading>{t("admin.remote.browser.scan_title")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <PairingQr value={pairUrl()} size={220} label={t("admin.remote.pair.qr_label")}>
            {pairLan() && (
              <Chip size="sm" variant="soft" color="warning">
                {t("admin.remote.pair.lan_only")}
              </Chip>
            )}
            <p class="break-all text-center font-mono text-[11px] text-muted" dir="ltr">
              {pairUrl().split("#")[0]}
            </p>
            <p class="text-center text-xs text-muted">
              {t("admin.remote.browser.token_note")}
            </p>
          </PairingQr>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={() => navigate("/settings/tokens")}>
            {t("admin.remote.pair.manage_tokens")}
          </Button>
          <Button
            slot="close"
            variant="primary"
            onPress={() => {
              pairUrl.set("");
            }}
          >
            {t("common.action.done")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

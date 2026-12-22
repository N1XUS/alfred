// i18n: strict
// Settings › Remote access › Cloudflare Tunnel: the hub runs a locally installed cloudflared
// (docs/cloudflare-tunnel.md). The tunnel token is write-only: the hub never sends it back.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Status } from "@rivetjs/ui/status";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { BookOpen, Globe, RotateCw, Save } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, isAdmin, isOwner } from "../../api/store.ts";
import type { CloudflareStatus } from "../../api/types.ts";
import { FIELD, LoadError, Loading, Panel } from "../../components/common.tsx";
import { poll } from "../../components/live.tsx";
import { relativeTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";

const DOCS_URL = "https://github.com/N1XUS/alfred/blob/main/docs/cloudflare-tunnel.md"; // i18n-ignore

const CF_STATUS: Record<
  CloudflareStatus["status"],
  { key: string; color: "success" | "warning" | "danger" | "default" }
> = {
  connected: { key: "common.state.connected", color: "success" },
  connecting: { key: "admin.remote.status.connecting", color: "warning" },
  error: { key: "admin.remote.cf.status.error", color: "danger" },
  stopped: { key: "admin.remote.cf.status.stopped", color: "default" },
  not_installed: { key: "admin.remote.cf.status.not_installed", color: "warning" },
};

/** cloudflared release asset for the hub's CPU (`std::env::consts::ARCH`). */
function releaseAsset(arch: string): string {
  if (arch === "aarch64") return "cloudflared-linux-arm64"; // i18n-ignore
  if (arch === "x86_64") return "cloudflared-linux-amd64"; // i18n-ignore
  return "cloudflared-linux-arm"; // i18n-ignore
}

function Code(props: { text: string }) {
  return (
    <pre class="max-w-full whitespace-pre-wrap break-all rounded-lg bg-default px-3 py-2 font-mono text-[11px] leading-relaxed" dir="ltr">
      {props.text}
    </pre>
  );
}

function InstallHint(props: { arch: string }) {
  const apt = [
    "sudo mkdir -p --mode=0755 /usr/share/keyrings",
    "curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg | sudo tee /usr/share/keyrings/cloudflare-main.gpg >/dev/null",
    "echo 'deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main' | sudo tee /etc/apt/sources.list.d/cloudflared.list",
    "sudo apt-get update && sudo apt-get install cloudflared",
  ].join("\n"); // i18n-ignore
  const release = [
    `sudo curl -fsSL -o /usr/local/bin/cloudflared https://github.com/cloudflare/cloudflared/releases/latest/download/${releaseAsset(props.arch)}`,
    "sudo chmod +x /usr/local/bin/cloudflared",
  ].join("\n"); // i18n-ignore
  return (
    <Alert status="warning">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Title>{t("admin.remote.cf.install.title")}</Alert.Title>
        <Alert.Description>
          <div class="flex min-w-0 flex-col gap-2">
            <p>{t("admin.remote.cf.install.intro")}</p>
            <p class="font-medium">{t("admin.remote.cf.install.apt")}</p>
            <Code text={apt} />
            <p class="font-medium">{t("admin.remote.cf.install.release")}</p>
            <Code text={release} />
            <p>{t("admin.remote.cf.install.no_service")}</p>
          </div>
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

export function CloudflareTunnel() {
  const status = signal<CloudflareStatus | null>(null);
  const error = signal("");
  const enabled = signal(false);
  const token = signal("");
  const publicUrl = signal("");
  const binaryPath = signal("");
  const saving = signal(false);
  const restarting = signal(false);
  const testing = signal(false);
  const testResult = signal<{ ok: boolean; text: string } | null>(null);

  const load = async (init = false) => {
    try {
      const s = await api.cloudflare();
      status.set(s);
      error.set("");
      if (init) {
        enabled.set(s.enabled);
        publicUrl.set(s.public_url ?? "");
        binaryPath.set(s.binary_path ?? "");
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
    const tok = token().trim();
    const s = await attempt(
      () =>
        api.saveCloudflare({
          enabled: enabled(),
          public_url: publicUrl().trim(),
          binary_path: binaryPath().trim(),
          ...(tok ? { token: tok } : {}),
        }),
      t("admin.remote.cf.save_failed"),
      t("admin.remote.cf.saved"),
      saving,
    );
    if (s) {
      status.set(s);
      token.set("");
      publicUrl.set(s.public_url ?? "");
    }
  };

  const clearToken = async () => {
    const s = await attempt(
      () => api.saveCloudflare({ enabled: false, token: "" }),
      t("admin.remote.cf.save_failed"),
      t("admin.remote.cf.token_removed"),
      saving,
    );
    if (s) {
      status.set(s);
      enabled.set(false);
    }
  };

  const restart = async () => {
    const s = await attempt(() => api.restartCloudflare(), t("admin.remote.cf.restart_failed"), undefined, restarting);
    if (s) status.set(s);
  };

  const test = async () => {
    testResult.set(null);
    const r = await attempt(() => api.testCloudflare(), t("admin.remote.cf.test.failed"), undefined, testing);
    if (!r) return;
    const text = r.ok
      ? t("admin.remote.cf.test.ok", { ms: r.ms })
      : t("admin.remote.cf.test.bad", { reason: r.reason, status: r.status ?? 0, error: r.error ?? "" });
    testResult.set({ ok: r.ok, text });
    if (r.ok) toast.success(text);
  };

  const st = computed(() => CF_STATUS[status()?.status ?? "stopped"] ?? CF_STATUS.stopped);

  return (
    <Panel class="min-w-0">
      <div class="mb-1 flex items-center justify-between gap-2">
        <h2 class="font-semibold">{t("admin.remote.cf.title")}</h2>
        {() =>
          status() && (
            <Chip size="sm" variant="soft" color={st().color}>
              <Status color={st().color} size="sm" pulse={status()?.status === "connecting"} />
              {status()?.status === "connected"
                ? t("admin.remote.cf.status.connected_n", { n: status()?.connections ?? 0 })
                : t(st().key)}
            </Chip>
          )
        }
      </div>
      <p class="mb-4 text-sm text-muted">{t("admin.remote.cf.intro")}</p>
      {() =>
        error() && !status() ? (
          <LoadError message={error()} onRetry={() => load(true)} />
        ) : !status() ? (
          <Loading />
        ) : (
          untrack(() => (
            <div class="flex flex-col gap-4">
              {!status()?.installed && <InstallHint arch={status()?.arch ?? "arm"} />}
              <Switch isSelected={enabled} isDisabled={!isAdmin()} label={t("admin.remote.cf.enable")} />
              {isAdmin() && (
                <TextField
                  variant={FIELD}
                  label={t("admin.remote.cf.token.label")}
                  type="password"
                  value={token}
                  autoComplete="off"
                  placeholder={
                    status()?.token_set ? t("admin.remote.cf.token.saved_placeholder") : t("admin.remote.cf.token.placeholder")
                  }
                  description={t("admin.remote.cf.token.hint")}
                />
              )}
              <TextField
                variant={FIELD}
                label={t("admin.remote.cf.public_url")}
                value={publicUrl}
                isDisabled={!isAdmin()}
                // i18n-ignore
                placeholder="https://home.example.com"
                description={t("admin.remote.cf.public_url_hint")}
                dir="ltr"
                type="url"
              />
              {isAdmin() && (
                <TextField
                  variant={FIELD}
                  label={t("admin.remote.cf.binary_path")}
                  value={binaryPath}
                  // i18n-ignore
                  placeholder="/usr/local/bin/cloudflared"
                  description={isOwner() ? t("admin.remote.cf.binary_path_hint") : t("admin.remote.cf.binary_path_owner")}
                  isDisabled={!isOwner()}
                  dir="ltr"
                />
              )}
              <DescriptionList class="text-sm">
                <DescriptionList.Item>
                  <DescriptionList.Term>{t("admin.remote.cf.binary")}</DescriptionList.Term>
                  <DescriptionList.Details class="break-all font-mono text-xs" dir="ltr">
                    {status()?.binary
                      ? `${status()!.binary}${status()?.version ? ` (${status()!.version})` : ""}`
                      : t("admin.remote.cf.status.not_installed")}
                  </DescriptionList.Details>
                </DescriptionList.Item>
                <DescriptionList.Item>
                  <DescriptionList.Term>{t("admin.remote.cf.origin")}</DescriptionList.Term>
                  <DescriptionList.Details class="font-mono text-xs" dir="ltr">
                    {status()?.origin_url ?? "–"}
                  </DescriptionList.Details>
                </DescriptionList.Item>
                <DescriptionList.Item>
                  <DescriptionList.Term>{t("admin.remote.cf.since")}</DescriptionList.Term>
                  <DescriptionList.Details>
                    {status()?.connected_since
                      ? t("admin.remote.cf.connected_since", { when: relativeTime(status()!.connected_since) })
                      : status()?.down_since
                        ? t("admin.remote.cf.down_since", { when: relativeTime(status()!.down_since) })
                        : "–"}
                  </DescriptionList.Details>
                </DescriptionList.Item>
              </DescriptionList>
              {status()?.origin_misrouted && (
                <Alert status="warning">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Title>{t("admin.remote.cf.misrouted.title")}</Alert.Title>
                    <Alert.Description>
                      {t("admin.remote.cf.misrouted.body", { url: status()?.origin_url ?? "–" })}
                    </Alert.Description>
                  </Alert.Content>
                </Alert>
              )}
              {status()?.last_error && (
                <Alert status="danger">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Description class="break-words text-xs" dir="ltr">
                      {status()!.last_error}
                    </Alert.Description>
                  </Alert.Content>
                </Alert>
              )}
              {testResult() && (
                <p
                  class={[
                    "rounded-lg px-3 py-2 text-xs",
                    testResult()!.ok ? "bg-success-soft text-success-soft-foreground" : "bg-danger-soft text-danger-soft-foreground",
                  ]}
                >
                  {testResult()!.text}
                </p>
              )}
              <div class="flex flex-wrap gap-2">
                <Button variant="primary" isPending={saving()} isDisabled={!isAdmin()} onPress={save}>
                  <Icon icon={Save} size={16} />
                  {t("common.action.save")}
                </Button>
                {isAdmin() && (
                  <Button variant="secondary" isPending={testing()} isDisabled={!status()?.public_url} onPress={test}>
                    <Icon icon={Globe} size={16} />
                    {t("admin.remote.cf.test.button")}
                  </Button>
                )}
                {isAdmin() && status()?.enabled && (
                  <Button variant="ghost" isPending={restarting()} onPress={restart}>
                    <Icon icon={RotateCw} size={16} />
                    {t("admin.remote.cf.restart")}
                  </Button>
                )}
                {isAdmin() && status()?.token_set && (
                  <Button variant="ghost" onPress={clearToken}>
                    {t("admin.remote.cf.token.remove")}
                  </Button>
                )}
              </div>
              {isAdmin() && (status()?.logs?.length ?? 0) > 0 && (
                <details>
                  <summary class="cursor-pointer text-sm text-muted">{t("admin.remote.cf.logs")}</summary>
                  <pre class="mt-2 max-h-56 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-default px-3 py-2 font-mono text-[11px]" dir="ltr">
                    {(status()?.logs ?? []).join("\n")}
                  </pre>
                </details>
              )}
              <p class="text-xs text-muted">{t("admin.remote.cf.privacy")}</p>
              <a class="inline-flex items-center gap-1 text-sm text-accent hover:underline" href={DOCS_URL} target="_blank" rel="noopener noreferrer">
                <Icon icon={BookOpen} size={14} />
                {t("admin.remote.cf.docs")}
              </a>
            </div>
          ))
        )
      }
    </Panel>
  );
}

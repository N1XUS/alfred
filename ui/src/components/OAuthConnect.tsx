// OAuth2 account linking for cloud integrations: application credentials (the user's own OAuth client),
// the redirect URI to register, "Sign in" (provider consent in a new tab) and the paste-URL fallback for hubs
// the provider can't redirect to (Google allows only https or loopback redirect URIs).
// Device-code integrations (tado°) instead show the provider's link + code while the hub polls for approval.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { Copy, ExternalLink, KeyRound, LogIn } from "lucide";
import { api } from "../api/client.ts";
import { oauthRedirectUri } from "../api/flows.ts";
import { attempt } from "../api/store.ts";
import type { ConfigEntry, Dict, Integration } from "../api/types.ts";
import { FIELD } from "./common.tsx";
import { copy } from "../lib/clipboard.ts";
import { t } from "../lib/i18n.ts";
import { webUrl } from "../lib/links.ts";

type ConnectProps = {
  integration: Integration;
  /** Re-link this entry; null creates a new one from `title` + `options()`. */
  entry: ConfigEntry | null;
  title: () => string;
  /** Validates the form and returns the options, or null when invalid. */
  options: () => Dict | null;
  onDone: () => void;
};

export function OAuthConnect(props: ConnectProps) {
  if (props.integration.oauth2?.device) return <DeviceConnect {...props} />;
  const domain = props.integration.domain;
  const hasCreds = signal(!!props.integration.oauth2?.credentials);
  const editCreds = signal(!props.integration.oauth2?.credentials);
  const clientId = signal("");
  const clientSecret = signal("");
  const redirect = signal("");
  const step = signal<"start" | "waiting">("start");
  const pasted = signal("");
  const authUrl = signal("");
  const busy = signal(false);

  clientEffect(() => {
    redirect.set(oauthRedirectUri(domain));
  });

  const saveCreds = async () => {
    if (!clientId().trim()) {
      toast.danger(t("devices.oauth.client_id_missing"));
      return false;
    }
    const ok = await attempt(
      () => api.setAppCredential(domain, { client_id: clientId().trim(), client_secret: clientSecret().trim() || undefined }),
      t("devices.oauth.creds_failed"),
    );
    if (!ok) return false;
    hasCreds.set(true);
    editCreds.set(false);
    clientSecret.set("");
    return true;
  };

  const signIn = async () => {
    const options = props.entry ? undefined : props.options();
    if (!props.entry && !options) return;
    busy.set(true);
    // Open the tab inside the click (popup blockers), navigate it once the URL is known.
    const tab = window.open("about:blank", "_blank");
    try {
      if (editCreds() && !(await saveCreds())) return tab?.close();
      const r = await attempt(
        () => api.oauthAuthorize(domain, { redirect_uri: redirect().trim(), entry_id: props.entry?.entry_id, title: props.title(), options: options ?? undefined }),
        t("devices.oauth.start_failed"),
      );
      if (!r) return tab?.close();
      const url = webUrl(r.url);
      if (!url) return tab?.close();
      authUrl.set(url);
      if (tab) {
        tab.opener = null;
        tab.location.href = url;
      }
      step.set("waiting");
    } finally {
      busy.set(false);
    }
  };

  const finish = async () => {
    const e = await attempt(() => api.oauthComplete(pasted().trim()), t("devices.oauth.finish_failed"), undefined, busy);
    if (!e) return;
    if (e.state === "failed") toast.warning(t("devices.oauth.connected_failed", { name: e.title }), { description: e.error ?? undefined, timeout: 8000 });
    else toast.success(t("devices.oauth.connected", { name: e.title }));
    props.onDone();
  };

  return (
    <section aria-label={t("devices.oauth.account")} class="flex flex-col gap-3 rounded-xl border border-separator p-3">
      <div class="flex items-center gap-2">
        <Icon icon={KeyRound} size={16} class="text-muted" />
        <p class="text-sm font-medium text-foreground">{props.entry ? t("devices.oauth.sign_in_again") : t("devices.oauth.sign_in")}</p>
        {() =>
          hasCreds() &&
          !editCreds() && (
            <Button size="sm" variant="ghost" class="ms-auto" onPress={() => editCreds.set(true)}>
              {t("devices.oauth.change_client")}
            </Button>
          )
        }
      </div>
      {() =>
        editCreds() && (
          <div class="flex flex-col gap-3">
            <p class="text-xs text-muted">
              {t("devices.oauth.client_hint", { name: props.integration.name })}{" "}
              {props.integration.oauth2?.console_url && (
                <a class="inline-flex items-center gap-1 text-accent underline" href={props.integration.oauth2.console_url} target="_blank" rel="noopener noreferrer">
                  {t("devices.oauth.open_console")}
                  <Icon icon={ExternalLink} size={12} />
                </a>
              )}
            </p>
            <div class="flex flex-col gap-1">
              <Label for={`oa-${domain}-id`} isRequired class="text-sm">
                {t("devices.oauth.client_id")}
              </Label>
              <Input variant={FIELD} id={`oa-${domain}-id`} autoComplete="off" value={() => clientId()} onInput={(e) => clientId.set(e.currentTarget.value)} />
            </div>
            <div class="flex flex-col gap-1">
              <Label for={`oa-${domain}-secret`} class="text-sm">
                {t("devices.oauth.client_secret")}
              </Label>
              <Input
                variant={FIELD}
                id={`oa-${domain}-secret`}
                type="password"
                autoComplete="new-password"
                placeholder={hasCreds() ? t("devices.form.secret_saved") : ""}
                value={() => clientSecret()}
                onInput={(e) => clientSecret.set(e.currentTarget.value)}
              />
            </div>
          </div>
        )
      }
      <div class="flex flex-col gap-1">
        <Label for={`oa-${domain}-redirect`} class="text-sm">
          {t("devices.oauth.redirect_uri")}
        </Label>
        <div class="flex gap-2">
          <Input variant={FIELD} id={`oa-${domain}-redirect`} class="min-w-0 flex-1" value={() => redirect()} onInput={(e) => redirect.set(e.currentTarget.value)} />
          <Button
            isIconOnly
            variant="tertiary"
            aria-label={t("devices.oauth.copy_redirect")}
            onPress={() => void copy(redirect(), t("devices.oauth.redirect_copied"))}
          >
            <Icon icon={Copy} size={16} />
          </Button>
        </div>
        <p class="text-xs text-muted">{t("devices.oauth.redirect_hint")}</p>
      </div>
      {() =>
        step() === "start" ? (
          <Button variant="primary" class="self-start" isPending={busy()} onPress={signIn}>
            <Icon icon={LogIn} size={16} class="rtl:-scale-x-100" />
            {t("devices.oauth.sign_in_with", { name: props.integration.name })}
          </Button>
        ) : (
          <div class="flex flex-col gap-2">
            <p class="text-xs text-muted">
              {t("devices.oauth.approve_hint")}{" "}
              <a class="text-accent underline" href={authUrl()} target="_blank" rel="noopener noreferrer">
                {t("devices.oauth.open_again")}
              </a>
            </p>
            <Input variant={FIELD} aria-label={t("devices.oauth.paste_label")} placeholder="https://…/api/oauth2/callback?state=…&code=…" value={() => pasted()} onInput={(e) => pasted.set(e.currentTarget.value)} />
            <div class="flex gap-2">
              <Button variant="primary" isPending={busy()} isDisabled={!pasted().trim()} onPress={finish}>
                {t("devices.oauth.finish_address")}
              </Button>
              <Button variant="secondary" onPress={() => props.onDone()}>
                {t("common.action.done")}
              </Button>
              <Button variant="ghost" onPress={() => step.set("start")}>
                {t("devices.oauth.start_over")}
              </Button>
            </div>
          </div>
        )
      }
    </section>
  );
}

type DeviceFlow = { flow_id: string; user_code: string; verification_uri: string; verification_uri_complete?: string | null; interval: number };

/** Device-code sign-in: the user approves on the provider's page; the hub polls (at the provider's interval) until then. */
function DeviceConnect(props: ConnectProps) {
  const flow = signal<DeviceFlow | null>(null);
  const busy = signal(false);
  // Bumped to stop a running poll loop (cancel, done, unmount).
  let run = 0;
  clientEffect(() => () => void run++);

  const poll = async (id: number, flowId: string, wait: number) => {
    while (id === run) {
      await new Promise((r) => setTimeout(r, wait * 1000));
      if (id !== run) return;
      const r = await attempt(() => api.oauthDevicePoll(flowId), t("devices.oauth.sign_in_failed"));
      if (id !== run) return;
      if (!r) {
        flow.set(null);
        return;
      }
      if (r.status === "done") {
        run++;
        const e = r.entry;
        if (e.state === "failed") toast.warning(t("devices.oauth.connected_failed", { name: e.title }), { description: e.error ?? undefined, timeout: 8000 });
        else toast.success(t("devices.oauth.connected", { name: e.title }));
        props.onDone();
        return;
      }
      wait = Math.max(1, r.interval);
    }
  };

  const start = async () => {
    const options = props.entry ? undefined : props.options();
    if (!props.entry && !options) return;
    busy.set(true);
    // Open the tab inside the click (popup blockers), navigate it once the link is known.
    const tab = window.open("about:blank", "_blank");
    const r = await attempt(
      () => api.oauthDeviceStart(props.integration.domain, { entry_id: props.entry?.entry_id, title: props.title(), options: options ?? undefined }),
      t("devices.oauth.start_failed"),
    );
    busy.set(false);
    const link = webUrl(r?.verification_uri_complete) ?? webUrl(r?.verification_uri);
    if (!r || !link) return tab?.close();
    if (tab) {
      tab.opener = null;
      tab.location.href = link;
    }
    flow.set(r);
    void poll(++run, r.flow_id, r.interval);
  };

  return (
    <section aria-label={t("devices.oauth.account")} class="flex flex-col gap-3 rounded-xl border border-separator p-3">
      <div class="flex items-center gap-2">
        <Icon icon={KeyRound} size={16} class="text-muted" />
        <p class="text-sm font-medium text-foreground">{props.entry ? t("devices.oauth.sign_in_again") : t("devices.oauth.sign_in")}</p>
      </div>
      {() => {
        const f = flow();
        return !f ? (
          <Button variant="primary" class="self-start" isPending={busy()} onPress={start}>
            <Icon icon={LogIn} size={16} class="rtl:-scale-x-100" />
            {t("devices.oauth.sign_in_with", { name: props.integration.name })}
          </Button>
        ) : (
          <div class="flex flex-col gap-2">
            <p class="text-xs text-muted">
              {t("devices.oauth.code_hint")}{" "}
              <a class="text-accent underline" href={webUrl(f.verification_uri_complete) ?? webUrl(f.verification_uri) ?? undefined} target="_blank" rel="noopener noreferrer">
                {t("devices.oauth.open_again")}
              </a>
            </p>
            <div class="flex items-center gap-2">
              <span class="font-mono text-lg font-semibold tracking-widest text-foreground">{f.user_code}</span>
              <Button
                isIconOnly
                variant="tertiary"
                aria-label={t("devices.oauth.copy_code")}
                onPress={() => void copy(f.user_code, t("devices.oauth.code_copied"))}
              >
                <Icon icon={Copy} size={16} />
              </Button>
            </div>
            <p class="flex items-center gap-2 text-xs text-muted" role="status">
              <Spinner size="sm" />
              {t("devices.oauth.waiting")}
            </p>
            <Button
              variant="ghost"
              class="self-start"
              onPress={() => {
                run++;
                flow.set(null);
              }}
            >
              {t("common.action.cancel")}
            </Button>
          </div>
        );
      }}
    </section>
  );
}

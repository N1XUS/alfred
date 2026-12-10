// i18n: strict
// OAuth consent (`#/oauth?request=<id>`): shown full-screen after login when an MCP client (e.g. claude.ai) asks for access.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Card } from "@rivetjs/ui/card";
import { Pick } from "../components/Pick.tsx";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch } from "@rivetjs/ui/switch";
import { ArrowLeftRight, Check, Link2, X } from "lucide";
import { errorMessage } from "../api/client.ts";
import { mcpApi, scopesUpTo, type McpScope, type OAuthRequest } from "../api/mcp.ts";
import { user } from "../api/store.ts";
import { FIELD } from "../components/common.tsx";
import { route } from "../router.ts";
import { t } from "../lib/i18n.ts";

// Keys, translated while rendering.
const SCOPE_KEY: Record<McpScope, string> = {
  read: "auth.oauth.scope_read",
  control: "auth.oauth.scope_control",
  admin: "auth.oauth.scope_admin",
};

export function OAuthConsent() {
  const requestId = untrack(() => route().query.get("request") ?? "");
  const req = signal<OAuthRequest | null>(null);
  const error = signal("");
  const scope = signal<string>("read");
  const allowSensitive = signal(false);
  const busy = signal<"" | "approve" | "deny">("");

  clientEffect(() => {
    document.title = `${t("auth.oauth.page_title")} · Alfred`;
  });
  clientEffect(() => {
    if (!requestId) {
      error.set(t("auth.oauth.missing_request"));
      return;
    }
    void (async () => {
      try {
        const r = await mcpApi.oauthRequest(requestId);
        const allowed = scopesUpTo(r.max_scope);
        scope.set(allowed.includes(r.scope) ? r.scope : allowed[allowed.length - 1]!);
        req.set(r);
      } catch (err) {
        error.set(errorMessage(err));
      }
    })();
  });

  const submit = async (approve: boolean) => {
    if (busy()) return;
    busy.set(approve ? "approve" : "deny");
    try {
      const r = await mcpApi.oauthDecide(requestId, approve ? { approve, scope: scope() as McpScope, allow_sensitive: allowSensitive() } : { approve });
      window.location.href = r.redirect_to;
    } catch (err) {
      error.set(errorMessage(err));
      busy.set("");
    }
  };

  return (
    <main class="flex min-h-dvh items-center justify-center bg-background p-4 sm:p-6">
      <div class="pointer-events-none fixed inset-0 overflow-hidden" aria-hidden="true">
        <div class="absolute -top-40 left-1/2 size-[36rem] -translate-x-1/2 rounded-full bg-accent/10 blur-3xl" />
      </div>
      <div class="relative w-full max-w-sm">
        <div class="mb-6 flex items-center justify-center gap-3">
          <span class="grid size-12 place-items-center rounded-2xl bg-surface text-accent shadow-lg">
            <Icon icon={Link2} size={22} />
          </span>
          <Icon icon={ArrowLeftRight} size={18} class="text-muted" />
          <img src="./icon.svg" alt="" class="size-12 rounded-2xl shadow-lg" />
        </div>
        <Card class="p-1">
          <Card.Content class="flex flex-col gap-4 p-5">
            {() =>
              error() ? (
                <Alert status="danger">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Title>{t("auth.oauth.cannot_continue")}</Alert.Title>
                    <Alert.Description>{error()}</Alert.Description>
                  </Alert.Content>
                </Alert>
              ) : !req() ? (
                <div class="flex justify-center py-6">
                  <Spinner size="sm" />
                </div>
              ) : (
                untrack(() => (
                  <>
                    <div class="text-center">
                      <h1 class="text-lg font-semibold tracking-tight">{t("auth.oauth.title", { client: req()!.client_name })}</h1>
                      <p class="mt-1 text-sm text-muted">
                        {t("auth.oauth.signed_in_as", { name: user()?.name ?? user()?.username ?? "" })}{" "}
                        {t("auth.oauth.return_to", { host: req()!.redirect_host })}
                      </p>
                    </div>
                    <Pick variant={FIELD} label={t("auth.oauth.access")} items={scopesUpTo(req()!.max_scope).map((s) => ({ value: s, label: t(SCOPE_KEY[s]) }))} value={scope} />
                    <div>
                      <Switch isSelected={allowSensitive} label={t("auth.oauth.allow_sensitive")} />
                      <p class="mt-1 text-xs text-muted">{t("auth.oauth.allow_sensitive_hint")}</p>
                    </div>
                    <div class="grid grid-cols-2 gap-2">
                      <Button variant="tertiary" isPending={busy() === "deny"} isDisabled={busy() === "approve"} onPress={() => void submit(false)}>
                        <Icon icon={X} size={16} />
                        {t("auth.oauth.deny")}
                      </Button>
                      <Button variant="primary" isPending={busy() === "approve"} isDisabled={busy() === "deny"} onPress={() => void submit(true)}>
                        <Icon icon={Check} size={16} />
                        {t("auth.oauth.approve")}
                      </Button>
                    </div>
                  </>
                ))
              )
            }
          </Card.Content>
        </Card>
      </div>
    </main>
  );
}

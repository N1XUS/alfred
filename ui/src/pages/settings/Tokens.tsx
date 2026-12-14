// i18n: strict
// Settings › Account & tokens: your language and appearance, sessions and long-lived access tokens (every role).
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { TextField } from "@rivetjs/ui/textfield";
import { Copy, KeyRound, LogOut, Smartphone, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { attempt } from "../../api/store.ts";
import type { TokenInfo } from "../../api/types.ts";
import { Panel, FIELD, Loaded, useLoad, SecretReveal } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { dateTime, relativeTime } from "../../lib/format.ts";
import { copy } from "../../lib/clipboard.ts";
import { t } from "../../lib/i18n.ts";
import { MyLanguage } from "../../components/LanguageSettings.tsx";
import { MyAppearance } from "../../components/AppearanceSettings.tsx";

export function TokensSection() {
  const loader = useLoad(() => api.tokens());
  const { data: list, reload: load } = loader;
  const newName = signal("");
  const creating = signal(false);
  const created = signal<{ name: string; token: string } | null>(null);
  const createdOpen = signal(false);

  const create = async () => {
    const n = newName().trim();
    if (!n) return;
    const tok = await attempt(() => api.createToken(n), t("settings.tokens.create_failed"), undefined, creating);
    if (!tok) return;
    newName.set("");
    created.set({ name: tok.name, token: tok.token });
    createdOpen.set(true);
    void load();
  };

  const revokingAll = signal(false);
  const revokeAll = async () => {
    const yes = await confirm({
      title: t("settings.tokens.sign_out_others_q"),
      body: t("settings.tokens.sign_out_others_body"),
      confirmLabel: t("settings.tokens.sign_out_others_confirm"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.revokeAllTokens(),
      t("settings.tokens.sign_out_others_failed"),
      t("settings.tokens.sign_out_others_done"),
      revokingAll,
    );
    if (ok) void load();
  };

  const revoke = async (tok: TokenInfo) => {
    const yes = await confirm({
      title: t("settings.tokens.revoke_q", { name: tok.name }),
      body: tok.kind === "session" ? t("settings.tokens.revoke_session_body") : t("settings.tokens.revoke_token_body"),
      confirmLabel: t("settings.tokens.revoke"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteToken(tok.id),
      t("settings.tokens.revoke_failed"),
      t("settings.tokens.revoked"),
    );
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== tok.id));
  };

  const copyToken = () => copy(created()?.token ?? "", t("common.action.copied"), t("settings.tokens.copy_failed"));

  return (
    <div class="flex flex-col gap-5">
      <MyLanguage />
      <MyAppearance />
      <Panel>
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="min-w-[14rem] flex-1">
            <h2 class="mb-1 font-semibold">{t("settings.tokens.sessions")}</h2>
            <p class="text-sm text-muted">{t("settings.tokens.sessions_hint")}</p>
          </div>
          <Button
            variant="danger-soft"
            isPending={revokingAll()}
            onPress={revokeAll}
          >
            <Icon icon={LogOut} size={16} class="rtl:-scale-x-100" />
            {t("settings.tokens.sign_out_others")}
          </Button>
        </div>
      </Panel>
      <Panel>
        <h2 class="mb-1 font-semibold">{t("settings.tokens.long_lived")}</h2>
        <p class="mb-3 text-sm text-muted">{t("settings.tokens.long_lived_hint")}</p>
        <form
          class="flex flex-col gap-2 sm:flex-row sm:items-end"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <div class="flex-1">
            <TextField
              variant={FIELD}
              label={t("settings.tokens.name")}
              value={newName}
              placeholder={t("settings.tokens.name_placeholder")}
              autoComplete="off"
            />
          </div>
          <Button
            type="submit"
            variant="primary"
            isPending={creating()}
            isDisabled={!newName().trim()}
          >
            <Icon icon={KeyRound} size={16} />
            {t("settings.tokens.create")}
          </Button>
        </form>
      </Panel>
      <Loaded of={loader} empty={() => <p class="text-sm text-muted">{t("settings.tokens.none")}</p>}>
        {(tokens) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={tokens()} by={(tok) => tok.id}>
              {(tok) => (
                <li class="flex items-center gap-3 px-4 py-3">
                  <Icon
                    icon={tok().kind === "session" ? Smartphone : KeyRound}
                    size={18}
                    class="shrink-0 text-muted"
                  />
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{tok().name}</p>
                    <p class="truncate text-xs text-muted">
                      {tok().last_used_at
                        ? t("settings.tokens.created_used", { created: dateTime(tok().created_at), used: relativeTime(tok().last_used_at) })
                        : t("settings.tokens.created_never_used", { created: dateTime(tok().created_at) })}
                    </p>
                  </div>
                  <Chip size="sm" variant="soft">
                    {tok().kind === "session" ? t("settings.tokens.kind_session") : t("settings.tokens.kind_long_lived")}
                  </Chip>
                  <Tip label={t("settings.tokens.revoke_token")}>
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={t("settings.tokens.revoke_named", { name: tok().name })}
                      onPress={() => revoke(tok())}
                    >
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              )}
            </For>
          </ul>
        )}
      </Loaded>
      <Modal.Content isOpen={createdOpen} size="md" isDismissable={false}>
        <Modal.Header>
          <Modal.Heading>{t("settings.tokens.created_title", { name: created()?.name ?? "" })}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <SecretReveal value={created()?.token ?? ""} note={t("settings.tokens.copy_now")} />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="secondary" onPress={copyToken}>
            <Icon icon={Copy} size={16} />
            {t("common.action.copy")}
          </Button>
          <Button
            variant="primary"
            onPress={() => {
              createdOpen.set(false);
              created.set(null);
            }}
          >
            {t("common.action.done")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

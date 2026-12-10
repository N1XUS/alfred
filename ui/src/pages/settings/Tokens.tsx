// Settings › Account & tokens: sessions and long-lived access tokens.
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
    const t = await attempt(() => api.createToken(n), "Could not create token", undefined, creating);
    if (!t) return;
    newName.set("");
    created.set({ name: t.name, token: t.token });
    createdOpen.set(true);
    void load();
  };

  const revokingAll = signal(false);
  const revokeAll = async () => {
    const yes = await confirm({
      title: "Sign out other sessions?",
      body: "Every other browser and phone is signed out and every long-lived token stops working. This device stays signed in.",
      confirmLabel: "Sign out others",
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.revokeAllTokens(),
      "Could not sign out other sessions",
      "Other sessions signed out",
      revokingAll,
    );
    if (ok) void load();
  };

  const revoke = async (t: TokenInfo) => {
    const yes = await confirm({
      title: `Revoke “${t.name}”?`,
      body:
        t.kind === "session"
          ? "That device is signed out."
          : "Anything using this token stops working.",
      confirmLabel: "Revoke",
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteToken(t.id),
      "Could not revoke token",
      "Token revoked",
    );
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== t.id));
  };

  const copyToken = () => copy(created()?.token ?? "", "Copied", "Copy failed: select the token and copy it manually");

  return (
    <div class="flex flex-col gap-5">
      <Panel>
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="min-w-[14rem] flex-1">
            <h2 class="mb-1 font-semibold">Sessions</h2>
            <p class="text-sm text-muted">
              Signed in somewhere you no longer use? Sign out everywhere else.
              Changing a password also signs out other devices and revokes
              long-lived tokens.
            </p>
          </div>
          <Button
            variant="danger-soft"
            isPending={revokingAll()}
            onPress={revokeAll}
          >
            <Icon icon={LogOut} size={16} />
            Sign out other sessions
          </Button>
        </div>
      </Panel>
      <Panel>
        <h2 class="mb-1 font-semibold">Long-lived access tokens</h2>
        <p class="mb-3 text-sm text-muted">
          For scripts and other apps. A token is shown once, right after you
          create it.
        </p>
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
              label="Token name"
              value={newName}
              placeholder="e.g. Grafana"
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
            Create token
          </Button>
        </form>
      </Panel>
      <Loaded of={loader} empty={() => <p class="text-sm text-muted">No tokens.</p>}>
        {(tokens) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={tokens()} by={(t) => t.id}>
              {(t) => (
                <li class="flex items-center gap-3 px-4 py-3">
                  <Icon
                    icon={t().kind === "session" ? Smartphone : KeyRound}
                    size={18}
                    class="shrink-0 text-muted"
                  />
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{t().name}</p>
                    <p class="truncate text-xs text-muted">
                      Created {dateTime(t().created_at)} ·{" "}
                      {t().last_used_at
                        ? `used ${relativeTime(t().last_used_at)}`
                        : "never used"}
                    </p>
                  </div>
                  <Chip size="sm" variant="soft">
                    {t().kind === "session" ? "Session" : "Long-lived"}
                  </Chip>
                  <Tip label="Revoke token">
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={`Revoke ${t().name}`}
                      onPress={() => revoke(t())}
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
          <Modal.Heading>Token “{created()?.name ?? ""}” created</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <SecretReveal value={created()?.token ?? ""} note="Copy it now. You will not be able to see it again." />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="secondary" onPress={copyToken}>
            <Icon icon={Copy} size={16} />
            Copy
          </Button>
          <Button
            variant="primary"
            onPress={() => {
              createdOpen.set(false);
              created.set(null);
            }}
          >
            Done
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

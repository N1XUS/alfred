// i18n: strict
// Settings › Users › Guest links: time-limited access for visitors (babysitter, holiday rental, a wall tablet). A link
// signs its holder in as a guest with the rooms chosen here, until it ends or is revoked; optional PIN, kiosk mode
// (dashboard only), chat, and whether it works away from home (through remote access). The code is shown once.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { QRCode } from "@rivetjs/ui/qr-code";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Copy, Link2, Plus, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { attempt } from "../../api/store.ts";
import type { GuestLink, Scope } from "../../api/types.ts";
import { Empty, FIELD, FormDialog, Loaded, Panel, SecretReveal, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { copy } from "../../lib/clipboard.ts";
import { dateTime, relativeTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { EXPIRY_PRESETS, expiryAfter, grantsNothing, normalizeScope } from "../../lib/scope.ts";
import { ScopeFields, ScopeSummaryLine } from "./ScopeSheet.tsx";

/** The URL a guest opens: this UI with the code in the fragment (never sent to a server, stripped on open). */
function linkUrl(code: string): string {
  return `${location.origin}${location.pathname}#guest=${encodeURIComponent(code)}`;
}

export function GuestLinksSection(props: { onChanged?: () => void }) {
  const loader = useLoad(() => api.guestLinks());
  const list = loader.data;

  const open = signal(false);
  const name = signal("");
  const duration = signal("24");
  const pin = signal("");
  const kiosk = signal(false);
  const chat = signal(false);
  const remote = signal(false);
  const reusable = signal(false);
  const scope = signal<Scope>({});
  const saving = signal(false);
  const created = signal<{ url: string; name: string; pin: boolean } | null>(null);
  const shown = signal(false);

  const reset = () => {
    name.set("");
    duration.set("24");
    pin.set("");
    kiosk.set(false);
    chat.set(false);
    remote.set(false);
    reusable.set(false);
    scope.set({});
  };

  const create = async () => {
    const p = pin().trim();
    if (p && !/^\d{4,8}$/.test(p)) return toast.danger(t("admin.links.pin_invalid"));
    if (grantsNothing("guest", scope())) return toast.danger(t("admin.links.need_scope"), { description: t("admin.links.need_scope_hint") });
    const hours = EXPIRY_PRESETS.find((x) => x.value === duration())?.hours ?? 24;
    const r = await attempt(
      () =>
        api.createGuestLink({
          name: name().trim() || t("admin.links.default_name"),
          expires_at: expiryAfter(hours, Date.now()),
          pin: p || undefined,
          kiosk: kiosk(),
          chat: chat(),
          remote: remote(),
          single_use: !reusable(),
          scope: normalizeScope("guest", scope()),
        }),
      t("admin.links.create_failed"),
      undefined,
      saving,
    );
    if (!r) return;
    open.set(false);
    created.set({ url: linkUrl(r.code), name: r.link.name, pin: r.link.has_pin });
    shown.set(true);
    reset();
    await loader.reload();
    props.onChanged?.();
  };

  const revoke = async (l: GuestLink) => {
    const yes = await confirm({
      title: t("admin.links.revoke_q", { name: l.name }),
      body: l.sessions ? t("admin.links.revoke_body_sessions", { n: l.sessions }) : t("admin.links.revoke_body"),
      confirmLabel: t("admin.links.revoke"),
    });
    if (!yes) return;
    const ok = await attempt(() => api.revokeGuestLink(l.id), t("admin.links.revoke_failed"), t("admin.links.revoked"));
    if (ok) list.update((x) => (x ?? []).filter((y) => y.id !== l.id));
  };

  return (
    <Panel
      title={
        <>
          {t("admin.links.title")}
          {list() != null && <span class="font-normal text-muted">· {list()!.length}</span>}
        </>
      }
      icon={Link2}
      actions={
        <Button size="sm" variant="secondary" onPress={() => open.set(true)}>
          <Icon icon={Plus} size={14} />
          {t("admin.links.new")}
        </Button>
      }
    >
      <Loaded
        of={loader}
        empty={() => <Empty icon={Link2} title={t("admin.links.empty")} description={t("admin.links.empty_hint")} />}
      >
        {(links) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
            <For each={links()} by={(l) => l.id}>
              {(l) => (
                <li class="flex flex-wrap items-center gap-2 px-4 py-3">
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium">{l().name}</p>
                    <p class="truncate text-xs text-muted">
                      {l().expired ? t("admin.links.ended_ago", { when: relativeTime(l().expires_at) }) : t("admin.links.until", { when: dateTime(l().expires_at) })}
                      {" · "}
                      {t("admin.links.used", { n: l().uses })}
                      {l().sessions ? ` · ${t("admin.links.signed_in", { n: l().sessions })}` : ""}
                    </p>
                  </div>
                  {l().expired && <Chip size="sm" variant="soft" color="danger">{t("admin.links.ended")}</Chip>}
                  {l().has_pin && <Chip size="sm" variant="soft">{t("admin.links.pin_chip")}</Chip>}
                  {l().kiosk && <Chip size="sm" variant="soft" color="accent">{t("admin.links.kiosk_chip")}</Chip>}
                  {l().remote ? <Chip size="sm" variant="soft" color="warning">{t("admin.links.remote_chip")}</Chip> : <Chip size="sm" variant="soft">{t("admin.links.home_chip")}</Chip>}
                  {!l().single_use && <Chip size="sm" variant="soft">{t("admin.links.reusable_chip")}</Chip>}
                  <Tip label={t("admin.links.revoke")}>
                    <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.links.revoke_named", { name: l().name })} onPress={() => void revoke(l())}>
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              )}
            </For>
          </ul>
        )}
      </Loaded>

      <FormDialog open={open} title={t("admin.links.new")} size="md" scroll="inside" saveLabel={t("admin.links.create")} pending={saving()} onSave={() => void create()}>
        <form
          class="flex flex-col gap-5"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <TextField variant={FIELD} label={t("admin.links.who")} value={name} placeholder={t("admin.links.who_placeholder")} autoComplete="off" />
          <Pick label={t("admin.links.works_for")} items={EXPIRY_PRESETS.map((p) => ({ value: p.value, label: p.label }))} value={duration} description={t("admin.links.works_for_hint")} />
          <ScopeSummaryLine role={() => "guest"} scope={() => scope()} />
          <ScopeFields role={() => "guest"} draft={scope} compact />
          <TextField
            variant={FIELD}
            label={t("admin.links.pin")}
            value={pin}
            inputMode="numeric"
            autoComplete="off"
            maxLength={8}
            description={t("admin.links.pin_hint")}
          />
          <div class="flex flex-col gap-3">
            <Switch isSelected={kiosk} label={t("admin.links.kiosk")} />
            <Switch isSelected={chat} label={t("admin.links.chat")} />
            <Switch isSelected={reusable} label={t("admin.links.reusable")} />
            <Switch isSelected={remote} label={t("admin.links.remote")} />
          </div>
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <FormDialog open={shown} title={t("admin.links.created_title", { name: created()?.name ?? "" })} size="sm" saveLabel={t("admin.links.copy")} saveIcon={Copy} cancelVariant="tertiary" onSave={() => void copy(untrack(created)?.url ?? "", t("admin.links.copied"))}>
        {() => {
          const c = created();
          if (!c) return null;
          return (
            <div class="flex flex-col items-center gap-4">
              <QRCode value={c.url} size={200} aria-label={t("admin.links.qr")} />
              <SecretReveal value={c.url} note={c.pin ? t("admin.links.shown_once_pin") : t("admin.links.shown_once")} />
            </div>
          );
        }}
      </FormDialog>
    </Panel>
  );
}

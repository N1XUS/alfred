// i18n: strict
// Settings › Users › invites: instead of typing a password for someone, an admin creates a single-use link (QR, copy)
// for a member (or, the owner only, an admin). The person opens it, picks a username, password and language, and is
// signed in. Open invites are listed here and can be revoked. "Set a password instead" keeps the old way for households
// that need it.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { QRCode } from "@rivetjs/ui/qr-code";
import { TextField } from "@rivetjs/ui/textfield";
import { Copy, KeyRound, MailPlus, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { attempt, isOwner, ROLE_LABEL } from "../../api/store.ts";
import type { Invite, Role } from "../../api/types.ts";
import { FIELD, FormDialog, Loaded, Panel, SecretReveal, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { copy } from "../../lib/clipboard.ts";
import { dateTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { INVITE_DAYS, inviteLink } from "../../lib/onboarding.ts";

/**
 * The invite dialog (opened by Users › Add person), the link it made (QR + copy) and the open invites.
 * `onPasswordInstead`: the admin wants to set a password themselves (the classic "new user" form).
 */
export function InvitesSection(props: { open: Signal<boolean>; onPasswordInstead: () => void }) {
  const loader = useLoad(() => api.invites());
  const list = loader.data;
  const name = signal("");
  const role = signal<string>("member");
  const days = signal("7");
  const saving = signal(false);
  const created = signal<{ url: string; name: string; role: Role; expires: string } | null>(null);
  const shown = signal(false);

  const roles = () => (isOwner() ? (["member", "admin"] as Role[]) : (["member"] as Role[])).map((r) => ({ value: r, label: ROLE_LABEL[r] }));

  const create = async () => {
    const r = await attempt(
      () => api.createInvite({ role: role() as Role, name: name().trim() || undefined, days: Number(days()) }),
      t("admin.invites.create_failed"),
      undefined,
      saving,
    );
    if (!r) return;
    props.open.set(false);
    created.set({ url: inviteLink(r.url, r.code, location.origin, location.pathname), name: r.invite.name, role: r.invite.role, expires: r.invite.expires_at });
    shown.set(true);
    name.set("");
    role.set("member");
    days.set("7");
    await loader.reload();
  };

  const revoke = async (i: Invite) => {
    const who = i.name || t("admin.invites.unnamed");
    const yes = await confirm({ title: t("admin.invites.revoke_q", { name: who }), body: t("admin.invites.revoke_body"), confirmLabel: t("admin.invites.revoke") });
    if (!yes) return;
    const ok = await attempt(() => api.revokeInvite(i.id), t("admin.invites.revoke_failed"), t("admin.invites.revoked"));
    if (ok) list.update((x) => (x ?? []).filter((y) => y.id !== i.id));
  };

  const passwordInstead = () => {
    props.open.set(false);
    props.onPasswordInstead();
  };

  return (
    <>
      {(list()?.length ?? 0) > 0 && (
        <Panel
          class="mt-6"
          title={
            <>
              {t("admin.invites.title")}
              <span class="font-normal text-muted">· {list()?.length ?? 0}</span>
            </>
          }
          icon={MailPlus}
        >
          <Loaded of={loader}>
            {(invites) => (
              <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
                <For each={invites()} by={(i) => i.id}>
                  {(i) => (
                    <li class="flex flex-wrap items-center gap-2 px-4 py-3">
                      <div class="min-w-0 flex-1">
                        <p class="truncate font-medium">{i().name || t("admin.invites.unnamed")}</p>
                        <p class="truncate text-xs text-muted">{t("admin.invites.until", { when: dateTime(i().expires_at) })}</p>
                      </div>
                      <Chip size="sm" variant="soft" color={i().role === "admin" ? "accent" : "default"}>
                        {ROLE_LABEL[i().role]}
                      </Chip>
                      <Tip label={t("admin.invites.revoke")}>
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={t("admin.invites.revoke_named", { name: i().name || t("admin.invites.unnamed") })}
                          isDisabled={i().role === "admin" && !isOwner()}
                          onPress={() => void revoke(i())}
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
        </Panel>
      )}

      <FormDialog open={props.open} title={t("admin.invites.new")} size="sm" saveLabel={t("admin.invites.create")} saveIcon={MailPlus} pending={saving()} onSave={() => void create()}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <p class="text-sm text-muted">{t("admin.invites.intro")}</p>
          <TextField variant={FIELD} label={t("admin.invites.name")} value={name} autoComplete="off" description={t("admin.invites.name_hint")} />
          <Pick label={t("admin.users.role")} items={roles()} value={role} description={t(`admin.users.role_hint.${role()}`)} />
          <Pick label={t("admin.invites.valid_for")} items={INVITE_DAYS.map((d) => ({ value: String(d), label: t("admin.invites.days", { n: d }) }))} value={days} />
          <Button variant="ghost" size="sm" class="self-start" onPress={passwordInstead}>
            <Icon icon={KeyRound} size={14} />
            {t("admin.invites.password_instead")}
          </Button>
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <FormDialog
        open={shown}
        title={t("admin.invites.created_title")}
        size="sm"
        saveLabel={t("admin.invites.copy")}
        saveIcon={Copy}
        cancelVariant="tertiary"
        onSave={() => void copy(untrack(created)?.url ?? "", t("admin.invites.copied"))}
      >
        {() => {
          const c = created();
          if (!c) return null;
          return (
            <div class="flex flex-col items-center gap-4">
              <p class="self-stretch text-sm text-muted">
                {t("admin.invites.created_body", { role: ROLE_LABEL[c.role], when: dateTime(c.expires) })}
              </p>
              <QRCode value={c.url} size={200} aria-label={t("admin.invites.qr")} />
              <SecretReveal value={c.url} note={t("admin.invites.shown_once")} />
            </div>
          );
        }}
      </FormDialog>
    </>
  );
}

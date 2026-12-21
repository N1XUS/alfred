// i18n: strict
// Settings › Users: who can sign in, their role and access (rooms / devices, view as), password and two-factor reset,
// ownership transfer, member invites (link / QR; setting a password stays as a secondary option), guest links.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Avatar } from "@rivetjs/ui/avatar";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Crown, KeyRound, Pencil, ShieldCheck, ShieldOff, Trash2, UserPlus } from "lucide";
import { api } from "../../api/client.ts";
import { attempt, isAdmin, isAdminRole, isOwner, ROLE_LABEL, roleOf, user } from "../../api/store.ts";
import type { Role, User } from "../../api/types.ts";
import { Pick } from "../../components/Pick.tsx";
import { FIELD, Loaded, useLoad, FormDialog } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { AdminOnly } from "./AdminOnly.tsx";
import { GuestLinksSection } from "./GuestLinks.tsx";
import { InvitesSection } from "./Invites.tsx";
import { ScopeSheet } from "./ScopeSheet.tsx";
import { dateTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { EXPIRY_PRESETS, expiryAfter, grantsNothing, isScopedRole } from "../../lib/scope.ts";

/** What a role may do, in words (read while rendering). */
const roleHint = (r: Role): string => t(`admin.users.role_hint.${r}`);

const expiryOptions = () => EXPIRY_PRESETS.map((p) => ({ value: p.value, label: p.label }));
const hoursOf = (v: string): number => EXPIRY_PRESETS.find((p) => p.value === v)?.hours ?? 168;

/** Roles the signed-in user may hand out. */
function assignable(): { value: string; label: string }[] {
  const roles: Role[] = isOwner() ? ["admin", "member", "restricted", "guest"] : ["member", "restricted", "guest"];
  return roles.map((r) => ({ value: r, label: ROLE_LABEL[r] }));
}

/** The hub's rule: the owner manages everyone; admins manage members and below, and themselves. */
function canManage(u: User): boolean {
  if (isOwner()) return true;
  return u.id === user()?.id || !isAdminRole(roleOf(u));
}

export function UsersSection() {
  const loader = useLoad(async (): Promise<User[]> => (untrack(isAdmin) ? api.users() : []));
  const list = loader.data;
  // "Add person" invites by link; `open` is the secondary "set a password instead" form.
  const inviteOpen = signal(false);
  const open = signal(false);
  const username = signal("");
  const name = signal("");
  const password = signal("");
  const newRole = signal<string>("member");
  const newExpiry = signal("168");
  const saving = signal(false);

  // Access sheet (scope editor + view as). `scopePrompt`: opened because the role now needs a scope.
  const scopeOpen = signal(false);
  const scopeUser = signal<User | null>(null);
  const scopePrompt = signal(false);
  const openScope = (u: User, prompt = false) => {
    scopeUser.set(u);
    scopePrompt.set(prompt);
    scopeOpen.set(true);
  };
  /** A restricted user or guest who would see nothing: ask for a scope right away. */
  const promptScope = (u: User) => {
    if (!grantsNothing(roleOf(u), u.scope)) return;
    toast.info(t("admin.users.choose_scope", { name: u.name || u.username }), { description: t("admin.users.choose_scope_hint") });
    openScope(u, true);
  };

  const create = async () => {
    if (!username().trim() || password().length < 8)
      return toast.danger(t("admin.users.create_invalid"));
    const u = await attempt(
      () =>
        api.createUser({
          username: username().trim(),
          name: name().trim() || username().trim(),
          password: password(),
          role: newRole() as Role,
          expires_at: newRole() === "guest" ? expiryAfter(hoursOf(newExpiry()), Date.now()) : undefined,
        }),
      t("admin.users.create_failed"),
      t("admin.users.created"),
      saving,
    );
    if (!u) return;
    list.update((l) => [...(l ?? []), u]);
    open.set(false);
    promptScope(u);
    username.set("");
    name.set("");
    password.set("");
    newRole.set("member");
  };

  // Edit dialog (rename, role, password reset, ownership)
  const editOpen = signal(false);
  const editing = signal<User | null>(null);
  const editName = signal("");
  const editRole = signal<string>("member");
  const editPassword = signal("");
  const editExpiry = signal("168");
  const editSaving = signal(false);

  const startEdit = (u: User) => {
    editing.set(u);
    editName.set(u.name);
    editRole.set(roleOf(u));
    editPassword.set("");
    editOpen.set(true);
  };

  const saveEdit = async () => {
    const u = editing();
    if (!u) return;
    const body: { name?: string; role?: Role; password?: string; expires_at?: string } = {};
    if (editName().trim() && editName().trim() !== u.name)
      body.name = editName().trim();
    if (editRole() !== roleOf(u)) body.role = editRole() as Role;
    // Guests need an end date: picked when someone becomes a guest.
    if (body.role === "guest") body.expires_at = expiryAfter(hoursOf(editExpiry()), Date.now());
    if (editPassword()) {
      if (editPassword().length < 8)
        return toast.danger(t("admin.users.password_short"));
      body.password = editPassword();
    }
    if (!Object.keys(body).length) {
      editOpen.set(false);
      return;
    }
    const updated = await attempt(
      () => api.updateUser(u.id, body),
      t("admin.users.update_failed"),
      body.password ? t("admin.users.updated_password") : t("admin.users.updated"),
      editSaving,
    );
    if (!updated) return;
    list.update((l) =>
      (l ?? []).map((x) => (x.id === updated.id ? updated : x)),
    );
    if (updated.id === user()?.id) user.set(updated);
    editOpen.set(false);
    if (body.role) promptScope(updated);
  };

  const resetMfa = async () => {
    const u = editing();
    if (!u) return;
    const yes = await confirm({
      title: t("admin.users.mfa_off_q", { name: u.name || u.username }),
      body: t("admin.users.mfa_off_body"),
      confirmLabel: t("admin.users.mfa_off"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.resetUserMfa(u.id),
      t("admin.users.mfa_off_failed"),
      t("admin.users.mfa_off_done"),
    );
    if (!ok) return;
    const updated = { ...u, mfa: false };
    editing.set(updated);
    list.update((l) => (l ?? []).map((x) => (x.id === u.id ? updated : x)));
  };

  const transfer = async () => {
    const u = editing();
    if (!u) return;
    const yes = await confirm({
      title: t("admin.users.transfer_q", { name: u.name || u.username }),
      body: t("admin.users.transfer_body"),
      confirmLabel: t("admin.users.transfer"),
    });
    if (!yes) return;
    const updated = await attempt(
      () => api.transferOwnership(u.id),
      t("admin.users.transfer_failed"),
      t("admin.users.transferred"),
    );
    if (!updated) return;
    const me = user();
    list.update((l) =>
      (l ?? []).map((x) =>
        x.id === updated.id
          ? updated
          : x.id === me?.id
            ? { ...x, role: "admin" as Role, is_admin: true }
            : x,
      ),
    );
    if (me) user.set({ ...me, role: "admin", is_admin: true });
    editOpen.set(false);
  };

  const remove = async (u: User) => {
    const yes = await confirm({
      title: t("admin.users.delete_q", { name: u.name || u.username }),
      body: t("admin.users.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteUser(u.id),
      t("admin.users.delete_failed"),
      t("admin.users.deleted"),
    );
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== u.id));
  };

  if (!untrack(isAdmin)) return <AdminOnly />;

  return (
    <div>
      <div class="mb-4 flex items-center justify-between gap-2">
        <p class="text-sm text-muted">{t("admin.users.intro")}</p>
        <Button variant="primary" size="sm" onPress={() => inviteOpen.set(true)}>
          <Icon icon={UserPlus} size={14} />
          {t("admin.users.add")}
        </Button>
      </div>
      <Loaded of={loader}>
        {(users) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={users()} by={(u) => u.id}>
              {(u) => (
                <li class="flex items-center gap-3 px-4 py-3">
                  <Avatar size="sm">
                    <Avatar.Fallback>
                      {(u().name || u().username).slice(0, 2).toUpperCase()}
                    </Avatar.Fallback>
                  </Avatar>
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium">
                      {u().name || u().username}
                      {u().id === user()?.id && (
                        <span class="ms-1 text-xs font-normal text-muted">
                          {t("admin.users.you")}
                        </span>
                      )}
                    </p>
                    <p class="truncate text-xs text-muted">
                      @{u().username}
                      {u().expires_at ? ` · ${t("admin.users.until", { when: dateTime(u().expires_at) })}` : ""}
                    </p>
                  </div>
                  {u().mfa && (
                    <Tip label={t("admin.users.mfa_on")}>
                      <Icon
                        icon={ShieldCheck}
                        size={16}
                        class="text-success"
                        title={t("admin.users.mfa_on")}
                      />
                    </Tip>
                  )}
                  {roleOf(u()) !== "member" && (
                    <Chip
                      size="sm"
                      variant="soft"
                      color={isAdminRole(roleOf(u())) ? "accent" : "default"}
                    >
                      {ROLE_LABEL[roleOf(u())]}
                    </Chip>
                  )}
                  {grantsNothing(roleOf(u()), u().scope) && (
                    <Chip size="sm" variant="soft" color="warning">
                      {t("admin.users.sees_nothing")}
                    </Chip>
                  )}
                  {!isAdminRole(roleOf(u())) && (
                    <Tip label={t("admin.users.access")}>
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        aria-label={t("admin.users.access_named", { name: u().username })}
                        isDisabled={!canManage(u())}
                        onPress={() => openScope(u())}
                      >
                        <Icon icon={KeyRound} size={14} />
                      </Button>
                    </Tip>
                  )}
                  <Tip label={t("admin.users.edit")}>
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={t("admin.users.edit_named", { name: u().username })}
                      isDisabled={!canManage(u())}
                      onPress={() => startEdit(u())}
                    >
                      <Icon icon={Pencil} size={14} />
                    </Button>
                  </Tip>
                  <Tip label={t("admin.users.delete")}>
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={t("admin.users.delete_named", { name: u().username })}
                      isDisabled={
                        u().id === user()?.id ||
                        roleOf(u()) === "owner" ||
                        !canManage(u())
                      }
                      onPress={() => remove(u())}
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
      <ScopeSheet
        open={scopeOpen}
        user={() => scopeUser()}
        prompt={() => scopePrompt()}
        onSaved={(u) => {
          scopeUser.set(u);
          scopePrompt.set(false);
          list.update((l) => (l ?? []).map((x) => (x.id === u.id ? u : x)));
        }}
      />
      <InvitesSection open={inviteOpen} onPasswordInstead={() => open.set(true)} />
      <div class="mt-6">
        <GuestLinksSection onChanged={() => void loader.reload()} />
      </div>
      <FormDialog open={editOpen} title={t("admin.users.edit_title", { name: editing()?.username ?? "" })} size="sm" pending={editSaving()} onSave={saveEdit}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void saveEdit();
          }}
        >
          <TextField
            variant={FIELD}
            label={t("admin.users.display_name")}
            value={editName}
            autoComplete="off"
          />
          {editing() && roleOf(editing()!) === "owner" ? (
            <p class="text-sm text-muted">
              {t("admin.users.owner_line", { hint: roleHint("owner") })}
            </p>
          ) : editing()?.id === user()?.id ? (
            <p class="text-sm text-muted">
              {t("admin.users.own_role", { role: ROLE_LABEL[roleOf(editing()!)] })}
            </p>
          ) : (
            <Pick
              label={t("admin.users.role")}
              items={assignable()}
              value={editRole}
              description={roleHint(editRole() as Role)}
            />
          )}
          {editRole() === "guest" && editing() && roleOf(editing()!) !== "guest" && (
            <Pick label={t("admin.users.guest_until")} items={expiryOptions()} value={editExpiry} />
          )}
          {isOwner() &&
            editing() &&
            roleOf(editing()!) === "admin" &&
            editRole() === "admin" && (
              <div class="flex items-center justify-between gap-3 rounded-xl bg-default px-3 py-2">
                <p class="text-sm">{t("admin.users.transfer_hint")}</p>
                <Button size="sm" variant="secondary" onPress={transfer}>
                  <Icon icon={Crown} size={14} />
                  {t("admin.users.make_owner")}
                </Button>
              </div>
            )}
          {/* Your own password and two-factor change under Account (with your current password). */}
          {editing()?.id !== user()?.id && (
            <TextField
              variant={FIELD}
              label={t("admin.users.new_password")}
              type="password"
              value={editPassword}
              autoComplete="new-password"
              placeholder={t("admin.users.new_password_placeholder")}
              description={t("admin.users.new_password_hint")}
            />
          )}
          {editing()?.mfa && editing()?.id !== user()?.id && (
            <div class="flex items-center justify-between gap-3 rounded-xl bg-default px-3 py-2">
              <p class="text-sm">{t("admin.users.mfa_is_on")}</p>
              <Button size="sm" variant="danger-soft" onPress={resetMfa}>
                <Icon icon={ShieldOff} size={14} />
                {t("admin.users.mfa_off")}
              </Button>
            </div>
          )}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
      <FormDialog open={open} title={t("admin.users.new")} size="sm" saveLabel={t("admin.users.create")} pending={saving()} onSave={create}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <TextField
            variant={FIELD}
            label={t("admin.users.display_name")}
            value={name}
            autoComplete="off"
          />
          <TextField
            variant={FIELD}
            label={t("admin.users.username")}
            value={username}
            isRequired
            autoComplete="off"
          />
          <TextField
            variant={FIELD}
            label={t("admin.users.password")}
            type="password"
            value={password}
            isRequired
            autoComplete="new-password"
            description={t("admin.users.password_hint")}
          />
          <Pick
            label={t("admin.users.role")}
            items={assignable()}
            value={newRole}
            description={roleHint(newRole() as Role)}
          />
          {newRole() === "guest" && <Pick label={t("admin.users.guest_until")} items={expiryOptions()} value={newExpiry} />}
          {isScopedRole(newRole() as Role) && <p class="text-xs text-muted">{t("admin.users.scope_next")}</p>}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}

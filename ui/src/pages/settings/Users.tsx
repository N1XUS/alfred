// Settings › Users: who can sign in, their role and access (rooms / devices, view as), password and two-factor reset,
// ownership transfer, guest links.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Avatar } from "@rivetjs/ui/avatar";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Crown, KeyRound, Pencil, Plus, ShieldCheck, ShieldOff, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { attempt, isAdmin, isAdminRole, isOwner, ROLE_LABEL, user } from "../../api/store.ts";
import type { Role, User } from "../../api/types.ts";
import { Pick } from "../../components/Pick.tsx";
import { FIELD, Loaded, useLoad, FormDialog } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { AdminOnly } from "./AdminOnly.tsx";
import { GuestLinksSection } from "./GuestLinks.tsx";
import { ScopeSheet } from "./ScopeSheet.tsx";
import { dateTime } from "../../lib/format.ts";
import { EXPIRY_PRESETS, expiryAfter, grantsNothing, isScopedRole } from "../../lib/scope.ts";

const ROLE_HINT: Record<Role, string> = {
  owner: "Everything, including admins and ownership.",
  admin: "Settings, integrations, users (not the owner or other admins).",
  member: "Sees and controls the home; locks, alarm and garage doors only when granted.",
  restricted: "Only the rooms and devices you choose for them; never locks or cameras.",
  guest: "Like restricted, until an end date. For visitors, a guest link is easier.",
};

const EXPIRY_OPTIONS = EXPIRY_PRESETS.map((p) => ({ value: p.value, label: p.label }));
const hoursOf = (v: string): number => EXPIRY_PRESETS.find((p) => p.value === v)?.hours ?? 168;

const roleOf = (u: User): Role => u.role ?? (u.is_admin ? "admin" : "member");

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
    toast.info(`Choose what ${u.name || u.username} can use`, { description: "Until then they see nothing." });
    openScope(u, true);
  };

  const create = async () => {
    if (!username().trim() || password().length < 8)
      return toast.danger(
        "Username and a password of at least 8 characters are required",
      );
    const u = await attempt(
      () =>
        api.createUser({
          username: username().trim(),
          name: name().trim() || username().trim(),
          password: password(),
          role: newRole() as Role,
          expires_at: newRole() === "guest" ? expiryAfter(hoursOf(newExpiry()), Date.now()) : undefined,
        }),
      "Could not create user",
      "User created",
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
        return toast.danger("The new password needs at least 8 characters");
      body.password = editPassword();
    }
    if (!Object.keys(body).length) {
      editOpen.set(false);
      return;
    }
    const updated = await attempt(
      () => api.updateUser(u.id, body),
      "Could not update user",
      body.password ? "User updated, password reset" : "User updated",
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
      title: `Turn off two-factor for ${u.name || u.username}?`,
      body: "For a lost phone with no recovery codes left. They can sign in with only their password until they turn it on again.",
      confirmLabel: "Turn off",
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.resetUserMfa(u.id),
      "Could not turn off two-factor",
      "Two-factor sign-in turned off",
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
      title: `Make ${u.name || u.username} the owner?`,
      body: "They get full control, including over you: you become an admin. Only they can give ownership back.",
      confirmLabel: "Transfer ownership",
    });
    if (!yes) return;
    const updated = await attempt(
      () => api.transferOwnership(u.id),
      "Could not transfer ownership",
      "Ownership transferred",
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
      title: `Delete ${u.name || u.username}?`,
      body: "Their sessions and tokens stop working.",
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteUser(u.id),
      "Could not delete user",
      "User deleted",
    );
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== u.id));
  };

  if (!untrack(isAdmin)) return <AdminOnly />;

  return (
    <div>
      <div class="mb-4 flex items-center justify-between gap-2">
        <p class="text-sm text-muted">People who can sign in to this hub.</p>
        <Button variant="primary" size="sm" onPress={() => open.set(true)}>
          <Icon icon={Plus} size={14} />
          Add user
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
                        <span class="ml-1 text-xs font-normal text-muted">
                          (you)
                        </span>
                      )}
                    </p>
                    <p class="truncate text-xs text-muted">
                      @{u().username}
                      {u().expires_at ? ` · until ${dateTime(u().expires_at)}` : ""}
                    </p>
                  </div>
                  {u().mfa && (
                    <Tip label="Two-factor sign-in on">
                      <Icon
                        icon={ShieldCheck}
                        size={16}
                        class="text-success"
                        title="Two-factor sign-in on"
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
                      Sees nothing
                    </Chip>
                  )}
                  {!isAdminRole(roleOf(u())) && (
                    <Tip label="What they can use">
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        aria-label={`Access for ${u().username}`}
                        isDisabled={!canManage(u())}
                        onPress={() => openScope(u())}
                      >
                        <Icon icon={KeyRound} size={14} />
                      </Button>
                    </Tip>
                  )}
                  <Tip label="Edit user">
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={`Edit ${u().username}`}
                      isDisabled={!canManage(u())}
                      onPress={() => startEdit(u())}
                    >
                      <Icon icon={Pencil} size={14} />
                    </Button>
                  </Tip>
                  <Tip label="Delete user">
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={`Delete ${u().username}`}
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
      <div class="mt-6">
        <GuestLinksSection onChanged={() => void loader.reload()} />
      </div>
      <FormDialog open={editOpen} title={`Edit @${editing()?.username ?? ""}`} size="sm" pending={editSaving()} onSave={saveEdit}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void saveEdit();
          }}
        >
          <TextField
            variant={FIELD}
            label="Display name"
            value={editName}
            autoComplete="off"
          />
          {editing() && roleOf(editing()!) === "owner" ? (
            <p class="text-sm text-muted">
              Owner. {ROLE_HINT.owner}
            </p>
          ) : editing()?.id === user()?.id ? (
            <p class="text-sm text-muted">
              {ROLE_LABEL[roleOf(editing()!)]}. Someone else changes your role.
            </p>
          ) : (
            <Pick
              label="Role"
              items={assignable()}
              value={editRole}
              description={ROLE_HINT[editRole() as Role]}
            />
          )}
          {editRole() === "guest" && editing() && roleOf(editing()!) !== "guest" && (
            <Pick label="Guest until" items={EXPIRY_OPTIONS} value={editExpiry} />
          )}
          {isOwner() &&
            editing() &&
            roleOf(editing()!) === "admin" &&
            editRole() === "admin" && (
              <div class="flex items-center justify-between gap-3 rounded-xl bg-default px-3 py-2">
                <p class="text-sm">Hand the hub over to this admin</p>
                <Button size="sm" variant="secondary" onPress={transfer}>
                  <Icon icon={Crown} size={14} />
                  Make owner
                </Button>
              </div>
            )}
          <TextField
            variant={FIELD}
            label="New password"
            type="password"
            value={editPassword}
            autoComplete="new-password"
            placeholder="Leave empty to keep the current one"
            description="At least 8 characters. Changing it signs this user out on every other device and revokes their long-lived tokens."
          />
          {editing()?.mfa && (
            <div class="flex items-center justify-between gap-3 rounded-xl bg-default px-3 py-2">
              <p class="text-sm">Two-factor sign-in is on</p>
              <Button size="sm" variant="danger-soft" onPress={resetMfa}>
                <Icon icon={ShieldOff} size={14} />
                Turn off
              </Button>
            </div>
          )}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
      <FormDialog open={open} title="New user" size="sm" saveLabel="Create" pending={saving()} onSave={create}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <TextField
            variant={FIELD}
            label="Display name"
            value={name}
            autoComplete="off"
          />
          <TextField
            variant={FIELD}
            label="Username"
            value={username}
            isRequired
            autoComplete="off"
          />
          <TextField
            variant={FIELD}
            label="Password"
            type="password"
            value={password}
            isRequired
            autoComplete="new-password"
            description="At least 8 characters."
          />
          <Pick
            label="Role"
            items={assignable()}
            value={newRole}
            description={ROLE_HINT[newRole() as Role]}
          />
          {newRole() === "guest" && <Pick label="Guest until" items={EXPIRY_OPTIONS} value={newExpiry} />}
          {isScopedRole(newRole() as Role) && <p class="text-xs text-muted">Next, you choose the rooms and devices they can use.</p>}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}

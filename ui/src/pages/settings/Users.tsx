// Settings › Users: who can sign in, admin flag, password and two-factor reset.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Avatar } from "@rivetjs/ui/avatar";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Pencil, Plus, ShieldCheck, ShieldOff, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { attempt, isAdmin, user } from "../../api/store.ts";
import type { User } from "../../api/types.ts";
import { FIELD, Loaded, useLoad, FormDialog } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { AdminOnly } from "./AdminOnly.tsx";

export function UsersSection() {
  const loader = useLoad(async (): Promise<User[]> => (untrack(isAdmin) ? api.users() : []));
  const list = loader.data;
  const open = signal(false);
  const username = signal("");
  const name = signal("");
  const password = signal("");
  const admin = signal(false);
  const saving = signal(false);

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
          is_admin: admin(),
        }),
      "Could not create user",
      "User created",
      saving,
    );
    if (!u) return;
    list.update((l) => [...(l ?? []), u]);
    open.set(false);
    username.set("");
    name.set("");
    password.set("");
    admin.set(false);
  };

  // Edit dialog (rename, admin flag, password reset)
  const editOpen = signal(false);
  const editing = signal<User | null>(null);
  const editName = signal("");
  const editAdmin = signal(false);
  const editPassword = signal("");
  const editSaving = signal(false);

  const startEdit = (u: User) => {
    editing.set(u);
    editName.set(u.name);
    editAdmin.set(u.is_admin);
    editPassword.set("");
    editOpen.set(true);
  };

  const saveEdit = async () => {
    const u = editing();
    if (!u) return;
    const body: { name?: string; is_admin?: boolean; password?: string } = {};
    if (editName().trim() && editName().trim() !== u.name)
      body.name = editName().trim();
    if (editAdmin() !== u.is_admin) body.is_admin = editAdmin();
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
                    <p class="truncate text-xs text-muted">@{u().username}</p>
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
                  {u().is_admin && (
                    <Chip size="sm" variant="soft" color="accent">
                      Admin
                    </Chip>
                  )}
                  <Tip label="Edit user">
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label={`Edit ${u().username}`}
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
                      isDisabled={u().id === user()?.id}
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
          <Switch isSelected={editAdmin} label="Administrator" />
          {editing()?.id === user()?.id &&
            editing()?.is_admin &&
            !editAdmin() && (
              <p class="-mt-2 text-xs text-warning">
                You will lose access to admin settings. The hub refuses this
                if you are the last admin.
              </p>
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
          <Switch isSelected={admin} label="Administrator" />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}

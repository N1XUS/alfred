// Settings › Users › Access: what one person may see and control (design user-roles §10). Rooms by floor, extra
// devices, view-only and never lists, sensitive grants in plain words (members only), a live summary computed here and
// a "view as" preview the hub evaluates (read-only: no token, no impersonation).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Drawer } from "@rivetjs/ui/drawer";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { Clock, Eye, EyeOff, Plus, RefreshCw } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { areas, attempt, entityAreaId, entityName, ROLE_LABEL } from "../../api/store.ts";
import type { Role, Scope, TempGrant, TempKind, User, ViewAs } from "../../api/types.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { EntityField } from "../../components/EntityField.tsx";
import { FIELD, Loading } from "../../components/common.tsx";
import { Pick } from "../../components/Pick.tsx";
import { activeGrants, grantText, presetsFor, remainingText } from "../../lib/access.ts";
import { dateTime, now } from "../../lib/format.ts";
import { domainPatterns, isAdminRole, isScopedRole, normalizeScope, SENSITIVE_GRANTS, summarizeScope, summaryText, type ScopeEntity } from "../../lib/scope.ts";

const roleOf = (u: User): Role => u.role ?? (u.is_admin ? "admin" : "member");

/** Every entity the hub knows, with its effective area and cover class (for the live summary). */
export function homeEntities(): ScopeEntity[] {
  return entityIds().map((id) => ({ entity_id: id, area_id: entityAreaId(id), device_class: (entity(id)()?.attributes.device_class as string | undefined) ?? null }));
}

/** Rooms grouped by floor (rooms without a floor last). */
function floorsOf(): { floor: string; rooms: { id: string; name: string }[] }[] {
  const by = new Map<string, { id: string; name: string }[]>();
  for (const a of [...areas()].sort((x, y) => x.name.localeCompare(y.name))) {
    const f = a.floor == null || a.floor === "" ? "" : String(a.floor);
    by.set(f, [...(by.get(f) ?? []), { id: a.id, name: a.name }]);
  }
  return [...by.entries()].sort(([a], [b]) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b))).map(([floor, rooms]) => ({ floor, rooms }));
}

const toggle = (list: string[] | undefined, v: string, on: boolean): string[] => {
  const l = (list ?? []).filter((x) => x !== v);
  return on ? [...l, v] : l;
};

/**
 * The scope fields for `role` editing `draft` (two-way). Shared by the access sheet and the guest-link dialog.
 * `compact`: rooms and extra devices only (no deny / view-only lists).
 */
export function ScopeFields(props: { role: () => Role; draft: Signal<Scope>; compact?: boolean }) {
  const s = () => props.draft();
  const set = (patch: Partial<Scope>) => props.draft.update((d) => ({ ...d, ...patch }));
  const options = computed(() => {
    const ids = entityIds();
    return [...domainPatterns(ids).map((p) => ({ id: p, label: `Every ${p.slice(0, -2).replace(/_/g, " ")}` })), ...ids.map((id) => ({ id, label: entityName(id) }))];
  });
  const listField = (key: "entities" | "deny" | "view_only", empty: string) => (
    <EntityField
      multiple
      variant="chips"
      options={() => options()}
      strict
      value={() => s()[key] ?? []}
      onChange={(v) => set({ [key]: Array.isArray(v) ? v : v ? [v] : [] })}
      emptyText={empty}
      placeholder="Device, or every light / lock …"
    />
  );
  const member = () => props.role() === "member";
  return (
    <div class="flex flex-col gap-6">
      {member() && (
        <Switch
          isSelected={() => !!s().all}
          onChange={(v: boolean) => set({ all: v })}
          label="Everything in the home"
        />
      )}
      {!s().all && (
        <section class="flex flex-col gap-3">
          <div>
            <h3 class="text-sm font-medium">Rooms</h3>
            <p class="text-xs text-muted">Everything in these rooms, including devices added later.</p>
          </div>
          {floorsOf().length === 0 ? (
            <p class="text-sm text-muted">No rooms yet. Add rooms under Settings › Areas, or pick devices below.</p>
          ) : (
            floorsOf().map((f) => (
              <div class="flex flex-col gap-1.5">
                {floorsOf().length > 1 && (
                  <div class="flex items-center justify-between gap-2">
                    <span class="text-xs font-medium uppercase tracking-wide text-muted">{f.floor || "No floor"}</span>
                    {f.floor && (
                      <Button
                        size="sm"
                        variant="ghost"
                        onPress={() => {
                          const on = !(s().floors ?? []).includes(f.floor);
                          set({ floors: toggle(s().floors, f.floor, on) });
                        }}
                      >
                        {(s().floors ?? []).includes(f.floor) ? "Whole floor: on" : "Whole floor"}
                      </Button>
                    )}
                  </div>
                )}
                <div class="flex flex-wrap gap-1.5">
                  {f.rooms.map((r) => (
                    <ToggleButton
                      size="sm"
                      isSelected={(s().areas ?? []).includes(r.id) || (!!f.floor && (s().floors ?? []).includes(f.floor))}
                      isDisabled={!!f.floor && (s().floors ?? []).includes(f.floor)}
                      onChange={(on: boolean) => set({ areas: toggle(s().areas, r.id, on) })}
                    >
                      {r.name}
                    </ToggleButton>
                  ))}
                </div>
              </div>
            ))
          )}
        </section>
      )}
      {!s().all && (
        <section class="flex flex-col gap-2">
          <div>
            <h3 class="text-sm font-medium">Also these devices</h3>
            <p class="text-xs text-muted">Outside the rooms above. "Every light" covers all lights.</p>
          </div>
          {listField("entities", "None")}
        </section>
      )}
      {!props.compact && (
        <section class="flex flex-col gap-2">
          <div>
            <h3 class="text-sm font-medium">See, but not control</h3>
            <p class="text-xs text-muted">Shown with their state; switching them is refused.</p>
          </div>
          {listField("view_only", "None")}
        </section>
      )}
      {!props.compact && (
        <section class="flex flex-col gap-2">
          <div>
            <h3 class="text-sm font-medium">Never</h3>
            <p class="text-xs text-muted">Hidden and off limits, even inside the rooms above.</p>
          </div>
          {listField("deny", "None")}
        </section>
      )}
      <section class="flex flex-col gap-2">
        <div>
          <h3 class="text-sm font-medium">Locks, alarm, cameras and presence</h3>
          <p class="text-xs text-muted">
            {member()
              ? "Within what they can see. Off: they can see these devices but not use them (cameras and presence stay hidden)."
              : `${ROLE_LABEL[props.role()]} users never unlock doors, disarm the alarm, open the garage or see cameras and who is home.`}
          </p>
        </div>
        {member() && (
          <div class="flex flex-col gap-2">
            {SENSITIVE_GRANTS.map((g) => (
              <Switch
                size="sm"
                isSelected={() => (s().sensitive ?? []).includes(g.domain)}
                onChange={(v: boolean) => set({ sensitive: toggle(s().sensitive, g.domain, v) })}
                label={g.label}
              />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

/** One line on what the draft grants (computed here, live while editing). */
export function ScopeSummaryLine(props: { role: () => Role; scope: () => Scope }) {
  const summary = computed(() => summarizeScope(props.role(), normalizeScope(props.role(), props.scope()), homeEntities(), areas()));
  return (
    <p class={["rounded-xl px-3 py-2 text-sm", summary().visible ? "bg-default" : "bg-warning-soft text-warning-soft-foreground"]} role="status" aria-live="polite">
      {summaryText(summary(), (id) => entityName(id))}
    </p>
  );
}

/** The hub's evaluation of a user's saved scope ("view as"), grouped by room. */
function ViewAsPanel(props: { user: User; version: () => number }) {
  const data = signal<ViewAs | null>(null);
  const error = signal("");
  const load = async () => {
    error.set("");
    try {
      data.set(await api.viewAs(props.user.id));
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    props.version();
    void untrack(load);
  });
  const groups = computed(() => {
    const v = data();
    if (!v) return [];
    const names = new Map(v.areas.map((a) => [a.id, a.name]));
    const by = new Map<string, ViewAs["entities"]>();
    for (const e of v.entities) {
      const k = e.area_id && names.has(e.area_id) ? names.get(e.area_id)! : "No room";
      by.set(k, [...(by.get(k) ?? []), e]);
    }
    return [...by.entries()].sort(([a], [b]) => (a === "No room" ? 1 : b === "No room" ? -1 : a.localeCompare(b)));
  });
  return (
    <section class="flex flex-col gap-3 rounded-2xl border border-separator p-3">
      <div class="flex items-center justify-between gap-2">
        <div>
          <h3 class="text-sm font-medium">Viewing as {props.user.name || props.user.username}</h3>
          <p class="text-xs text-muted">The saved settings, as the hub applies them. Read only.</p>
        </div>
        <Button size="sm" variant="ghost" isIconOnly aria-label="Refresh preview" onPress={() => void load()}>
          <Icon icon={RefreshCw} size={14} />
        </Button>
      </div>
      {() =>
        error() ? (
          <p class="text-sm text-danger">{error()}</p>
        ) : !data() ? (
          <Loading />
        ) : (
          <>
            <p class="text-sm">
              Sees {data()!.counts.visible} of {data()!.counts.total} devices, can use {data()!.counts.controllable}, can unlock / open {data()!.counts.sensitive}.
            </p>
            {groups().length === 0 ? (
              <p class="text-sm text-muted">Nothing is visible.</p>
            ) : (
              groups().map(([room, list]) => (
                <div class="flex flex-col gap-1">
                  <span class="text-xs font-medium uppercase tracking-wide text-muted">{room}</span>
                  <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
                    {list.map((e) => (
                      <li class="flex items-center gap-2 px-3 py-1.5 text-sm">
                        <span class="min-w-0 flex-1 truncate">{e.name}</span>
                        {e.sensitive_control ? (
                          <Chip size="sm" variant="soft" color="warning">Can unlock / open</Chip>
                        ) : e.control ? (
                          <Chip size="sm" variant="soft" color="success">Can use</Chip>
                        ) : (
                          <Chip size="sm" variant="soft">View only</Chip>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              ))
            )}
          </>
        )
      }
    </section>
  );
}

const SENSITIVE_DOMAINS = ["lock", "alarm_control_panel", "cover", "valve", "camera", "siren"];

const KIND_ITEMS: { value: TempKind; label: string }[] = [
  { value: "area", label: "A room" },
  { value: "entity", label: "A device" },
  { value: "sensitive", label: "Unlock / open a device" },
];

/**
 * Temporary access for one user (members, restricted users, guests): extra rooms / devices, or unlocking one door,
 * that end on their own. Saved at once (not with the sheet's Save); the hub logs each grant and its end.
 */
function TemporaryAccess(props: { user: User; onSaved: (u: User) => void }) {
  const kind = signal<string>("entity");
  const value = signal("");
  const length = signal("2");
  const note = signal("");
  const busy = signal(false);
  const scoped = () => isScopedRole(roleOf(props.user));
  const grants = computed(() => activeGrants(props.user.scope?.temporary, now()));
  const areaName = (id: string) => areas().find((a) => a.id === id)?.name ?? id;
  const presets = () => presetsFor(kind() as TempKind, scoped());
  // Keep the length valid for the kind (unlock for restricted / guests: at most a day).
  clientEffect(() => {
    const ok = presets().some((p) => p.value === length());
    if (!ok) untrack(() => length.set("2"));
  });
  const add = async () => {
    if (!value()) return;
    const body = { kind: kind() as TempKind, value: value(), hours: Number(length()), note: note().trim() || undefined };
    const r = await attempt(() => api.addGrant(props.user.id, body), "Could not give access", "Temporary access given", busy);
    if (!r) return;
    props.onSaved(r.user);
    value.set("");
    note.set("");
  };
  const remove = async (g: TempGrant) => {
    const r = await attempt(() => api.removeGrant(props.user.id, g.id), "Could not end access", "Access ended", busy);
    if (r) props.onSaved(r.user);
  };
  return (
    <section class="flex flex-col gap-3 rounded-2xl border border-separator p-3">
      <div class="flex items-center gap-2">
        <Icon icon={Clock} size={16} class="text-muted" />
        <div>
          <h3 class="text-sm font-medium">Temporary access</h3>
          <p class="text-xs text-muted">Ends on its own. Applies at once, without Save.</p>
        </div>
      </div>
      {grants().length > 0 && (
        <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
          <For each={grants()} by={(g) => g.id}>
            {(g) => (
              <li class="flex items-center gap-2 px-3 py-2 text-sm">
                <div class="min-w-0 flex-1">
                  <p class="truncate">{grantText(g(), areaName, (id) => entityName(id))}</p>
                  <p class="text-xs text-muted">
                    {remainingText(g().expires_at, now())} · until {dateTime(g().expires_at)}
                    {g().note ? ` · ${g().note}` : ""}
                  </p>
                </div>
                <Button size="sm" variant="ghost" isDisabled={busy()} onPress={() => void remove(g())}>
                  End now
                </Button>
              </li>
            )}
          </For>
        </ul>
      )}
      <div class="grid gap-2 sm:grid-cols-2">
        <Pick label="Give" items={KIND_ITEMS} value={kind} onChange={() => value.set("")} />
        <Pick label="For" items={presets().map((p) => ({ value: p.value, label: p.label }))} value={length} />
      </div>
      {kind() === "area" ? (
        <Pick label="Room" items={[{ value: "", label: "Choose a room" }, ...areas().map((a) => ({ value: a.id, label: a.name }))]} value={value} />
      ) : (
        <EntityField
          domains={kind() === "sensitive" ? SENSITIVE_DOMAINS : undefined}
          value={() => value()}
          onChange={(v) => value.set(Array.isArray(v) ? (v[0] ?? "") : (v ?? ""))}
          placeholder={kind() === "sensitive" ? "Front door, garage…" : "Device"}
        />
      )}
      <TextField variant={FIELD} label="Note (optional)" value={note} placeholder="Plumber, Tuesday" maxLength={120} />
      <Button variant="secondary" size="sm" class="self-start" isPending={busy()} isDisabled={!value()} onPress={() => void add()}>
        <Icon icon={Plus} size={14} />
        Give access
      </Button>
    </section>
  );
}

/** The access sheet for one user. `prompt`: opened right after the role became restricted / guest. */
export function ScopeSheet(props: { open: Signal<boolean>; user: () => User | null; prompt?: () => boolean; onSaved: (u: User) => void }) {
  const draft = signal<Scope>({});
  const saving = signal(false);
  const preview = signal(false);
  const version = signal(0);
  const role = (): Role => {
    const u = props.user();
    return u ? roleOf(u) : "member";
  };
  // A fresh draft each time the sheet opens for someone.
  clientEffect(() => {
    if (!props.open()) return;
    const u = props.user();
    untrack(() => {
      draft.set({ ...(u?.scope ?? {}) });
      preview.set(false);
    });
  });
  const save = async () => {
    const u = props.user();
    if (!u) return;
    const scope = normalizeScope(role(), draft());
    const updated = await attempt(() => api.updateUser(u.id, { scope }), "Could not save access", "Access saved", saving);
    if (!updated) return;
    props.onSaved(updated);
    version.update((n) => n + 1);
    if (!preview()) props.open.set(false);
  };
  return (
    <Drawer.Content isOpen={props.open} placement="right" class="w-full sm:max-w-lg">
      <Drawer.Header>
        <Drawer.Heading>What {props.user()?.name || props.user()?.username} can use</Drawer.Heading>
        <p class="text-xs text-muted">{ROLE_LABEL[role()]}</p>
      </Drawer.Header>
      <Drawer.Body class="flex flex-col gap-5 pb-6">
        {props.prompt?.() && isScopedRole(role()) && (
          <Alert status="warning">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>
                {ROLE_LABEL[role()]} users see nothing until you choose rooms or devices for them.
              </Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        <ScopeSummaryLine role={role} scope={() => draft()} />
        <ScopeFields role={role} draft={draft} />
        {props.user() && !isAdminRole(role()) && (
          <TemporaryAccess
            user={props.user()!}
            onSaved={(u) => {
              props.onSaved(u);
              version.update((n) => n + 1);
            }}
          />
        )}
        <Button variant="secondary" size="sm" class="self-start" onPress={() => preview.update((p) => !p)}>
          <Icon icon={preview() ? EyeOff : Eye} size={14} />
          {preview() ? "Hide preview" : `View as ${props.user()?.name || props.user()?.username || "them"}`}
        </Button>
        {preview() && props.user() && <ViewAsPanel user={props.user()!} version={() => version()} />}
      </Drawer.Body>
      <Drawer.Footer>
        <Button slot="close" variant="secondary">
          Close
        </Button>
        <Button variant="primary" isPending={saving()} onPress={() => void save()}>
          Save
        </Button>
      </Drawer.Footer>
    </Drawer.Content>
  );
}

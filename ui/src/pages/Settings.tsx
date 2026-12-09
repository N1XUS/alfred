// Settings: general config, areas, users, access tokens, AI provider, remote access (pairing QR), system.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../components/Tip.tsx";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Avatar } from "@rivetjs/ui/avatar";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { ComboBox } from "@rivetjs/ui/combo-box";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Modal } from "@rivetjs/ui/modal";
import { QRCode } from "@rivetjs/ui/qr-code";
import { Segment } from "@rivetjs/ui/segment";
import { Status } from "@rivetjs/ui/status";
import { Switch } from "@rivetjs/ui/switch";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import {
  ChevronLeft,
  ChevronRight,
  Copy,
  Download,
  FileInput,
  Globe,
  House,
  KeyRound,
  LogOut,
  MapPinned,
  Mic,
  Pencil,
  Plus,
  Power,
  RefreshCw,
  Save,
  Server,
  ShieldCheck,
  ShieldOff,
  Smartphone,
  Sparkles,
  Trash2,
  Users,
} from "lucide";
import type { IconData } from "../lib/icons.ts";
import { api, downloadBackup, errorMessage } from "../api/client.ts";
import {
  areas,
  attempt,
  config,
  displayName,
  isAdmin,
  refreshAreas,
  user,
} from "../api/store.ts";
import type {
  AiConfig,
  AiModel,
  AiProvider,
  Area,
  RemoteStatus,
  SafeMode,
  SystemInfo,
  TokenInfo,
  User,
} from "../api/types.ts";
import {
  Empty,
  lazyOptions,
  LoadError,
  Loading,
  PageHeader,
  Panel,
  FIELD,
} from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { confirm } from "../components/confirm.tsx";
import { HttpsPanel } from "../components/HttpsPanel.tsx";
import { Pick } from "../components/Pick.tsx";
import { UpdatePanel } from "../components/UpdatePanel.tsx";
import { BackupsPanel } from "../components/BackupsPanel.tsx";
import { RepairsPanel } from "../components/RepairsPanel.tsx";
import { SecuritySection } from "../components/SecuritySection.tsx";
import { LocateButton } from "../components/LocateButton.tsx";
import { TimeZonePicker } from "../components/TimeZonePicker.tsx";
import { areaIcon } from "../lib/icons.ts";
import {
  bytes,
  dateTime,
  duration,
  relativeTime,
  timeOnly,
} from "../lib/format.ts";
import { setTheme, theme } from "../lib/theme.ts";
import { navigate } from "../router.ts";

type SectionId =
  | "general"
  | "areas"
  | "users"
  | "tokens"
  | "security"
  | "ai"
  | "voice"
  | "remote"
  | "import"
  | "system";
const GROUPS: {
  label: string;
  items: { id: SectionId; label: string; hint: string; icon: IconData }[];
}[] = [
  {
    label: "Home",
    items: [
      {
        id: "general",
        label: "General",
        hint: "Name, location, units, theme",
        icon: House,
      },
      {
        id: "areas",
        label: "Areas",
        hint: "Rooms and floors",
        icon: MapPinned,
      },
    ],
  },
  {
    label: "People",
    items: [
      { id: "users", label: "Users", hint: "Who can sign in", icon: Users },
      {
        id: "tokens",
        label: "Account & tokens",
        hint: "Password, access tokens",
        icon: KeyRound,
      },
      {
        id: "security",
        label: "Security",
        hint: "Two-factor, failed sign-ins",
        icon: ShieldCheck,
      },
    ],
  },
  {
    label: "Assistant",
    items: [
      { id: "ai", label: "AI", hint: "Provider and model", icon: Sparkles },
      { id: "voice", label: "Voice", hint: "Speech in and out", icon: Mic },
    ],
  },
  {
    label: "System",
    items: [
      {
        id: "remote",
        label: "Remote access",
        hint: "Phones, HTTPS",
        icon: Globe,
      },
      {
        id: "import",
        label: "Import",
        hint: "From Home Assistant",
        icon: FileInput,
      },
      {
        id: "system",
        label: "System",
        hint: "Updates, backups, restart",
        icon: Server,
      },
    ],
  },
];
const SECTIONS = GROUPS.flatMap((g) => g.items);

const VoiceSection = lazyComponent(
  () => import("./Voice.tsx"),
  (m) => chunkLoaded(m).VoiceSection,
  lazyOptions(() => <Loading />, "voice settings"),
);

const ImportSection = lazyComponent(
  () => import("./ImportHa.tsx"),
  (m) => chunkLoaded(m).ImportSection,
  lazyOptions(() => <Loading />, "the import tool"),
);

export function Settings(props: { tab?: string }) {
  const valid = (k?: string): k is SectionId =>
    SECTIONS.some((t) => t.id === k);
  const tab = signal<SectionId>(
    untrack(() => (valid(props.tab) ? props.tab : "general")),
  );
  // On phones, /settings without a section shows the section list; picking one drills in.
  const picked = signal(untrack(() => valid(props.tab)));
  const current = computed(
    () => SECTIONS.find((t) => t.id === tab()) ?? SECTIONS[0],
  );
  // Keep the URL in step with the section without re-creating the page.
  clientEffect(() => {
    const target = picked() ? `#/settings/${tab()}` : "#/settings";
    if (location.hash !== target)
      history.replaceState(
        null,
        "",
        location.pathname + location.search + target,
      );
  });
  const pick = (id: SectionId) => {
    tab.set(id);
    picked.set(true);
    window.scrollTo({ top: 0 });
  };
  return (
    <div>
      <div class={{ "max-md:hidden": picked() }}>
        <PageHeader title="Settings" />
      </div>
      <div class="md:grid md:grid-cols-[13.5rem_minmax(0,1fr)] md:gap-8">
        <nav
          aria-label="Settings sections"
          class={[
            "md:sticky md:top-4 md:self-start",
            picked() && "max-md:hidden",
          ]}
        >
          {GROUPS.map((g) => (
            <div class="mb-5 md:mb-4">
              <p class="mb-1.5 px-3 text-xs font-medium uppercase tracking-wide text-muted">
                {g.label}
              </p>
              <ul class="overflow-hidden rounded-2xl bg-surface shadow-sm ring-1 ring-black/5 max-md:divide-y max-md:divide-separator md:rounded-none md:bg-transparent md:shadow-none md:ring-0 dark:ring-white/10">
                {g.items.map((t) => (
                  <li>
                    <button
                      type="button"
                      aria-current={
                        tab() === t.id && picked() ? "page" : undefined
                      }
                      class={[
                        "flex w-full items-center gap-3 px-3 py-3 text-left transition-colors md:rounded-xl md:py-2",
                        "hover:bg-default focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                        tab() === t.id &&
                          "md:bg-accent-soft md:text-accent md:font-medium",
                      ]}
                      onClick={() => pick(t.id)}
                    >
                      <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent md:size-auto md:bg-transparent md:text-current">
                        <Icon icon={t.icon} size={17} />
                      </span>
                      <span class="min-w-0 flex-1">
                        <span class="block truncate text-sm">{t.label}</span>
                        <span class="block truncate text-xs text-muted md:hidden">
                          {t.hint}
                        </span>
                      </span>
                      <Icon
                        icon={ChevronRight}
                        size={16}
                        class="text-muted md:hidden"
                      />
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
        <section class={["min-w-0", !picked() && "max-md:hidden"]}>
          <div class="mb-4 flex items-center gap-1 md:hidden">
            <Button
              variant="ghost"
              size="sm"
              class="-ml-2"
              onPress={() => picked.set(false)}
            >
              <Icon icon={ChevronLeft} size={18} />
              Settings
            </Button>
          </div>
          <h2 class="mb-5 text-3xl font-semibold tracking-[-0.035em] md:mb-4 md:text-2xl md:tracking-tight">
            {current().label}
          </h2>
          {() => {
            const t = tab();
            return untrack(() => {
              switch (t) {
                case "areas":
                  return <AreasSection />;
                case "users":
                  return <UsersSection />;
                case "tokens":
                  return <TokensSection />;
                case "security":
                  return <SecuritySection />;
                case "ai":
                  return <AiSection />;
                case "remote":
                  return <RemoteSection />;
                case "voice":
                  return <VoiceSection />;
                case "import":
                  return user()?.is_admin ? <ImportSection /> : <AdminOnly />;
                case "system":
                  return <SystemSection />;
                default:
                  return <GeneralSection />;
              }
            });
          }}
        </section>
      </div>
    </div>
  );
}

function AdminOnly() {
  return (
    <Alert status="warning" class="mb-4">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Title>Administrator only</Alert.Title>
        <Alert.Description>
          Ask an administrator to change these settings.
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

// ---------------- general ----------------

function GeneralSection() {
  const c = untrack(config);
  const name = signal(c?.location_name ?? "");
  const lat = signal(c ? String(c.latitude) : "");
  const lon = signal(c ? String(c.longitude) : "");
  const elevation = signal(c ? String(c.elevation) : "");
  const tz = signal(c?.time_zone ?? "UTC");
  const units = signal<string>(c?.unit_system ?? "metric");
  const saving = signal(false);
  const themeKey = signal<string | number | null>(untrack(theme));

  // The config may arrive after the page opens: fill the form once it does (never over the user's typing).
  let filled = !!c;
  clientEffect(() => {
    const cfg = config();
    if (!cfg || filled) return;
    filled = true;
    name.set(cfg.location_name ?? "");
    lat.set(String(cfg.latitude));
    lon.set(String(cfg.longitude));
    elevation.set(String(cfg.elevation));
    tz.set(cfg.time_zone ?? "UTC");
    units.set(cfg.unit_system ?? "metric");
  });

  clientEffect(() => {
    const k = themeKey();
    if (k) setTheme(String(k) as "system" | "light" | "dark");
  });

  const save = async () => {
    // Saving before the config loaded would reset the home to the empty form.
    if (!config()) return;
    const la = Number(lat());
    const lo = Number(lon());
    if (!lat().trim() || !lon().trim()) {
      toast.danger("Enter the latitude and longitude");
      return;
    }
    if (
      !Number.isFinite(la) ||
      la < -90 ||
      la > 90 ||
      !Number.isFinite(lo) ||
      lo < -180 ||
      lo > 180
    ) {
      toast.danger("Latitude / longitude are out of range");
      return;
    }
    saving.set(true);
    const next = await attempt(
      () =>
        api.patchConfig({
          location_name: name().trim(),
          latitude: la,
          longitude: lo,
          elevation: Number(elevation()) || 0,
          time_zone: tz(),
          unit_system: units() as "metric" | "imperial",
        }),
      "Could not save settings",
      "Settings saved",
    );
    if (next) config.set(next);
    saving.set(false);
  };

  return (
    <div class="grid gap-5 lg:grid-cols-[2fr_1fr]">
      <Panel>
        <h2 class="mb-4 font-semibold">Home</h2>
        {!isAdmin() && <AdminOnly />}
        <div class="grid gap-4 sm:grid-cols-2">
          <div class="sm:col-span-2">
            <TextField
              variant={FIELD}
              label="Name"
              value={name}
              placeholder="Home"
            />
          </div>
          <TextField
            variant={FIELD}
            label="Latitude"
            value={lat}
            inputMode="decimal"
          />
          <TextField
            variant={FIELD}
            label="Longitude"
            value={lon}
            inputMode="decimal"
          />
          <TextField
            variant={FIELD}
            label="Elevation (m)"
            value={elevation}
            inputMode="numeric"
          />
          <div class="flex items-end">
            <LocateButton lat={lat} lon={lon} />
          </div>
          <TimeZonePicker value={tz} />
          <Pick
            label="Units"
            items={[
              { value: "metric", label: "Metric (°C, km)" },
              { value: "imperial", label: "Imperial (°F, mi)" },
            ]}
            value={units}
          />
        </div>
        <div class="mt-5 flex items-center gap-3">
          <Button
            variant="primary"
            isPending={saving()}
            isDisabled={!isAdmin() || !config()}
            onPress={save}
          >
            <Icon icon={Save} size={16} />
            Save
          </Button>
          {() =>
            config() ? null : (
              <span class="text-xs text-muted">
                Waiting for the hub's settings…
              </span>
            )
          }
        </div>
      </Panel>
      <div class="flex flex-col gap-5">
        <Panel>
          <h2 class="mb-1 font-semibold">Appearance</h2>
          <p class="mb-3 text-sm text-muted">Stored on this device.</p>
          <Segment aria-label="Theme" selectedKey={themeKey}>
            <Segment.Item id="system">System</Segment.Item>
            <Segment.Item id="light">Light</Segment.Item>
            <Segment.Item id="dark">Dark</Segment.Item>
          </Segment>
        </Panel>
        <Panel>
          <h2 class="mb-3 font-semibold">Your account</h2>
          <div class="flex items-center gap-3">
            <Avatar size="md">
              <Avatar.Fallback>
                {(displayName() || "?").slice(0, 2).toUpperCase()}
              </Avatar.Fallback>
            </Avatar>
            <div class="min-w-0">
              <p class="truncate font-medium">
                {displayName() || user()?.username}
              </p>
              <p class="truncate text-xs text-muted">
                @{user()?.username}
                {user()?.is_admin ? " · Administrator" : ""}
              </p>
            </div>
          </div>
        </Panel>
      </div>
    </div>
  );
}

// ---------------- areas ----------------

function AreasSection() {
  const open = signal(false);
  const editing = signal<Area | null>(null);
  const name = signal("");
  const icon = signal("");
  const floor = signal("");
  const saving = signal(false);

  clientEffect(() => {
    void refreshAreas().catch(() => {});
  });

  const sorted = computed(() =>
    [...areas()].sort(
      (a, b) =>
        String(a.floor ?? "").localeCompare(String(b.floor ?? ""), undefined, {
          numeric: true,
        }) || a.name.localeCompare(b.name),
    ),
  );

  const edit = (a: Area | null) => {
    editing.set(a);
    name.set(a?.name ?? "");
    icon.set(a?.icon ?? "");
    floor.set(
      a?.floor !== null && a?.floor !== undefined ? String(a.floor) : "",
    );
    open.set(true);
  };

  const save = async () => {
    if (!name().trim()) return toast.danger("An area needs a name");
    saving.set(true);
    const body = {
      name: name().trim(),
      icon: icon().trim() || null,
      floor: floor().trim() || null,
    };
    const a = editing();
    const ok = await attempt(
      () => (a ? api.updateArea(a.id, body) : api.createArea(body)),
      "Could not save area",
      a ? "Area updated" : "Area created",
    );
    saving.set(false);
    if (!ok) return;
    open.set(false);
    await refreshAreas().catch(() => {});
  };

  const remove = async (a: Area) => {
    const yes = await confirm({
      title: `Delete area “${a.name}”?`,
      body: "Devices and entities in it become unassigned.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteArea(a.id),
      "Could not delete area",
      "Area deleted",
    );
    if (ok) await refreshAreas().catch(() => {});
  };

  return (
    <div>
      <div class="mb-4 flex items-center justify-between gap-2">
        <p class="text-sm text-muted">
          Areas group devices on the overview and let you target a whole room.
        </p>
        {isAdmin() && (
          <Button variant="primary" size="sm" onPress={() => edit(null)}>
            <Icon icon={Plus} size={14} />
            Add area
          </Button>
        )}
      </div>
      {() =>
        !areas().length ? (
          <Empty
            icon={areaIcon("room")}
            title="No areas"
            description="Add rooms like Kitchen or Bedroom, then assign devices to them."
          />
        ) : (
          <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            <For each={sorted()} by={(a) => a.id}>
              {(a) => (
                <div class="flex items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
                  <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
                    <Icon icon={areaIcon(a().icon, a().name)} size={20} />
                  </div>
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium">{a().name}</p>
                    <p class="truncate text-xs text-muted">
                      {a().floor !== null &&
                      a().floor !== undefined &&
                      a().floor !== ""
                        ? `Floor ${a().floor}`
                        : a().id}
                    </p>
                  </div>
                  {isAdmin() && (
                    <>
                      <Tip label="Edit area">
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={`Edit ${a().name}`}
                          onPress={() => edit(a())}
                        >
                          <Icon icon={Pencil} size={14} />
                        </Button>
                      </Tip>
                      <Tip label="Delete area">
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={`Delete ${a().name}`}
                          onPress={() => remove(a())}
                        >
                          <Icon icon={Trash2} size={14} />
                        </Button>
                      </Tip>
                    </>
                  )}
                </div>
              )}
            </For>
          </div>
        )
      }
      <Modal.Content isOpen={open} size="sm">
        <Modal.Header>
          <Modal.Heading>{editing() ? "Edit area" : "New area"}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <form
            class="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <TextField
              variant={FIELD}
              label="Name"
              value={name}
              isRequired
              placeholder="Kitchen"
            />
            <TextField
              variant={FIELD}
              label="Icon (optional)"
              value={icon}
              placeholder="cooking-pot"
              description="A lucide icon name."
            />
            <TextField
              variant={FIELD}
              label="Floor (optional)"
              value={floor}
              placeholder="0"
            />
            <button type="submit" class="hidden" />
          </form>
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={saving()} onPress={save}>
            Save
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

// ---------------- users ----------------

function UsersSection() {
  const list = signal<User[] | null>(null);
  const error = signal("");
  const open = signal(false);
  const username = signal("");
  const name = signal("");
  const password = signal("");
  const admin = signal(false);
  const saving = signal(false);

  const load = async () => {
    error.set("");
    try {
      list.set(await api.users());
    } catch (err) {
      error.set(errorMessage(err));
      list.set([]);
    }
  };
  clientEffect(() => {
    if (untrack(isAdmin)) void load();
    else list.set([]);
  });

  const create = async () => {
    if (!username().trim() || password().length < 8)
      return toast.danger(
        "Username and a password of at least 8 characters are required",
      );
    saving.set(true);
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
    );
    saving.set(false);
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
    editSaving.set(true);
    const updated = await attempt(
      () => api.updateUser(u.id, body),
      "Could not update user",
      body.password ? "User updated, password reset" : "User updated",
    );
    editSaving.set(false);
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
      danger: true,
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
      confirmLabel: "Delete",
      danger: true,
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
      {() =>
        list() === null ? (
          <Loading />
        ) : error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={list()!} by={(u) => u.id}>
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
        )
      }
      <Modal.Content isOpen={editOpen} size="sm">
        <Modal.Header>
          <Modal.Heading>Edit @{editing()?.username ?? ""}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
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
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={editSaving()} onPress={saveEdit}>
            Save
          </Button>
        </Modal.Footer>
      </Modal.Content>
      <Modal.Content isOpen={open} size="sm">
        <Modal.Header>
          <Modal.Heading>New user</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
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
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={saving()} onPress={create}>
            Create
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

// ---------------- tokens ----------------

function TokensSection() {
  const list = signal<TokenInfo[] | null>(null);
  const error = signal("");
  const newName = signal("");
  const creating = signal(false);
  const created = signal<{ name: string; token: string } | null>(null);
  const createdOpen = signal(false);

  const load = async () => {
    error.set("");
    try {
      list.set(await api.tokens());
    } catch (err) {
      error.set(errorMessage(err));
      list.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

  const create = async () => {
    const n = newName().trim();
    if (!n) return;
    creating.set(true);
    const t = await attempt(() => api.createToken(n), "Could not create token");
    creating.set(false);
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
      danger: true,
    });
    if (!yes) return;
    revokingAll.set(true);
    const ok = await attempt(
      () => api.revokeAllTokens(),
      "Could not sign out other sessions",
      "Other sessions signed out",
    );
    revokingAll.set(false);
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
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteToken(t.id),
      "Could not revoke token",
      "Token revoked",
    );
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== t.id));
  };

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(created()?.token ?? "");
      toast.success("Copied");
    } catch {
      toast.warning("Copy failed: select the token and copy it manually");
    }
  };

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
      {() =>
        list() === null ? (
          <Loading />
        ) : error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !list()!.length ? (
          <p class="text-sm text-muted">No tokens.</p>
        ) : (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
            <For each={list()!} by={(t) => t.id}>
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
        )
      }
      <Modal.Content isOpen={createdOpen} size="md" isDismissable={false}>
        <Modal.Header>
          <Modal.Heading>Token “{created()?.name ?? ""}” created</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <Alert status="warning" class="mb-3">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>
                Copy it now. You will not be able to see it again.
              </Alert.Description>
            </Alert.Content>
          </Alert>
          <code class="block select-all break-all rounded-xl bg-surface-secondary p-3 font-mono text-xs">
            {created()?.token ?? ""}
          </code>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="secondary" onPress={copy}>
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

// ---------------- AI ----------------

const PROVIDERS: { value: AiProvider; label: string; model: string }[] = [
  { value: "none", label: "Disabled", model: "" },
  { value: "anthropic", label: "Anthropic", model: "claude-opus-5-5" },
  { value: "openai", label: "OpenAI-compatible", model: "gpt-4o-mini" },
  { value: "ollama", label: "Ollama (local)", model: "llama3.1" },
];

function AiSection() {
  const cfg = signal<AiConfig | null>(null);
  const error = signal("");
  const provider = signal<string>("none");
  const model = signal("");
  const baseUrl = signal("");
  const apiKey = signal("");
  const allowControl = signal(false);
  const allowSensitive = signal(false);
  const extra = signal("");
  const effort = signal("");
  const saving = signal(false);
  // Model list from the provider (needs a key for cloud providers). null = not loaded / failed → free-text field.
  const models = signal<AiModel[] | null>(null);
  const modelsError = signal("");
  const modelsLoading = signal(false);

  const loadModels = async () => {
    const p = provider();
    models.set(null);
    modelsError.set("");
    if (p === "none") return;
    modelsLoading.set(true);
    try {
      const r = await api.aiModels({
        provider: p,
        base_url: baseUrl().trim(),
        ...(apiKey().trim() ? { api_key: apiKey().trim() } : {}),
      });
      if (provider() !== p) return; // provider changed while loading
      models.set(r.models);
    } catch (err) {
      if (provider() === p) modelsError.set(errorMessage(err));
    } finally {
      modelsLoading.set(false);
    }
  };
  const selectedModel = computed(() => models()?.find((m) => m.id === model()));
  const efforts = computed(() => selectedModel()?.efforts ?? []);
  // Model combo box: the typed text is the model id; filter the list by it (the chosen id shows the whole list).
  const shownModels = computed(() => {
    const all = models() ?? [];
    const q = model().trim().toLowerCase();
    if (!q || all.some((m) => m.id === model())) return all;
    return all.filter(
      (m) =>
        m.id.toLowerCase().includes(q) ||
        (m.name ?? "").toLowerCase().includes(q),
    );
  });

  const load = async () => {
    error.set("");
    try {
      const c = await api.aiConfig();
      cfg.set(c);
      provider.set(c.provider);
      model.set(c.model);
      baseUrl.set(c.base_url ?? "");
      allowControl.set(c.allow_control);
      allowSensitive.set(!!c.allow_sensitive);
      extra.set(c.system_prompt_extra ?? "");
      effort.set(c.effort ?? "");
      void loadModels();
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  const save = async () => {
    saving.set(true);
    const body = {
      ...(cfg() ?? {}), // keep fields this form does not edit (newer hubs may add some)
      provider: provider() as AiProvider,
      model: model().trim(),
      base_url: baseUrl().trim(),
      api_key_set: cfg()?.api_key_set ?? false,
      allow_control: allowControl(),
      allow_sensitive: allowControl() && allowSensitive(),
      system_prompt_extra: extra(),
      // Only send an effort the chosen model supports; otherwise fall back to the model default.
      effort:
        provider() === "anthropic" &&
        (!models() || efforts().includes(effort()))
          ? effort()
          : "",
      ...(apiKey() ? { api_key: apiKey() } : {}),
    };
    const c = await attempt(
      () => api.saveAiConfig(body),
      "Could not save AI settings",
      "AI settings saved",
    );
    saving.set(false);
    if (c) {
      cfg.set(c);
      apiKey.set("");
      void loadModels();
    }
  };

  return (
    <div>
      {!isAdmin() && <AdminOnly />}
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !cfg() ? (
          <Loading />
        ) : (
          untrack(() => (
            <Panel class="max-w-2xl">
              <div class="flex flex-col gap-4">
                <Pick
                  label="Provider"
                  items={PROVIDERS.map((p) => ({
                    value: p.value,
                    label: p.label,
                  }))}
                  value={provider}
                  onChange={() => {
                    const p = PROVIDERS.find((x) => x.value === provider());
                    if (
                      p &&
                      (!model() || PROVIDERS.some((x) => x.model === model()))
                    )
                      model.set(p.model);
                    void loadModels();
                  }}
                />
                {provider() !== "none" && (
                  <>
                    <ComboBox
                      variant={FIELD}
                      label="Model"
                      placeholder={
                        PROVIDERS.find((p) => p.value === provider())?.model
                      }
                      inputValue={model}
                      items={shownModels()}
                      allowsCustomValue
                      menuTrigger="focus"
                      onInputChange={() => {
                        if (effort() && !efforts().includes(effort()))
                          effort.set("");
                      }}
                      description={
                        modelsLoading()
                          ? "Loading available models…"
                          : modelsError()
                            ? /key not set/i.test(modelsError())
                              ? "Add your API key and save to pick a model from the list."
                              : `Couldn't list models: ${modelsError()}`
                            : models()?.length === 0
                              ? "The provider returned no models; type an id."
                              : "Pick from the list or type any model id."
                      }
                    >
                      {(m: AiModel) => (
                        <ComboBox.Item id={m.id} textValue={m.id}>
                          <div class="flex min-w-0 flex-col">
                            <span class="truncate">
                              {m.name && m.name !== m.id ? m.name : m.id}
                            </span>
                            {m.name && m.name !== m.id && (
                              <span class="truncate text-xs text-muted">
                                {m.id}
                              </span>
                            )}
                          </div>
                        </ComboBox.Item>
                      )}
                    </ComboBox>
                    {() =>
                      provider() === "anthropic" && efforts().length > 0 ? (
                        <Pick
                          label="Effort"
                          description="Higher effort thinks longer: smarter, slower and pricier. Model default suits most homes."
                          items={[
                            { value: "", label: "Model default" },
                            ...efforts().map((e) => ({
                              value: e,
                              label:
                                e === "xhigh"
                                  ? "Extra high"
                                  : e[0].toUpperCase() + e.slice(1),
                            })),
                          ]}
                          value={effort}
                        />
                      ) : null
                    }
                    {provider() !== "anthropic" && isAdmin() && (
                      <TextField
                        variant={FIELD}
                        label="Base URL"
                        value={baseUrl}
                        placeholder={
                          provider() === "ollama"
                            ? "http://localhost:11434"
                            : "https://api.openai.com/v1"
                        }
                        description="Leave empty for the provider's default."
                      />
                    )}
                    {provider() !== "ollama" && (
                      <TextField
                        variant={FIELD}
                        label="API key"
                        type="password"
                        value={apiKey}
                        autoComplete="off"
                        placeholder={
                          cfg()?.api_key_set
                            ? "•••••••• (saved, leave empty to keep)"
                            : "Paste your key"
                        }
                        description={
                          cfg()?.api_key_set
                            ? "A key is stored on the hub. It is never sent back to the browser."
                            : "Stored on the hub only."
                        }
                      />
                    )}
                    <Switch
                      isSelected={allowControl}
                      label="Allow the assistant to control devices"
                    />
                    {allowControl() && (
                      <div class="flex flex-col gap-2 rounded-xl border border-separator p-3">
                        <Switch
                          isSelected={allowSensitive}
                          label="Allow sensitive actions"
                        />
                        <p class="text-xs text-muted">
                          Off by default. Turning it on lets the assistant
                          unlock doors, disarm alarms, open covers, send
                          notifications and call web requests.
                        </p>
                        {allowSensitive() && (
                          <Alert status="warning">
                            <Alert.Indicator />
                            <Alert.Content>
                              <Alert.Description>
                                Anyone who can talk to the assistant can then
                                unlock doors, disarm alarms, open covers, send
                                notifications and call web requests.
                              </Alert.Description>
                            </Alert.Content>
                          </Alert>
                        )}
                      </div>
                    )}
                    {isAdmin() && (
                      <div class="flex flex-col gap-1">
                        <span class="text-sm font-medium">
                          Extra instructions
                        </span>
                        <TextArea
                          variant={FIELD}
                          aria-label="Extra instructions"
                          class="min-h-[6rem] w-full"
                          placeholder="e.g. Call the living room 'lounge'. Never unlock the front door."
                          value={() => extra()}
                          onInput={(e) => extra.set(e.currentTarget.value)}
                        />
                      </div>
                    )}
                  </>
                )}
                <div>
                  <Button
                    variant="primary"
                    isPending={saving()}
                    isDisabled={!isAdmin()}
                    onPress={save}
                  >
                    <Icon icon={Save} size={16} />
                    Save
                  </Button>
                </div>
              </div>
            </Panel>
          ))
        )
      }
    </div>
  );
}

// ---------------- remote access ----------------

const REMOTE_STATUS: Record<
  RemoteStatus["status"],
  { label: string; color: "success" | "warning" | "danger" | "default" }
> = {
  connected: { label: "Connected", color: "success" },
  connecting: { label: "Connecting", color: "warning" },
  disconnected: { label: "Disconnected", color: "danger" },
  disabled: { label: "Disabled", color: "default" },
};

function RemoteSection() {
  const status = signal<RemoteStatus | null>(null);
  const error = signal("");
  const enabled = signal(false);
  const relay = signal("");
  const regToken = signal("");
  const clearRegToken = signal(false);
  const saving = signal(false);
  const pairName = signal("My phone");
  const pairing = signal(false);
  const pairUrl = signal("");
  const pairOpen = signal(false);
  const pairLan = signal(false);
  const relayConnected = computed(
    () => status()?.status === "connected" && !!status()?.public_url,
  );

  const load = async (init = false) => {
    error.set("");
    try {
      const s = await api.remote();
      status.set(s);
      if (init) {
        enabled.set(s.enabled);
        relay.set(s.relay_url);
      }
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load(true);
    const id = setInterval(() => void load(), 5000);
    return () => clearInterval(id);
  });

  const save = async () => {
    saving.set(true);
    // Registration token: omit = keep the stored one, "" = clear it.
    const token = clearRegToken() ? "" : regToken().trim() || undefined;
    const s = await attempt(
      () =>
        api.saveRemote({
          enabled: enabled(),
          relay_url: relay().trim(),
          ...(token !== undefined ? { registration_token: token } : {}),
        }),
      "Could not save remote access",
      "Remote access saved",
    );
    saving.set(false);
    if (s) {
      status.set(s);
      regToken.set("");
      clearRegToken.set(false);
    }
  };

  const pair = async () => {
    pairing.set(true);
    // Without a connected relay the phone must reach the hub directly: pair against this page's own URL.
    const lan = !relayConnected();
    pairLan.set(lan);
    if (lan && /^(localhost|127\.|\[::1\])/.test(location.hostname)) {
      toast.warning("This page is open on localhost", {
        description:
          "A phone cannot reach that address. Open Alfred via the hub's network IP and pair from there.",
        timeout: 9000,
      });
    }
    const r = await attempt(
      () =>
        api.pair(
          pairName().trim() || "Phone",
          lan ? location.origin + location.pathname : undefined,
        ),
      "Could not create a pairing link",
    );
    pairing.set(false);
    if (!r) return;
    pairUrl.set(r.url);
    pairOpen.set(true);
  };

  const st = computed(
    () =>
      REMOTE_STATUS[status()?.status ?? "disabled"] ?? REMOTE_STATUS.disabled,
  );

  return (
    <div>
      {!isAdmin() && <AdminOnly />}
      {() =>
        error() && !status() ? (
          <LoadError message={error()} onRetry={() => load(true)} />
        ) : !status() ? (
          <Loading />
        ) : (
          untrack(() => (
            <div class="grid gap-5 lg:grid-cols-2">
              <Panel>
                <div class="mb-4 flex items-center justify-between gap-2">
                  <h2 class="font-semibold">Relay</h2>
                  <Chip size="sm" variant="soft" color={st().color}>
                    <Status
                      color={st().color}
                      size="sm"
                      pulse={status()?.status === "connecting"}
                    />
                    {st().label}
                  </Chip>
                </div>
                <div class="flex flex-col gap-4">
                  <Switch isSelected={enabled} label="Enable remote access" />
                  <TextField
                    variant={FIELD}
                    label="Relay URL"
                    value={relay}
                    placeholder="https://relay.example.com"
                    type="url"
                  />
                  {isAdmin() && (
                    <div class="flex flex-col gap-2">
                      <TextField
                        variant={FIELD}
                        label="Registration token (optional)"
                        type="password"
                        value={regToken}
                        autoComplete="off"
                        isDisabled={clearRegToken()}
                        placeholder={
                          status()?.registration_token_set
                            ? "•••••••• (saved, leave empty to keep)"
                            : "Only if the relay requires one"
                        }
                        description="Some relays only accept hubs that present a registration token."
                      />
                      {status()?.registration_token_set && (
                        <Switch
                          size="sm"
                          isSelected={clearRegToken}
                          label="Remove the saved token"
                        />
                      )}
                    </div>
                  )}
                  {status()?.shared_origin && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Title>Shared origin</Alert.Title>
                        <Alert.Description>
                          This relay serves several hubs on one web origin (
                          <code class="font-mono">/h/&lt;hub_id&gt;/</code>), so
                          their pages share browser storage and cookies. Prefer
                          a relay with per-hub subdomains.
                        </Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                  <DescriptionList class="text-sm">
                    <DescriptionList.Item>
                      <DescriptionList.Term>Hub ID</DescriptionList.Term>
                      <DescriptionList.Details class="font-mono text-xs">
                        {status()?.hub_id ?? "–"}
                      </DescriptionList.Details>
                    </DescriptionList.Item>
                    <DescriptionList.Item>
                      <DescriptionList.Term>Public URL</DescriptionList.Term>
                      <DescriptionList.Details class="break-all font-mono text-xs">
                        {status()?.public_url ? (
                          <a
                            class="text-accent hover:underline"
                            href={status()!.public_url!}
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            {status()!.public_url}
                          </a>
                        ) : (
                          "–"
                        )}
                      </DescriptionList.Details>
                    </DescriptionList.Item>
                  </DescriptionList>
                  {status()?.last_error && (
                    <p class="rounded-lg bg-danger-soft px-3 py-2 text-xs text-danger-soft-foreground">
                      {status()!.last_error}
                    </p>
                  )}
                  <div>
                    <Button
                      variant="primary"
                      isPending={saving()}
                      isDisabled={!isAdmin()}
                      onPress={save}
                    >
                      <Icon icon={Save} size={16} />
                      Save
                    </Button>
                  </div>
                </div>
              </Panel>
              <Panel>
                <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
                  <h2 class="font-semibold">Pair a phone</h2>
                  <Chip
                    size="sm"
                    variant="soft"
                    color={relayConnected() ? "success" : "warning"}
                  >
                    {relayConnected()
                      ? "Via relay: works anywhere"
                      : "LAN pairing: works on this network only"}
                  </Chip>
                </div>
                <p class="mb-4 text-sm text-muted">
                  Creates a token for the device and shows a QR code. Scan it
                  with the phone's camera to open Alfred signed in.
                </p>
                <form
                  class="flex flex-col gap-2 sm:flex-row sm:items-end"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void pair();
                  }}
                >
                  <div class="flex-1">
                    <TextField
                      variant={FIELD}
                      label="Device name"
                      value={pairName}
                      autoComplete="off"
                    />
                  </div>
                  <Button type="submit" variant="primary" isPending={pairing()}>
                    <Icon icon={Smartphone} size={16} />
                    Pair phone
                  </Button>
                </form>
                {!relayConnected() && (
                  <p class="mt-2 text-xs text-muted">
                    The relay is not connected, so the code points at this hub's
                    address as you opened it here. The phone must be on the same
                    network and able to reach that address (not{" "}
                    <code class="font-mono">localhost</code>). Connect the relay
                    for access from anywhere.
                  </p>
                )}
              </Panel>
            </div>
          ))
        )
      }
      <Modal.Content isOpen={pairOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Heading>Scan with your phone</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <div class="flex flex-col items-center gap-3">
            <div class="rounded-2xl bg-white p-3">
              <QRCode
                value={() => pairUrl()}
                size={220}
                aria-label="Pairing QR code"
              />
            </div>
            {pairLan() && (
              <Chip size="sm" variant="soft" color="warning">
                Works on this network only
              </Chip>
            )}
            <p class="break-all text-center font-mono text-[11px] text-muted">
              {pairUrl().split("#")[0]}
            </p>
            <p class="text-center text-xs text-muted">
              The code contains a sign-in token. Close this dialog once the
              phone is paired; revoke it any time under Tokens.
            </p>
          </div>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="ghost" onPress={() => navigate("/settings/tokens")}>
            Manage tokens
          </Button>
          <Button
            slot="close"
            variant="primary"
            onPress={() => {
              pairUrl.set("");
            }}
          >
            Done
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

// ---------------- system ----------------

interface LogLine {
  time?: string;
  level?: string;
  message: string;
}

function normalizeLogs(raw: unknown): LogLine[] {
  const arr = Array.isArray(raw)
    ? raw
    : raw &&
        typeof raw === "object" &&
        Array.isArray((raw as { lines?: unknown[] }).lines)
      ? (raw as { lines: unknown[] }).lines
      : [];
  return arr.map((l) =>
    typeof l === "string"
      ? { message: l }
      : {
          time: (l as LogLine).time,
          level: (l as LogLine).level,
          message: String((l as LogLine).message ?? JSON.stringify(l)),
        },
  );
}

function SafeModePanel(props: {
  mode: SafeMode;
  restarting: boolean;
  onStart: () => void;
}) {
  const m = props.mode;
  return (
    <Alert status="danger">
      <Alert.Content>
        <Alert.Title>Alfred is in safe mode</Alert.Title>
        <Alert.Description>
          <p>{m.reason}</p>
          <p class="mt-1">
            Devices, automations and plugins are off. Backups, updates and
            remote access still work.
          </p>
          {m.crash && (
            <details class="mt-2">
              <summary class="cursor-pointer">Crash note</summary>
              <pre class="mt-2 max-h-64 overflow-auto whitespace-pre-wrap text-xs">
                {m.crash}
              </pre>
            </details>
          )}
          {m.forced ? (
            <p class="mt-1">
              To leave it, remove ALFRED_SAFE_MODE from the service settings and
              restart.
            </p>
          ) : (
            isAdmin() && (
              <div class="mt-3">
                <Button
                  size="sm"
                  variant="secondary"
                  isPending={props.restarting}
                  onPress={props.onStart}
                >
                  <Icon icon={Power} size={14} />
                  Start normally
                </Button>
              </div>
            )
          )}
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

function SystemSection() {
  const info = signal<SystemInfo | null>(null);
  const error = signal("");
  const logs = signal<LogLine[] | null>(null);
  const downloading = signal(false);
  const restarting = signal(false);

  const load = async () => {
    error.set("");
    try {
      info.set(await api.system());
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  const loadLogs = async () => {
    logs.set(null);
    try {
      logs.set(normalizeLogs(await api.systemLogs(200)));
    } catch {
      logs.set([]);
    }
  };
  clientEffect(() => {
    void load();
    void loadLogs();
  });

  const backup = async () => {
    downloading.set(true);
    await attempt(() => downloadBackup(), "Backup failed", "Backup downloaded");
    downloading.set(false);
  };

  const restart = async () => {
    const yes = await confirm({
      title: "Restart the hub?",
      body: "Automations pause and the app reconnects in a few seconds.",
      confirmLabel: "Restart",
      danger: true,
    });
    if (!yes) return;
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      "Could not restart",
      "Restarting…",
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  // Leaving safe mode is a clean restart: a clean stop resets the failed-start count.
  const startNormally = async () => {
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      "Could not restart",
      "Starting normally…",
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  const rows = computed(() => {
    const i = info();
    if (!i) return [];
    return [
      ["Version", i.version],
      ["Uptime", duration(i.uptime_s)],
      ["Memory", i.memory_rss_kb ? bytes(i.memory_rss_kb * 1024) : "–"],
      ["Platform", `${i.os} · ${i.arch} · ${i.cpu_count} CPU`],
      ["Entities", String(i.entities)],
      ["Automations", String(i.automations)],
      ["Plugins", String(i.plugins)],
      ["Database", bytes(i.db_size_bytes)],
      ...(i.disk_writes
        ? [
            [
              "Disk syncs",
              i.disk_writes.since_s < 600
                ? `${i.disk_writes.synced} since start`
                : `${i.disk_writes.synced_per_hour} per hour`,
            ],
          ]
        : []),
      ...(i.keepalive
        ? [["Watchdog", i.keepalive.watchdog ? "On" : "Off (needs systemd)"]]
        : []),
    ];
  });

  return (
    <div class="grid gap-5 lg:grid-cols-[1fr_1.4fr] [&>*]:min-w-0">
      <div class="flex flex-col gap-5">
        {() => {
          const sm = info()?.keepalive?.safe_mode;
          return sm ? (
            <SafeModePanel
              mode={sm}
              restarting={restarting()}
              onStart={startNormally}
            />
          ) : null;
        }}
        {isAdmin() && <RepairsPanel />}
        <Panel>
          <div class="mb-3 flex items-center justify-between">
            <h2 class="font-semibold">System</h2>
            <Tip label="Refresh">
              <Button
                isIconOnly
                size="sm"
                variant="ghost"
                aria-label="Refresh"
                onPress={load}
              >
                <Icon icon={RefreshCw} size={14} />
              </Button>
            </Tip>
          </div>
          {() =>
            error() ? (
              <LoadError message={error()} onRetry={load} />
            ) : !info() ? (
              <Loading />
            ) : (
              <DescriptionList class="text-sm">
                {rows().map(([k, v]) => (
                  <DescriptionList.Item>
                    <DescriptionList.Term>{k}</DescriptionList.Term>
                    <DescriptionList.Details class="tabular-nums">
                      {v}
                    </DescriptionList.Details>
                  </DescriptionList.Item>
                ))}
              </DescriptionList>
            )
          }
        </Panel>
        <Panel>
          <h2 class="mb-1 font-semibold">Maintenance</h2>
          <p class="mb-3 text-sm text-muted">
            Download a fresh backup archive, or restart the hub process.
          </p>
          <div class="flex flex-wrap gap-2">
            <Button
              variant="secondary"
              isPending={downloading()}
              onPress={backup}
            >
              <Icon icon={Download} size={16} />
              Download backup
            </Button>
            {isAdmin() && (
              <Button
                variant="danger-soft"
                isPending={restarting()}
                onPress={restart}
              >
                <Icon icon={Power} size={16} />
                Restart hub
              </Button>
            )}
          </div>
        </Panel>
        {isAdmin() && <BackupsPanel />}
        <HttpsPanel />
        {isAdmin() && <UpdatePanel />}
      </div>
      <Panel>
        <div class="mb-3 flex items-center justify-between">
          <h2 class="font-semibold">Logs</h2>
          <Button size="sm" variant="ghost" onPress={loadLogs}>
            <Icon icon={RefreshCw} size={14} />
            Refresh
          </Button>
        </div>
        {() =>
          logs() === null ? (
            <Loading />
          ) : !logs()!.length ? (
            <p class="py-6 text-center text-sm text-muted">No log lines.</p>
          ) : (
            <CodeBlock>
              <CodeBlock.Code
                language="log"
                code={logs()!
                  .map((l) =>
                    [
                      l.time ? timeOnly(l.time) : "",
                      l.level ? l.level.toUpperCase().padEnd(5) : "",
                      l.message,
                    ]
                      .filter(Boolean)
                      .join("  "),
                  )
                  .join("\n")}
              />
            </CodeBlock>
          )
        }
      </Panel>
    </div>
  );
}

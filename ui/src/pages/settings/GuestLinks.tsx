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
import { Empty, FIELD, FormDialog, Loaded, Panel, SectionTitle, SecretReveal, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { copy } from "../../lib/clipboard.ts";
import { dateTime, relativeTime } from "../../lib/format.ts";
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
    if (p && !/^\d{4,8}$/.test(p)) return toast.danger("The PIN is 4 to 8 digits");
    if (grantsNothing("guest", scope())) return toast.danger("Choose at least one room or device", { description: "A guest with nothing chosen sees nothing." });
    const hours = EXPIRY_PRESETS.find((x) => x.value === duration())?.hours ?? 24;
    const r = await attempt(
      () =>
        api.createGuestLink({
          name: name().trim() || "Guest",
          expires_at: expiryAfter(hours, Date.now()),
          pin: p || undefined,
          kiosk: kiosk(),
          chat: chat(),
          remote: remote(),
          single_use: !reusable(),
          scope: normalizeScope("guest", scope()),
        }),
      "Could not create the guest link",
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
      title: `Revoke "${l.name}"?`,
      body: l.sessions ? `The link stops working and ${l.sessions === 1 ? "the screen using it is" : `${l.sessions} screens using it are`} signed out.` : "The link stops working.",
      confirmLabel: "Revoke",
    });
    if (!yes) return;
    const ok = await attempt(() => api.revokeGuestLink(l.id), "Could not revoke the link", "Guest link revoked");
    if (ok) list.update((x) => (x ?? []).filter((y) => y.id !== l.id));
  };

  return (
    <Panel>
      <SectionTitle
        title="Guest links"
        icon={Link2}
        count={list()?.length}
        actions={
          <Button size="sm" variant="secondary" onPress={() => open.set(true)}>
            <Icon icon={Plus} size={14} />
            New guest link
          </Button>
        }
      />
      <Loaded
        of={loader}
        empty={() => <Empty icon={Link2} title="No guest links" description="A link lets a visitor use chosen rooms for a while, without an account." />}
      >
        {(links) => (
          <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
            <For each={links()} by={(l) => l.id}>
              {(l) => (
                <li class="flex flex-wrap items-center gap-2 px-4 py-3">
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium">{l().name}</p>
                    <p class="truncate text-xs text-muted">
                      {l().expired ? `Ended ${relativeTime(l().expires_at)}` : `Until ${dateTime(l().expires_at)}`}
                      {` · used ${l().uses}×`}
                      {l().sessions ? ` · ${l().sessions} signed in` : ""}
                    </p>
                  </div>
                  {l().expired && <Chip size="sm" variant="soft" color="danger">Ended</Chip>}
                  {l().has_pin && <Chip size="sm" variant="soft">PIN</Chip>}
                  {l().kiosk && <Chip size="sm" variant="soft" color="accent">Kiosk</Chip>}
                  {l().remote ? <Chip size="sm" variant="soft" color="warning">Works away</Chip> : <Chip size="sm" variant="soft">Home only</Chip>}
                  {!l().single_use && <Chip size="sm" variant="soft">Reusable</Chip>}
                  <Tip label="Revoke">
                    <Button isIconOnly size="sm" variant="ghost" aria-label={`Revoke ${l().name}`} onPress={() => void revoke(l())}>
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              )}
            </For>
          </ul>
        )}
      </Loaded>

      <FormDialog open={open} title="New guest link" size="md" scroll="inside" saveLabel="Create link" pending={saving()} onSave={() => void create()}>
        <form
          class="flex flex-col gap-5"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          <TextField variant={FIELD} label="Who is it for" value={name} placeholder="Babysitter" autoComplete="off" />
          <Pick label="Works for" items={EXPIRY_PRESETS.map((p) => ({ value: p.value, label: p.label }))} value={duration} description="The link and everyone signed in with it stop then." />
          <ScopeSummaryLine role={() => "guest"} scope={() => scope()} />
          <ScopeFields role={() => "guest"} draft={scope} compact />
          <TextField
            variant={FIELD}
            label="PIN (optional)"
            value={pin}
            inputMode="numeric"
            autoComplete="off"
            maxLength={8}
            description="4 to 8 digits, asked when the link is opened. Tell it separately from the link."
          />
          <div class="flex flex-col gap-3">
            <Switch isSelected={kiosk} label="Kiosk: the dashboard only (for a wall tablet)" />
            <Switch isSelected={chat} label="May talk to Alfred (chat and voice)" />
            <Switch isSelected={reusable} label="Can be opened on more than one device" />
            <Switch isSelected={remote} label="Works away from home (through remote access)" />
          </div>
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>

      <FormDialog open={shown} title={`Guest link for ${created()?.name ?? ""}`} size="sm" saveLabel="Copy link" saveIcon={Copy} cancelVariant="tertiary" onSave={() => void copy(untrack(created)?.url ?? "", "Link copied")}>
        {() => {
          const c = created();
          if (!c) return null;
          return (
            <div class="flex flex-col items-center gap-4">
              <QRCode value={c.url} size={200} aria-label="Guest link QR code" />
              <SecretReveal value={c.url} note={`Shown once: copy it or scan it now. ${c.pin ? "Share the PIN separately." : "Anyone with this link can open it."}`} />
            </div>
          );
        }}
      </FormDialog>
    </Panel>
  );
}

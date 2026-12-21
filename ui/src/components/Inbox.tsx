// i18n: strict
// Inbox: one panel for everything that wants attention (right panel on desktop, bottom sheet under 768px), by urgency, each row with at most one action (approvals
// keep Approve / Deny). Sections: Needs you (agent approvals), Problems (repairs), Alfred did (brief, undo), Messages
// (persistent notifications), Ideas (learned automations), New devices (discovery). Reuses each source's lib / API;
// the bell count (lib/inbox.ts) is needs-you + problems + unread messages.
import { Icon } from "@rivetjs/kit/icon";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Drawer } from "@rivetjs/ui/drawer";
import { Sheet } from "@rivetjs/ui/sheet";
import { toast } from "@rivetjs/ui/toast";
import {
  BellRing,
  Check,
  CircleAlert,
  CircleCheck,
  Lightbulb,
  MessageCircle,
  Plug,
  RadioTower,
  ShieldAlert,
  Sparkles,
  TriangleAlert,
  Undo2,
  Workflow,
  X,
} from "lucide";
import { api } from "../api/client.ts";
import { discovered, refreshDiscovered } from "../api/discovery.ts";
import type { McpConfirmation } from "../api/mcp.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { RepairIssue } from "../api/types.ts";
import { approvals, decideConfirmation, isSettling } from "../lib/approvals.ts";
import { brief, refreshBrief, undoBrief, type BriefItem } from "../lib/brief.ts";
import { hubDeep } from "../lib/hubDeep.ts";
import { openExternal } from "../lib/links.ts";
import { relativeTime, timeOnly } from "../lib/format.ts";
import type { IconData } from "../lib/icons.ts";
import { acceptIdea, ideas, refreshIdeas, type Idea } from "../lib/ideas.ts";
import {
  COMPACT_QUERY,
  dismissNotification,
  inboxCompact,
  inboxOpen,
  markAllNotificationsRead,
  markNotificationRead,
  notifications,
  problems,
  refreshNotifications,
  restoreInboxFocus,
  unreadMessages,
  type HubNotification,
} from "../lib/inbox.ts";
import { refreshRepairs, repairs } from "../lib/repairs.ts";
import { navigate } from "../router.ts";
import { openDevice, openEntity } from "./entityDialog.ts";
import { dirOf, hubText, locale, t } from "../lib/i18n.ts";

const close = () => inboxOpen.set(false);

/** Follow a link from the inbox: UI routes in place, http(s) web links in a new tab (nothing else). */
function follow(link: string): void {
  close();
  if (link.startsWith("#/")) navigate(link.slice(1));
  else openExternal(link);
}

function Section(props: { title: string; count?: number; children: Content }) {
  return (
    <section class="flex flex-col gap-1">
      <h3 class="px-1 text-xs font-semibold uppercase tracking-wide text-muted">
        {props.title}
        {props.count ? <span class="ms-1.5 tabular-nums text-foreground">{props.count}</span> : null}
      </h3>
      <ul class="flex flex-col divide-y divide-separator">{props.children}</ul>
    </section>
  );
}

function Row(props: { icon: IconData; tone?: string; title: Content; detail?: Content; meta?: string; unread?: boolean; action?: Content; onOpen?: () => void }) {
  return (
    <li class="flex items-start gap-3 py-2.5">
      <Icon icon={props.icon} size={16} class={["mt-0.5 shrink-0", props.tone ?? "text-muted"]} />
      <div class="min-w-0 flex-1">
        {props.onOpen ? (
          <button type="button" class="block w-full text-start" onClick={() => props.onOpen?.()}>
            <p class={["text-sm leading-snug", props.unread ? "font-semibold text-foreground" : "text-foreground"]}>{props.title}</p>
            {props.detail && <p class="mt-0.5 line-clamp-3 text-xs text-muted">{props.detail}</p>}
          </button>
        ) : (
          <>
            <p class={["text-sm leading-snug", props.unread ? "font-semibold text-foreground" : "text-foreground"]}>{props.title}</p>
            {props.detail && <p class="mt-0.5 line-clamp-3 text-xs text-muted">{props.detail}</p>}
          </>
        )}
        {props.meta && <p class="mt-0.5 text-[11px] text-muted">{props.meta}</p>}
      </div>
      {props.action && <div class="flex shrink-0 items-center gap-1.5">{props.action}</div>}
    </li>
  );
}

function ApprovalRow(props: { c: McpConfirmation }) {
  const c = props.c;
  return (
    <Row
      icon={ShieldAlert}
      tone="text-warning"
      title={c.summary}
      meta={[c.client ?? c.token_name ?? c.source, c.user].filter(Boolean).join(" · ")}
      action={
        <>
          <Button size="sm" variant="tertiary" isDisabled={isSettling(c.id)} onPress={() => void decideConfirmation(c, false)}>
            {t("shell.approvals.deny")}
          </Button>
          <Button size="sm" variant="primary" isPending={isSettling(c.id)} onPress={() => void decideConfirmation(c, true)}>
            <Icon icon={Check} size={14} />
            {t("shell.approvals.approve")}
          </Button>
        </>
      }
    />
  );
}

function ProblemRow(props: { issue: RepairIssue }) {
  const busy = signal(false);
  const i = props.issue;
  const fix = async () => {
    const f = i.fix;
    if (!f) return;
    if (f.kind === "link") return follow(f.href.startsWith("#") ? f.href : `#${f.href}`);
    if (f.kind === "device") return (close(), openDevice(f.device_id));
    if (f.kind === "entity") return (close(), openEntity(f.entity_id));
    await attempt(
      async () => {
        const r = await api.fixRepair(i.id);
        repairs.set(r);
        if (r.resolved) toast.success(t("shell.repairs.connected"));
        else toast.warning(t("shell.repairs.still_failing"), { description: t("shell.repairs.still_failing_hint") });
      },
      t("shell.repairs.retry_failed"),
      undefined,
      busy,
    );
  };
  const ignore = () => attempt(async () => repairs.set(await api.ignoreRepair(i.id)), t("shell.repairs.ignore_failed"));
  return (
    <Row
      icon={i.severity === "error" ? CircleAlert : TriangleAlert}
      tone={i.severity === "error" ? "text-danger" : "text-warning"}
      title={hubText(i, "title")}
      detail={hubText(i, "description")}
      action={
        i.fix ? (
          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void fix()}>
            {i.fix.label ? hubText(i.fix, "label") : i.fix.kind === "retry" ? t("common.action.try_again") : t("common.action.open")}
          </Button>
        ) : (
          <Button size="sm" variant="ghost" onPress={() => void ignore()}>
            {t("common.action.ignore")}
          </Button>
        )
      }
    />
  );
}

function DidRow(props: { item: BriefItem }) {
  const busy = signal(false);
  const i = props.item;
  const undo = () =>
    attempt(
      async () => {
        await undoBrief(i.id);
        toast.success(t("shell.inbox.put_back"), { description: hubDeep(i, "text") });
      },
      t("shell.inbox.undo_failed"),
      undefined,
      busy,
    );
  return (
    <Row
      icon={i.by === "assistant" ? MessageCircle : i.by === "mcp" ? Plug : i.learned ? Sparkles : Workflow}
      tone={i.learned ? "text-accent" : undefined}
      title={hubDeep(i, "text")}
      detail={hubDeep(i, "why")}
      meta={timeOnly(i.at)}
      unread={props.item.new}
      action={
        props.item.can_undo && !props.item.undone && isAdmin() ? (
          <Button size="sm" variant="ghost" isPending={busy()} onPress={() => void undo()}>
            <Icon icon={Undo2} size={14} />
            {t("common.action.undo")}
          </Button>
        ) : null
      }
    />
  );
}

function MessageRow(props: { n: HubNotification }) {
  const n = props.n;
  const open = () => {
    if (!props.n.read) void markNotificationRead(n.notification_id).catch(() => {});
    if (n.link) follow(n.link);
  };
  return (
    <Row
      icon={BellRing}
      tone={props.n.read ? undefined : "text-accent"}
      title={hubDeep(n, "title")}
      detail={hubDeep(n, "message")}
      meta={relativeTime(n.created_at)}
      unread={!props.n.read}
      onOpen={open}
      action={
        <Button isIconOnly size="sm" variant="ghost" aria-label={t("shell.inbox.dismiss_item", { title: hubDeep(n, "title") })} onPress={() => void attempt(() => dismissNotification(n.notification_id), t("shell.inbox.dismiss_failed"))}>
          <Icon icon={X} size={14} />
        </Button>
      }
    />
  );
}

function IdeaRow(props: { idea: Idea }) {
  const busy = signal(false);
  const i = props.idea;
  const automate = () =>
    attempt(
      async () => {
        const alias = await acceptIdea(i.id);
        toast.success(t("shell.inbox.automation_created"), { description: alias });
      },
      t("shell.inbox.automate_failed"),
      undefined,
      busy,
    );
  return (
    <Row
      icon={Lightbulb}
      tone="text-accent"
      title={i.title}
      detail={i.why}
      action={
        <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void automate()}>
          {t("shell.inbox.automate")}
        </Button>
      }
    />
  );
}

/** Every section of the inbox (shared by the desktop panel and the phone bottom sheet). */
function InboxBody() {
  const did = () => (brief()?.items ?? []).filter((i) => i.new || (i.can_undo && !i.undone)).slice(0, 5);
  const devices = () => (discovered() ?? []).filter((d) => !d.ignored).slice(0, 5);
  const messages = () => notifications() ?? [];
  const empty = () =>
    !approvals().length && !problems().length && !did().length && !messages().length && !(isAdmin() && ideas().length) && !devices().length;
  return (
    <>
      <Show when={approvals().length > 0}>
        <Section title={t("shell.inbox.needs_you")} count={approvals().length}>
          <For each={approvals()} by={(c) => c.id}>
            {(c) => <ApprovalRow c={c()} />}
          </For>
        </Section>
      </Show>
      <Show when={problems().length > 0}>
        <Section title={t("shell.inbox.problems")} count={problems().length}>
          <For each={problems()} by={(i) => i.id}>
            {(i) => <ProblemRow issue={i()} />}
          </For>
        </Section>
      </Show>
      <Show when={did().length > 0}>
        <Section title={t("shell.inbox.alfred_did")}>
          <For each={did()} by={(i) => i.id}>
            {(i) => <DidRow item={i()} />}
          </For>
        </Section>
      </Show>
      <Show when={messages().length > 0}>
        <Section title={t("shell.inbox.messages")} count={unreadMessages().length}>
          <For each={messages()} by={(n) => n.notification_id}>
            {(n) => <MessageRow n={n()} />}
          </For>
        </Section>
      </Show>
      <Show when={isAdmin() && ideas().length > 0}>
        <Section title={t("shell.inbox.ideas")}>
          <For each={ideas()} by={(i) => i.id}>
            {(i) => <IdeaRow idea={i()} />}
          </For>
        </Section>
      </Show>
      <Show when={devices().length > 0}>
        <Section title={t("shell.inbox.new_devices")} count={devices().length}>
          <For each={devices()} by={(d) => d.id}>
            {(d) => (
              <Row
                icon={RadioTower}
                title={d().name}
                detail={[d().integration, d().host].filter(Boolean).join(" · ")}
                action={
                  <Button
                    size="sm"
                    variant="secondary"
                    onPress={() => {
                      close();
                      navigate("/integrations");
                    }}
                  >
                    {t("common.action.add")}
                  </Button>
                }
              />
            )}
          </For>
        </Section>
      </Show>
      <Show when={empty()}>
        <div class="flex flex-col items-center gap-2 py-16 text-center">
          <Icon icon={CircleCheck} size={28} class="text-success" />
          <p class="font-medium text-foreground">{t("shell.inbox.all_clear")}</p>
          <p class="text-sm text-muted">{t("shell.inbox.all_clear_hint")}</p>
        </div>
      </Show>
    </>
  );
}

function MarkAllRead() {
  return (
    <Show when={unreadMessages().length > 0}>
      <Button size="sm" variant="ghost" onPress={() => void attempt(markAllNotificationsRead, t("shell.inbox.mark_all_read_failed"))}>
        {t("shell.inbox.mark_all_read")}
      </Button>
    </Show>
  );
}

/** Desktop: an end-side panel (right, left in RTL; placement is read when the panel mounts). */
function InboxPanel() {
  return (
    <Drawer.Content isOpen={inboxOpen} placement={dirOf(locale()) === "rtl" ? "left" : "right"} class="w-full sm:max-w-md">
      <Drawer.Header>
        <div class="flex w-full items-center gap-2 pe-8">
          <Drawer.Heading class="flex-1">{t("shell.topbar.inbox")}</Drawer.Heading>
          <MarkAllRead />
        </div>
      </Drawer.Header>
      <Drawer.Body class="flex flex-col gap-6 pb-8">
        <InboxBody />
      </Drawer.Body>
    </Drawer.Content>
  );
}

/** Phones (< 768px): a bottom sheet. Drag or flick it down to dismiss (the cdk projects the release velocity against
 *  the close threshold), Escape / backdrop press close it, focus stays inside while open; reduced motion = no slide. */
function InboxBottomSheet() {
  return (
    <Sheet isOpen={inboxOpen} placement="bottom" closeThreshold={0.3}>
      <Sheet.Backdrop class="inbox-sheet">
        <Sheet.Content class="inbox-sheet">
          <Sheet.Dialog aria-label={t("shell.topbar.inbox")} class="inbox-sheet pb-[max(1.5rem,env(safe-area-inset-bottom))]">
            <Sheet.Handle preventCycle />
            <Sheet.Header>
              <div class="flex w-full items-center gap-2 pe-10">
                <Sheet.Heading class="flex-1">{t("shell.topbar.inbox")}</Sheet.Heading>
                <MarkAllRead />
              </div>
            </Sheet.Header>
            <Sheet.Body class="flex flex-col gap-6 pb-2 text-foreground">
              <InboxBody />
            </Sheet.Body>
            <Sheet.CloseTrigger aria-label={t("shell.inbox.close")} />
          </Sheet.Dialog>
        </Sheet.Content>
      </Sheet.Backdrop>
    </Sheet>
  );
}

/** Mounted on the first open and kept (so closing can animate): panel on desktop, bottom sheet on phones. */
export function InboxSheet() {
  // Fresh data on every open.
  clientEffect(() => {
    if (!inboxOpen()) return;
    untrack(() => {
      void refreshNotifications();
      void refreshBrief();
      if (isAdmin()) {
        void refreshRepairs();
        void refreshIdeas();
        void refreshDiscovered();
      }
    });
  });
  // Follow the width while closed (rotation / resize); an open inbox keeps its form.
  clientEffect(() => {
    const mq = window.matchMedia(COMPACT_QUERY);
    const sync = () => {
      if (!untrack(inboxOpen)) inboxCompact.set(mq.matches);
    };
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  });
  // Focus back to the control that opened the inbox when the overlay left it on <body> (Safari does not focus a
  // pressed button, so the modal has nothing to restore to).
  clientEffect(() => {
    if (inboxOpen()) return;
    const timer = setTimeout(() => restoreInboxFocus(), 320);
    return () => clearTimeout(timer);
  });
  return <>{() => (inboxCompact() ? <InboxBottomSheet /> : <InboxPanel />)}</>;
}

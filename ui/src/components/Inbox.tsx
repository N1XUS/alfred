// Inbox: one right sheet for everything that wants attention, by urgency, each row with at most one action (approvals
// keep Approve / Deny). Sections: Needs you (agent approvals), Problems (repairs), Alfred did (brief, undo), Messages
// (persistent notifications), Ideas (learned automations), New devices (discovery). Reuses each source's lib / API;
// the bell count (lib/inbox.ts) is needs-you + problems + unread messages.
import { Icon } from "@rivetjs/kit/icon";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Drawer } from "@rivetjs/ui/drawer";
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
import { relativeTime, timeOnly } from "../lib/format.ts";
import type { IconData } from "../lib/icons.ts";
import { acceptIdea, ideas, refreshIdeas, type Idea } from "../lib/ideas.ts";
import {
  dismissNotification,
  inboxOpen,
  markAllNotificationsRead,
  markNotificationRead,
  notifications,
  problems,
  refreshNotifications,
  unreadMessages,
  type HubNotification,
} from "../lib/inbox.ts";
import { refreshRepairs, repairs } from "../lib/repairs.ts";
import { navigate } from "../router.ts";
import { openDevice, openEntity } from "./entityDialog.ts";

const close = () => inboxOpen.set(false);

/** Follow a link from the inbox: UI routes in place, web links in a new tab. */
function follow(link: string): void {
  close();
  if (link.startsWith("#/")) navigate(link.slice(1));
  else window.open(link, "_blank", "noopener,noreferrer");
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
            Deny
          </Button>
          <Button size="sm" variant="primary" isPending={isSettling(c.id)} onPress={() => void decideConfirmation(c, true)}>
            <Icon icon={Check} size={14} />
            Allow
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
        if (r.resolved) toast.success("Connected");
        else toast.warning("Still can't connect", { description: "Alfred keeps retrying in the background." });
      },
      "Could not retry",
      undefined,
      busy,
    );
  };
  const ignore = () => attempt(async () => repairs.set(await api.ignoreRepair(i.id)), "Could not ignore");
  return (
    <Row
      icon={i.severity === "error" ? CircleAlert : TriangleAlert}
      tone={i.severity === "error" ? "text-danger" : "text-warning"}
      title={i.title}
      detail={i.description}
      action={
        i.fix ? (
          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void fix()}>
            {i.fix.label ?? (i.fix.kind === "retry" ? "Try again" : "Open")}
          </Button>
        ) : (
          <Button size="sm" variant="ghost" onPress={() => void ignore()}>
            Ignore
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
        toast.success("Put back", { description: i.text });
      },
      "Could not undo",
      undefined,
      busy,
    );
  return (
    <Row
      icon={i.by === "assistant" ? MessageCircle : i.by === "mcp" ? Plug : i.learned ? Sparkles : Workflow}
      tone={i.learned ? "text-accent" : undefined}
      title={i.text}
      detail={i.why}
      meta={timeOnly(i.at)}
      unread={props.item.new}
      action={
        props.item.can_undo && !props.item.undone && isAdmin() ? (
          <Button size="sm" variant="ghost" isPending={busy()} onPress={() => void undo()}>
            <Icon icon={Undo2} size={14} />
            Undo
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
      title={n.title}
      detail={n.message}
      meta={relativeTime(n.created_at)}
      unread={!props.n.read}
      onOpen={open}
      action={
        <Button isIconOnly size="sm" variant="ghost" aria-label={`Dismiss ${n.title}`} onPress={() => void attempt(() => dismissNotification(n.notification_id), "Could not dismiss")}>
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
        toast.success("Automation created", { description: alias });
      },
      "Could not create the automation",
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
          Automate
        </Button>
      }
    />
  );
}

export function InboxSheet() {
  const did = () => (brief()?.items ?? []).filter((i) => i.new || (i.can_undo && !i.undone)).slice(0, 5);
  const devices = () => (discovered() ?? []).filter((d) => !d.ignored).slice(0, 5);
  const messages = () => notifications() ?? [];
  const empty = () =>
    !approvals().length && !problems().length && !did().length && !messages().length && !ideas().length && !devices().length;

  clientEffect(() => {
    void refreshNotifications();
    void refreshBrief();
    if (isAdmin()) {
      void refreshRepairs();
      void refreshIdeas();
      void refreshDiscovered();
    }
  });

  return (
    <Drawer.Content isOpen={inboxOpen} placement="right" class="w-full sm:max-w-md">
      <Drawer.Header>
        <div class="flex w-full items-center gap-2 pe-8">
          <Drawer.Heading class="flex-1">Inbox</Drawer.Heading>
          <Show when={unreadMessages().length > 0}>
            <Button size="sm" variant="ghost" onPress={() => void attempt(markAllNotificationsRead, "Could not mark as read")}>
              Mark all read
            </Button>
          </Show>
        </div>
      </Drawer.Header>
      <Drawer.Body class="flex flex-col gap-6 pb-8">
        <Show when={approvals().length > 0}>
          <Section title="Needs you" count={approvals().length}>
            <For each={approvals()} by={(c) => c.id}>
              {(c) => <ApprovalRow c={c()} />}
            </For>
          </Section>
        </Show>
        <Show when={problems().length > 0}>
          <Section title="Problems" count={problems().length}>
            <For each={problems()} by={(i) => i.id}>
              {(i) => <ProblemRow issue={i()} />}
            </For>
          </Section>
        </Show>
        <Show when={did().length > 0}>
          <Section title="Alfred did">
            <For each={did()} by={(i) => i.id}>
              {(i) => <DidRow item={i()} />}
            </For>
          </Section>
        </Show>
        <Show when={messages().length > 0}>
          <Section title="Messages" count={unreadMessages().length}>
            <For each={messages()} by={(n) => n.notification_id}>
              {(n) => <MessageRow n={n()} />}
            </For>
          </Section>
        </Show>
        <Show when={isAdmin() && ideas().length > 0}>
          <Section title="Ideas">
            <For each={ideas()} by={(i) => i.id}>
              {(i) => <IdeaRow idea={i()} />}
            </For>
          </Section>
        </Show>
        <Show when={devices().length > 0}>
          <Section title="New devices" count={devices().length}>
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
                      Add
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
            <p class="font-medium">All clear</p>
            <p class="text-sm text-muted">Nothing needs you right now.</p>
          </div>
        </Show>
      </Drawer.Body>
    </Drawer.Content>
  );
}

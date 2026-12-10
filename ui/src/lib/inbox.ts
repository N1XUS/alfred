// The inbox (top-bar bell + sheet): persistent notifications from the hub store (`/api/notifications`), plus the
// attention sources the sheet gathers (approvals, repairs, brief, ideas, discovered devices; each has its own lib).
// Bell count = approvals + problems (repairs: errors / warnings) + unread messages; ideas and the brief don't nag.
import { computed, signal } from "@rivetjs/reactivity";
import { request } from "../api/client.ts";
import type { HubI18n } from "./i18n.ts";
import { approvals } from "./approvals.ts";
import { repairs } from "./repairs.ts";

export interface HubNotification {
  notification_id: string;
  title: string;
  message: string;
  created_at: string;
  read: boolean;
  /** hub | service | api | ai … */
  source: string;
  /** a UI route (`#/energy`) or a web link */
  link?: string;
  /** Message keys of title / message (core notifications; render with `hubText`). */
  i18n?: HubI18n;
}

interface NotificationsReport {
  notifications: HubNotification[];
  unread: number;
}

/** Newest first; null until first loaded. */
export const notifications = signal<HubNotification[] | null>(null);
export const unreadMessages = computed(() => (notifications() ?? []).filter((n) => !n.read));
/** Repairs worth a badge (errors and warnings; admins only, empty otherwise). */
export const problems = computed(() => (repairs()?.issues ?? []).filter((i) => i.severity !== "info"));
export const inboxCount = computed(() => approvals().length + problems().length + unreadMessages().length);
export const inboxOpen = signal(false);
/** Narrow screens get the inbox as a bottom sheet (set when it opens; Inbox.tsx follows the width while closed). */
export const COMPACT_QUERY = "(max-width: 767.98px)";
export const inboxCompact = signal(false);
/** The inbox has been opened once (Shell mounts it from then on, so closing can animate). */
export const inboxMounted = signal(false);
let returnFocusTo: string | null = null;

/** Open the inbox from a handler; `from` = id of the control that opened it (focus returns there on close). */
export function openInbox(from?: string): void {
  returnFocusTo = from ?? (document.activeElement instanceof HTMLElement && document.activeElement.id ? document.activeElement.id : null);
  inboxCompact.set(window.matchMedia(COMPACT_QUERY).matches);
  inboxMounted.set(true);
  inboxOpen.set(true);
}

/** After the inbox closed: put focus back on its trigger if the overlay left it nowhere (on <body>). */
export function restoreInboxFocus(): void {
  const el = returnFocusTo ? document.getElementById(returnFocusTo) : null;
  const a = document.activeElement;
  if (el && (!a || a === document.body)) el.focus({ preventScroll: true });
}

const enc = encodeURIComponent;
let inflight: Promise<void> | null = null;

function apply(r: NotificationsReport): void {
  notifications.set(Array.isArray(r?.notifications) ? r.notifications : []);
}

export function refreshNotifications(): Promise<void> {
  if (!inflight) {
    inflight = request<NotificationsReport>("notifications")
      .then(apply, () => {
        // older hub / signed out: keep the last list
      })
      .finally(() => {
        inflight = null;
      });
  }
  return inflight;
}

export async function dismissNotification(id: string): Promise<void> {
  notifications.update((l) => (l ?? []).filter((n) => n.notification_id !== id));
  apply(await request<NotificationsReport>(`notifications/${enc(id)}/dismiss`, { method: "POST" }));
}

export async function markNotificationRead(id: string): Promise<void> {
  notifications.update((l) => (l ?? []).map((n) => (n.notification_id === id ? { ...n, read: true } : n)));
  apply(await request<NotificationsReport>(`notifications/${enc(id)}/read`, { method: "POST" }));
}

export async function markAllNotificationsRead(): Promise<void> {
  notifications.update((l) => (l ?? []).map((n) => ({ ...n, read: true })));
  apply(await request<NotificationsReport>("notifications/read_all", { method: "POST" }));
}

export async function dismissAllNotifications(): Promise<void> {
  notifications.set([]);
  apply(await request<NotificationsReport>("notifications/dismiss_all", { method: "POST" }));
}

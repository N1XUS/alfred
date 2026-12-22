// i18n: strict
// Small shared building blocks used by every page.
//
// Form-control rule (product owner): controls placed on white / surface backgrounds (the main content panel, cards,
// modals, drawers, popovers) use the secondary variant of @rivetjs/ui: `variant={FIELD}` on input, textarea,
// textfield, input-group, native-select, checkbox, radio-group, … For components whose `variant` prop is not typed
// yet (NumberField, Select, SearchField, Autocomplete) add the class from `FIELD_CLASS` on the root instead.
// Tabs keep their default (pill) style; Buttons keep their own variants.
import { Icon } from "@rivetjs/kit/icon";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Card } from "@rivetjs/ui/card";
import { Chip } from "@rivetjs/ui/chip";
import { Disclosure } from "@rivetjs/ui/disclosure";
import { EmptyState } from "@rivetjs/ui/empty-state";
import { Modal, type ModalContentProps } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { CircleAlert, RefreshCw } from "lucide";
import { clientEffect } from "@rivetjs/runtime/dom";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { errorMessage } from "../api/client.ts";
import type { IconData } from "../lib/icons.ts";
import { isChunkLoadError, recoverFromChunkError } from "../lib/chunks.ts";
import { t } from "../lib/i18n.ts";
import { Snippet } from "./Snippet.tsx";

/** Two equal columns used by every Settings page, so panels line up from page to page. */
export const SETTINGS_GRID = "grid items-start gap-5 lg:grid-cols-2 [&>*]:min-w-0";

/** Variant of form controls on surfaces (see the rule at the top of this file). */
export const FIELD = "secondary" as const;
/** Secondary-variant classes for components without a typed `variant` prop. */
export const FIELD_CLASS = {
  numberField: "number-field--secondary",
  select: "select--secondary",
  searchField: "search-field--secondary",
  autocomplete: "autocomplete--secondary",
} as const;

export function PageHeader(props: { title: string; subtitle?: Content; actions?: Content }) {
  return (
    <header class="mb-7 flex flex-wrap items-end justify-between gap-3 pt-1">
      <div class="min-w-0">
        <h1 class="text-3xl font-semibold tracking-[-0.035em] text-foreground sm:text-4xl">{props.title}</h1>
        {props.subtitle && <p class="mt-1.5 text-[0.95rem] text-muted">{props.subtitle}</p>}
      </div>
      {props.actions && <div class="flex flex-wrap items-center gap-2">{props.actions}</div>}
    </header>
  );
}

export function SectionTitle(props: { title: Content; icon?: IconData; actions?: Content; count?: number }) {
  return (
    <div class="mb-3 flex items-center justify-between gap-2">
      <h2 class="flex items-center gap-2 text-sm font-semibold uppercase tracking-wide text-muted">
        {props.icon && <Icon icon={props.icon} size={16} />}
        <span>{props.title}</span>
        {props.count !== undefined && <span class="font-normal normal-case text-muted/70">· {props.count}</span>}
      </h2>
      {props.actions}
    </div>
  );
}

export function Loading(props: { label?: string }) {
  return (
    <div class="flex items-center justify-center gap-3 py-16 text-sm text-muted">
      <Spinner size="md" />
      <span>{props.label ?? t("common.status.loading")}</span>
    </div>
  );
}

export function LoadError(props: { message: string; onRetry?: () => void }) {
  return (
    // A solid card, not bare text: this often sits over busy backgrounds (the 3D house, maps).
    <EmptyState class="mx-auto my-8 max-w-md rounded-2xl border border-separator bg-surface/95 px-6 py-8 shadow-sm backdrop-blur">
      <EmptyState.Header>
        <EmptyState.Media variant="icon" class="mb-0 bg-danger/10 text-danger">
          <Icon icon={CircleAlert} size={24} />
        </EmptyState.Media>
        <EmptyState.Description class="text-foreground [overflow-wrap:anywhere]">{props.message}</EmptyState.Description>
      </EmptyState.Header>
      {props.onRetry && (
        <EmptyState.Content>
          <Button size="sm" variant="secondary" onPress={() => props.onRetry?.()}>
            <Icon icon={RefreshCw} size={14} />
            {t("common.action.retry")}
          </Button>
        </EmptyState.Content>
      )}
    </EmptyState>
  );
}

/** An empty list / nothing-yet state: icon, title, optional description and action, in a dashed outline. */
export function Empty(props: {
  icon: IconData;
  title: string;
  description?: Content;
  action?: Content;
  /** `sm` for an empty list inside a panel; `md` (default) for a whole page / section. */
  size?: "sm" | "md";
  class?: string;
}) {
  return (
    <EmptyState variant="outline" size={props.size ?? "md"} class={["border-separator", props.class].filter(Boolean).join(" ")}>
      <EmptyState.Header>
        <EmptyState.Media variant="icon" class="bg-surface-secondary text-muted">
          <Icon icon={props.icon} size={props.size === "sm" ? 18 : 22} />
        </EmptyState.Media>
        <EmptyState.Title>{props.title}</EmptyState.Title>
        {props.description && <EmptyState.Description>{props.description}</EmptyState.Description>}
      </EmptyState.Header>
      {props.action && <EmptyState.Content>{props.action}</EmptyState.Content>}
    </EmptyState>
  );
}

/** Classes of a Panel surface, for the rare element that must be one but cannot be a `Panel` (an `<a>`, a `<li>`). */
export const PANEL_CLASS = "rounded-2xl border border-separator bg-surface p-4 shadow-xs sm:p-5";

/**
 * A rounded surface panel: a ui `Card` with the app's panel border and padding. `title` (+ `icon`, `description`,
 * `actions`) renders the panel header; actions sit at the end and wrap under the title on narrow widths. Children keep
 * normal block flow unless `class` sets its own display (`flex …`, `grid …`).
 */
export function Panel(props: {
  children?: Content;
  class?: string;
  title?: Content;
  description?: Content;
  actions?: Content;
  icon?: IconData;
  id?: string;
}) {
  const own = props.class ?? "";
  const display = /(^|\s)(flex|grid|inline-flex|hidden)(\s|$)/.test(own) ? "" : "block";
  return (
    <Card
      id={props.id}
      render={(p) => <section {...p} />}
      class={[display, "[--r-card:var(--radius-2xl)] border border-separator p-4 shadow-xs sm:p-5", own].filter(Boolean).join(" ")}
    >
      {/* Each slot's getter is read once per change: JSX in a prop builds new nodes on every read. */}
      {() => {
        const title = props.title;
        if (title === undefined) return null;
        // Header-only panel (no children after it): no bottom gap.
        return untrack(() => (
        <div class="mb-3 flex flex-wrap items-start justify-between gap-x-3 gap-y-2 last:mb-0">
          <Card.Header class="min-w-0 flex-1 basis-56 self-center has-[>p]:self-start">
            <Card.Title render={(p) => <h2 {...p} />} class="flex items-center gap-2 text-base font-semibold leading-6">
              {props.icon && <Icon icon={props.icon} size={18} class="shrink-0 text-muted" />}
              {title}
            </Card.Title>
            {() => {
              const d = props.description;
              return d ? <Card.Description>{d}</Card.Description> : null;
            }}
          </Card.Header>
          {() => {
            const a = props.actions;
            return a ? <div class="flex shrink-0 flex-wrap items-center gap-2">{a}</div> : null;
          }}
        </div>
        ));
      }}
      {props.children}
    </Card>
  );
}

/**
 * A small "show more" disclosure (the kit `Disclosure`, in place of a native `<details>`): a quiet text trigger with a
 * chevron, the content below it. `summary` may hold extra inline content (a status dot, a date); `triggerClass` styles
 * the trigger row (text size / colour).
 */
export function More(props: { summary: Content; children?: Content; class?: string; triggerClass?: string; bodyClass?: string; defaultExpanded?: boolean }) {
  return (
    <Disclosure class={props.class} defaultExpanded={props.defaultExpanded}>
      <Disclosure.Heading>
        <Button
          slot="trigger"
          variant="ghost"
          size="sm"
          class={["-mx-1.5 h-auto min-h-0 w-fit max-w-[calc(100%+0.75rem)] justify-start gap-1.5 px-1.5 py-0.5 text-start text-xs font-medium text-muted", props.triggerClass]
            .filter(Boolean)
            .join(" ")}
        >
          {props.summary}
          <Disclosure.Indicator class="ms-0 size-3.5" />
        </Button>
      </Disclosure.Heading>
      <Disclosure.Content>
        <Disclosure.Body class={props.bodyClass ?? "pt-1.5"}>{props.children}</Disclosure.Body>
      </Disclosure.Content>
    </Disclosure>
  );
}

/**
 * Error view for a lazy module that failed to load. A stale chunk (new build deployed) triggers one
 * automatic reload; Retry always does a full reload, since a failed import is cached by the browser.
 */
export function LazyLoadError(props: { error: unknown; what?: string }) {
  clientEffect(() => {
    recoverFromChunkError(props.error);
  });
  const stale = isChunkLoadError(props.error);
  const detail = String((props.error as Error)?.message ?? props.error);
  return (
    <LoadError
      message={stale ? t("common.lazy.updated") : t("common.lazy.failed", { detail })}
      onRetry={() => location.reload()}
    />
  );
}

/** `lazyComponent` options: the given fallback plus the stale-chunk aware error view. */
/** `what` ("the inbox") only names the chunk in the console when it fails to load; the message shown is generic. */
export function lazyOptions(fallback: () => Content, what?: string) {
  return {
    fallback,
    error: (err: unknown) => {
      console.warn(`[lazy] could not load ${what ?? "a chunk"}`, err); // i18n-ignore
      return <LazyLoadError error={err} what={what} />;
    },
  };
}

/** Data loaded once on mount: `data` is null until the first answer, `error` the last failure ("" when none). */
export interface Load<T> {
  data: Signal<T | null>;
  error: Signal<string>;
  /** Fetch again; a failure keeps the previous data (unless `clear`). */
  reload: () => Promise<void>;
}

/**
 * Load `fetch()` (untracked) when the component mounts (component body only). `onLoad` sees each fresh value;
 * `clear` drops the old data while reloading (the loading view shows again).
 */
export function useLoad<T>(fetch: () => Promise<T>, opts: { onLoad?: (v: T) => void; clear?: boolean } = {}): Load<T> {
  const data = signal<T | null>(null);
  const error = signal("");
  // Only the newest request may land: a slow reply to an older reload must not overwrite a newer one.
  let seq = 0;
  const reload = async () => {
    const my = ++seq;
    if (opts.clear) data.set(null);
    error.set("");
    try {
      const v = await untrack(fetch);
      if (my !== seq) return;
      data.set(v);
      opts.onLoad?.(v);
    } catch (err) {
      if (my !== seq) return;
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void reload();
  });
  return { data, error, reload };
}

/**
 * Loading / error / empty / content views of a `useLoad`. A failed load shows `LoadError` (Retry reloads); with
 * `keepData` a failed reload keeps showing data already loaded unless it is empty. `empty` renders when
 * `isEmpty` (default: an empty array) holds. `children` gets the loaded value as an accessor.
 */
export function Loaded<T>(props: {
  of: Load<T>;
  label?: string;
  keepData?: boolean;
  isEmpty?: (v: T) => boolean;
  empty?: () => Content;
  children: (v: () => T) => Content;
}) {
  const isEmpty = (v: T) => (props.isEmpty ? props.isEmpty(v) : Array.isArray(v) && v.length === 0);
  const state = computed(() => {
    const v = props.of.data();
    const e = props.of.error();
    if (v === null) return e ? "error" : "loading";
    if (e && (!props.keepData || isEmpty(v))) return "error";
    return props.empty && isEmpty(v) ? "empty" : "ready";
  });
  const value = () => props.of.data() as T;
  return (
    <>
      {() => {
        const s = state();
        return untrack(() =>
          s === "error" ? (
            <LoadError message={props.of.error()} onRetry={() => void props.of.reload()} />
          ) : s === "loading" ? (
            <Loading label={props.label} />
          ) : s === "empty" ? (
            props.empty!()
          ) : (
            props.children(value)
          ),
        );
      }}
    </>
  );
}

/**
 * A modal form: heading, `children` as the body, and a Cancel + primary footer. `open` is the two-way signal;
 * the primary button shows `pending`, says `saveLabel` (default "Save") and calls `onSave`.
 */
export function FormDialog(props: {
  open: Signal<boolean>;
  title: Content;
  size?: ModalContentProps["size"];
  placement?: ModalContentProps["placement"];
  scroll?: ModalContentProps["scroll"];
  saveLabel?: Content;
  /** Icon before the save label. */
  saveIcon?: IconData;
  pending?: boolean;
  isDisabled?: boolean;
  /** Danger-styled primary button (destructive confirmations). */
  danger?: boolean;
  cancelVariant?: "secondary" | "tertiary";
  onSave: () => void;
  children?: Content;
}) {
  return (
    <Modal.Content isOpen={props.open} size={props.size} placement={props.placement} scroll={props.scroll}>
      <Modal.Header>
        <Modal.Heading>{props.title}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>{props.children}</Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant={props.cancelVariant ?? "secondary"}>
          {t("common.action.cancel")}
        </Button>
        <Button variant={props.danger ? "danger" : "primary"} isPending={props.pending} isDisabled={props.isDisabled} onPress={() => props.onSave()}>
          {props.saveIcon && <Icon icon={props.saveIcon} size={14} />}
          {props.saveLabel ?? t("common.action.save")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

/** A secret shown once (new token, key): a "copy it now" warning and the value, selectable in one click. */
export function SecretReveal(props: { value: string; note: Content }) {
  return (
    <>
      <Alert status="warning" class="mb-3">
        <Alert.Indicator />
        <Alert.Content>
          <Alert.Description>{props.note}</Alert.Description>
        </Alert.Content>
      </Alert>
      <Snippet code={() => props.value} label={t("common.secret")} copy wrap />
    </>
  );
}

/** Colour of a status chip / dot. */
export type Tone = "success" | "danger" | "warning" | "accent" | "default";
/** Status value → its tone, or its label and tone. */
export type StatusMap = Record<string, Tone | { label: string; tone: Tone }>;

/** Tone of `value` in `map` ("default" when unknown). */
export function toneOf(map: StatusMap, value: string): Tone {
  const e = map[value];
  return !e ? "default" : typeof e === "string" ? e : e.tone;
}

/** A small soft chip for a status value, coloured and labelled from `map` (label falls back to the value). */
export function StatusChip(props: { map: StatusMap; value: string; label?: string; children?: Content }) {
  const text = () => {
    const e = props.map[props.value];
    return props.label ?? (e && typeof e === "object" ? e.label : props.value);
  };
  return (
    <Chip size="sm" variant="soft" color={toneOf(props.map, props.value)}>
      {props.children}
      {text()}
    </Chip>
  );
}

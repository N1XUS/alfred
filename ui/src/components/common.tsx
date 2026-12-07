// Small shared building blocks used by every page.
//
// Form-control rule (product owner): controls placed on white / surface backgrounds (the main content panel, cards,
// modals, drawers, popovers) use the secondary variant of @rivetjs/ui: `variant={FIELD}` on input, textarea,
// textfield, input-group, native-select, checkbox, radio-group, … For components whose `variant` prop is not typed
// yet (NumberField, Select, SearchField, Autocomplete) add the class from `FIELD_CLASS` on the root instead.
// Tabs keep their default (pill) style; Buttons keep their own variants.
import { Icon } from "@rivetjs/kit/icon";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Button } from "@rivetjs/ui/button";
import { EmptyState } from "@rivetjs/ui/empty-state";
import { Spinner } from "@rivetjs/ui/spinner";
import { CircleAlert, RefreshCw } from "lucide";
import { clientEffect } from "@rivetjs/runtime/dom";
import type { IconData } from "../lib/icons.ts";
import { isChunkLoadError, recoverFromChunkError } from "../lib/chunks.ts";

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
      <span>{props.label ?? "Loading…"}</span>
    </div>
  );
}

export function LoadError(props: { message: string; onRetry?: () => void }) {
  return (
    <EmptyState class="flex flex-col items-center gap-3 py-12">
      <Icon icon={CircleAlert} size={28} class="text-danger" />
      <p class="max-w-md text-center text-sm">{props.message}</p>
      {props.onRetry && (
        <Button size="sm" variant="secondary" onPress={() => props.onRetry?.()}>
          <Icon icon={RefreshCw} size={14} />
          Retry
        </Button>
      )}
    </EmptyState>
  );
}

export function Empty(props: { icon: IconData; title: string; description?: string; action?: Content }) {
  return (
    <EmptyState class="flex flex-col items-center gap-2 rounded-2xl border border-dashed border-separator py-12 text-center">
      <div class="mb-1 flex size-12 items-center justify-center rounded-full bg-surface-secondary text-muted">
        <Icon icon={props.icon} size={22} />
      </div>
      <p class="font-medium text-foreground">{props.title}</p>
      {props.description && <p class="max-w-sm text-sm text-muted">{props.description}</p>}
      {props.action && <div class="mt-2">{props.action}</div>}
    </EmptyState>
  );
}

/** A rounded surface panel. */
export function Panel(props: { children?: Content; class?: string }) {
  return <section class={["rounded-2xl border border-separator bg-surface p-4 shadow-xs sm:p-5", props.class]}>{props.children}</section>;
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
      message={stale ? `Alfred was updated and ${props.what ?? "this page"} needs a reload to load.` : `Could not load ${props.what ?? "this page"}: ${detail}`}
      onRetry={() => location.reload()}
    />
  );
}

/** `lazyComponent` options: the given fallback plus the stale-chunk aware error view. */
export function lazyOptions(fallback: () => Content, what?: string) {
  return {
    fallback,
    error: (err: unknown) => <LazyLoadError error={err} what={what} />,
  };
}

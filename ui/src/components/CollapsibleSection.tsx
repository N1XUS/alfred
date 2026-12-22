// i18n: strict
// A bordered section that folds open: a full-width trigger with a title and a one-line hint (often a summary of
// what is inside), on the kit Accordion (surface variant). Used for optional settings groups in panels and dialogs.
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Accordion } from "@rivetjs/ui/accordion";

const ITEM = "section";

export function CollapsibleSection(props: {
  title: Content;
  /** Second line under the title (muted); may be long, it wraps. */
  hint?: Content;
  /** Two-way open state; leave out for an uncontrolled section (closed at first unless `defaultExpanded`). */
  isExpanded?: Signal<boolean>;
  defaultExpanded?: boolean;
  class?: string;
  /** Classes of the body (layout of the content; default a column with gap-4). */
  bodyClass?: string;
  children?: Content;
}) {
  // Inside an Accordion the group owns the open state (an item's own `isExpanded` is ignored), so the section drives
  // the group's `expandedKeys` from one signal and writes it back on toggles: two-way with `isExpanded`.
  const open = untrack(() => props.isExpanded) ?? signal(!!untrack(() => props.defaultExpanded));
  return (
    <Accordion
      variant="surface"
      class={["border border-separator", props.class].filter(Boolean).join(" ")}
      expandedKeys={() => new Set(open() ? [ITEM] : [])}
      onExpandedChange={(keys) => open.set(keys.has(ITEM))}
    >
      <Accordion.Item id={ITEM}>
        <Accordion.Heading>
          <Accordion.Trigger>
            <span class="flex min-w-0 flex-col items-start gap-0.5 text-start">
              <span class="font-medium text-foreground">{props.title}</span>
              {() => (props.hint ? <span class="text-xs font-normal text-muted">{props.hint}</span> : null)}
            </span>
            <Accordion.Indicator />
          </Accordion.Trigger>
        </Accordion.Heading>
        <Accordion.Panel>
          <Accordion.Body class={["text-foreground", props.bodyClass ?? "flex flex-col gap-4"].join(" ")}>{props.children}</Accordion.Body>
        </Accordion.Panel>
      </Accordion.Item>
    </Accordion>
  );
}

import { Tooltip } from "@rivetjs/ui/tooltip";
import type { Content } from "@rivetjs/runtime/jsx-runtime";

type Placement = "top" | "bottom" | "left" | "right" | "start" | "end";

/**
 * Hover / focus tooltip for an icon-only control. The child must be a single focusable
 * `@rivetjs/ui` `Button` (it picks up the trigger through `FocusableContext`).
 *
 * `<Tip label="Delete automation"><Button isIconOnly aria-label="Delete automation">…</Button></Tip>`
 */
export function Tip(props: { label: string; placement?: Placement; children: Content }) {
  return (
    <Tooltip delay={500} closeDelay={100}>
      {props.children}
      <Tooltip.Content placement={props.placement ?? "top"}>{props.label}</Tooltip.Content>
    </Tooltip>
  );
}

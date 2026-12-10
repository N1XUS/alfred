// i18n: strict
// `heading` dashboard card: a section title (large, or a small label with `heading_style: "subtitle"`) with optional
// entity chips beside it (same renderer as the view's badges row).
import { Icon } from "@rivetjs/kit/icon";
import type { DashboardCard } from "../../api/types.ts";
import { t } from "../../lib/i18n.ts";
import { namedIcon } from "../../lib/icons.ts";
import { BadgeRow } from "./EntityChip.tsx";

export function HeadingCard(props: { card: DashboardCard }) {
  const icon = () => namedIcon(props.card.icon);
  const chips = () => props.card.badges ?? props.card.entities ?? [];
  return (
    <div class="col-span-full flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-0.5 pt-2">
      {props.card.heading_style === "subtitle" ? (
        <h3 class="flex min-w-0 items-center gap-2 text-sm font-semibold uppercase tracking-wide text-muted">
          {icon() && <Icon icon={icon()!} size={14} class="shrink-0" />}
          <span class="truncate">{props.card.title || t("dashboards.heading.untitled")}</span>
        </h3>
      ) : (
        <h2 class="font-display flex min-w-0 items-center gap-2.5 text-[1.375rem] font-semibold tracking-[-0.025em] text-foreground">
          {icon() && <Icon icon={icon()!} size={20} class="shrink-0 text-muted" />}
          <span class="truncate">{props.card.title || t("dashboards.heading.untitled")}</span>
        </h2>
      )}
      <BadgeRow badges={chips()} />
    </div>
  );
}

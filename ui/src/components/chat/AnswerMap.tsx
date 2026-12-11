// i18n: strict
// Location answer card (lazy chunk): a small map of the people asked about (LiveMap: street tiles only when an
// admin enabled them, else the offline grid) and where each one is in words.
import { computed } from "@rivetjs/reactivity";
import { allStates } from "../../api/ws.ts";
import { peopleOf } from "../../lib/mapItems.ts";
import { t } from "../../lib/i18n.ts";
import { LiveMap, whereText } from "../map/LiveMap.tsx";
import { openEntity } from "../entityDialog.ts";
import { CARD } from "./AnswerCards.tsx";

export function AnswerMap(props: { entityIds: string[] }) {
  const people = computed(() => peopleOf(allStates(), props.entityIds).filter((p) => p.kind === "person" || props.entityIds.includes(p.entityId)));
  const located = computed(() => people().some((p) => p.lat !== null && p.lon !== null));
  return (
    <div class={[CARD, "overflow-hidden rounded-2xl border border-separator bg-surface"]}>
      {located() && <LiveMap entities={props.entityIds} class="h-40 w-full" label={t("chat.cards.map_label")} />}
      <ul class="flex flex-col gap-0.5 px-3 py-2">
        {people().map((p) => (
          <li class="flex items-baseline justify-between gap-2 text-sm">
            <button type="button" class="min-w-0 truncate text-start font-medium text-foreground hover:underline" onClick={() => openEntity(p.entityId)}>
              {p.name}
            </button>
            <span class="shrink-0 text-muted">{whereText(p)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

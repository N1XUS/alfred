// i18n: strict
// Chart answer card (lazy chunk): `get_history` → HistoryChart over the last `hours`, `get_statistics` →
// StatisticsChart over start..end (the 5-minute tier is picked by StatisticsChart for short hourly ranges).
// One small chart per entity (at most two); the title opens the entity dialog.
import type { AnswerHint } from "../../api/hints.ts";
import type { StatPeriod } from "../../api/types.ts";
import { entityName } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { HistoryChart } from "../HistoryChart.tsx";
import { StatisticsChart } from "../StatisticsChart.tsx";
import { openEntity } from "../entityDialog.ts";
import { gone, Gone, CARD } from "./AnswerCards.tsx";

const MAX_SERIES = 2;

type ChartHint = Extract<AnswerHint, { kind: "chart" }>;

export function AnswerChart(props: { hint: ChartHint }) {
  const h = props.hint;
  return (
    <div class="flex flex-col gap-2">
      {h.entity_ids.slice(0, MAX_SERIES).map((id) => (
        <Series hint={h} entityId={id} />
      ))}
    </div>
  );
}

function Series(props: { hint: ChartHint; entityId: string }) {
  const st = entity(props.entityId);
  const unit = () => {
    const u = st()?.attributes.unit_of_measurement;
    return typeof u === "string" ? u : undefined;
  };
  const h = props.hint;
  return (
    <>
      {() =>
        gone(props.entityId) ? (
          <Gone name={props.entityId} />
        ) : (
          <div class={[CARD, "rounded-2xl border border-separator bg-surface p-3"]}>
            <button type="button" class="mb-1 block max-w-full truncate text-start text-sm font-medium text-foreground hover:underline" onClick={() => openEntity(props.entityId)}>
              {entityName(props.entityId, st())}
            </button>
            {h.source === "history" ? (
              <HistoryChart entityId={props.entityId} hours={h.hours} height={140} unit={unit()} />
            ) : (
              <StatisticsChart
                entityId={props.entityId}
                start={Date.parse(h.start)}
                end={Date.parse(h.end)}
                period={(h.period === "5minute" ? "hour" : h.period) as StatPeriod}
                height={150}
                unit={unit()}
              />
            )}
          </div>
        )
      }
    </>
  );
}

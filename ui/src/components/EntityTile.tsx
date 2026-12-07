// Dashboard tile for one entity. Rendering goes through the widget registry (src/widgets): the entity's chosen
// default widget, or the domain default (the classic tile: icon, name, state and a quick control).
import type { Dict } from "../api/types.ts";
import type { WidgetSize } from "../widgets/types.ts";
import { EntityWidget } from "../widgets/WidgetHost.tsx";

export function EntityTile(props: { entityId: string; widget?: string; size?: WidgetSize; options?: Dict }) {
  return <EntityWidget entityId={props.entityId} widget={props.widget} size={props.size} options={props.options} />;
}

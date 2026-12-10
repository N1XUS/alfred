// i18n: strict
// Dashboard card "Heating" (bound to select.heating_mode): the glass header plus compact room tiles.
import { clientEffect } from "@rivetjs/runtime/dom";
import { watchHeating } from "../../api/heating.ts";
import { HeatingHeader } from "../../components/heating/Header.tsx";
import { HeatingTiles } from "../../components/heating/Tiles.tsx";
import { WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

export function HeatingOverview(props: WidgetProps) {
  clientEffect(() => (props.preview ? undefined : watchHeating()));
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="heating.overview" class="gap-3 bg-transparent p-2">
      <HeatingHeader compact={props.size !== "large"} />
      {props.size !== "small" && <HeatingTiles compact />}
    </WidgetFrame>
  );
}

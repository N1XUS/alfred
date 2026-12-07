// Heating page: deliberately light. The 3D house (HouseView) is the main view; the glass header and room tiles
// below are the fallback when no house plan exists. Configuration happens through the assistant.
import { clientEffect } from "@rivetjs/runtime/dom";
import { watchHeating } from "../api/heating.ts";
import { HeatingHeader } from "../components/heating/Header.tsx";
import { HeatingTiles } from "../components/heating/Tiles.tsx";
import { HouseView } from "../components/house/HouseView.tsx";

export function Heating() {
  clientEffect(() => watchHeating());
  return (
    <div class="mx-auto flex w-full max-w-6xl flex-col gap-5 p-4 sm:p-6">
      <HouseView tiles={false} />
      <HeatingHeader />
      <HeatingTiles />
    </div>
  );
}

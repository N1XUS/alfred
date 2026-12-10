// i18n: strict
// Widget components: light ones are bundled with the dashboard, heavy ones (dial, color wheel, charts) are lazy chunks.
import { lazyComponent } from "@rivetjs/runtime/dom";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { lazyOptions } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";

export { TileWidget } from "./generic/Tile.tsx";
export { ClimateGauge } from "./climate/Gauge.tsx";
export { SensorBigIcon } from "./sensor/BigIcon.tsx";
export { SensorGauge } from "./sensor/Gauge.tsx";
export { BinaryIconCard } from "./binary/IconCard.tsx";
export { CoverPosition, CoverTilt } from "./cover/Cover.tsx";
export { FanFull } from "./fan/Fan.tsx";
export { MediaFull } from "./media/Media.tsx";
export { LockButtonWidget, NumberInputWidget, NumberStepper, SelectButtons } from "./misc/Misc.tsx";
export { RemoteButtons } from "./remote/Remote.tsx";
export { WeatherForecast } from "./weather/Forecast.tsx";
export { TimerWidget } from "./helpers/Timer.tsx";
export { AlarmWidget } from "./helpers/Alarm.tsx";
export { TodoWidget } from "./helpers/Todo.tsx";
export { CalendarWidget } from "./helpers/Calendar.tsx";
export { VacuumWidget } from "./helpers/Vacuum.tsx";
export { EventWidget, HumidifierWidget, ImageWidget, LawnMowerWidget, WaterHeaterWidget } from "./helpers/Appliances.tsx";
export { UpdateWidget, ValveWidget } from "./helpers/Misc.tsx";

// `what` only names the chunk in the console.
const card = (h: string) => lazyOptions(() => <Skeleton class={`h-full w-full rounded-2xl ${h}`} />, "this widget"); // i18n-ignore

export const ClimateDial = lazyComponent(
  () => import("./climate/Dial.tsx"),
  (m) => chunkLoaded(m).ClimateDial,
  card("min-h-[18rem]"),
);
export const LightColor = lazyComponent(
  () => import("./light/Light.tsx"),
  (m) => chunkLoaded(m).LightColor,
  card("min-h-[8.5rem]"),
);
export const SensorSparkline = lazyComponent(
  () => import("./sensor/Sparkline.tsx"),
  (m) => chunkLoaded(m).SensorSparkline,
  card("min-h-[8.5rem]"),
);
export const SensorGraph = lazyComponent(
  () => import("./sensor/Sparkline.tsx"),
  (m) => chunkLoaded(m).SensorGraph,
  card("min-h-[12rem]"),
);

const panel = lazyOptions(() => <Skeleton class="h-72 w-full rounded-2xl" />, "these controls"); // i18n-ignore
/** Detail-dialog panels (lazy: they pull in the dial / color wheel). */
export const ThermostatPanel = lazyComponent(
  () => import("./climate/Panel.tsx"),
  (m) => chunkLoaded(m).ThermostatPanel,
  panel,
);
export const LightPanel = lazyComponent(
  () => import("./light/Light.tsx"),
  (m) => chunkLoaded(m).LightPanel,
  panel,
);
export const HeatingOverview = lazyComponent(
  () => import("./heating/Overview.tsx"),
  (m) => chunkLoaded(m).HeatingOverview,
  card("min-h-[18rem]"),
);

// i18n: strict
// Camera widgets / panel entry points for the registry and the entity dialog. The snapshot tile is light and bundled;
// the live player and the live-view sheet are lazy chunks.
import { lazyComponent } from "@rivetjs/runtime/dom";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { lazyOptions } from "../../components/common.tsx";
import { chunkLoaded } from "../../lib/chunks.ts";

export { CameraSnapshotWidget } from "./Snapshot.tsx";

// `what` only names the chunk in the console.
const card = (h: string) => lazyOptions(() => <Skeleton class={`h-full w-full rounded-2xl ${h}`} />, "this widget"); // i18n-ignore

export const CameraLiveWidget = lazyComponent(
  () => import("./CameraView.tsx"),
  (m) => chunkLoaded(m).CameraLiveWidget,
  card("min-h-[8.5rem]"),
);
/** Live-view sheet for `camera.*`: player (with PTZ), on/off, motion detection, snapshot. */
export const CameraPanel = lazyComponent(
  () => import("./Panel.tsx"),
  (m) => chunkLoaded(m).CameraPanel,
  lazyOptions(() => <Skeleton class="aspect-video w-full rounded-xl" />, "the camera"), // i18n-ignore
);

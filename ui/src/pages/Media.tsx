// Media page (Advanced → Views): the shared media browser over every media source, with "Play on…" any player.
import { MediaBrowser } from "../components/MediaBrowser.tsx";
import { PageHeader } from "../components/common.tsx";

export function Media() {
  return (
    <div class="flex min-h-[70vh] flex-col">
      <PageHeader title="Media" subtitle="Browse local folders, servers and players, and play on any speaker or screen." />
      <MediaBrowser class="flex-1" />
    </div>
  );
}

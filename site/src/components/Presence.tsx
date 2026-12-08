import { Icon } from "@rivetjs/kit/icon";
import { User } from "lucide";

type Room = { area: string; name: string; temp: string; home?: boolean };
const rooms: Room[] = [
  { area: "living", name: "Living room", temp: "21.0°", home: true },
  { area: "kitchen", name: "Kitchen", temp: "20.4°" },
  { area: "office", name: "Office", temp: "20.8°", home: true },
  { area: "hall", name: "Hallway", temp: "19.2°" },
  { area: "bath", name: "Bathroom", temp: "21.5°" },
  { area: "bed", name: "Bedroom", temp: "18.0°" },
  { area: "kids", name: "Kids' room", temp: "18.5°" },
];

/**
 * Chapter "Knows who's home": an illustrated floor plan (HTML) whose rooms arrive one by one on scroll;
 * occupied rooms glow warm. Illustration, not a screenshot.
 */
export function Presence() {
  return (
    <section id="presence" class="chapter bg-tint">
      <div class="wrap">
        <div class="flex flex-col gap-8 md:flex-row md:items-end md:justify-between">
          <h2 class="t-h2 ink max-w-[10ch]">Knows who's home.</h2>
          <p class="t-lead md:mb-2 md:max-w-[26rem]">
            Your router tells Alfred who is in. Wi-Fi sensing tells it which room. When the last person leaves, the house turns down.
          </p>
        </div>

        <figure class="mt-12 sm:mt-16" aria-label="Illustrated floor plan: two people home, in the living room and the office">
          <p class="mb-4 flex items-center gap-2.5 text-sm font-medium">
            <span class="live-dot" aria-hidden="true" />2 people home
          </p>
          <div class="plan">
            {rooms.map((room, i) => (
              <div class={["room", room.home && "room--home"]} style={{ "grid-area": room.area, "--i": i }}>
                <span class="room__name">{room.name}</span>
                <span class="room__temp">{room.temp}</span>
                {room.home ? (
                  <span class="room__who" title="Someone is here">
                    <Icon icon={User} size={15} />
                  </span>
                ) : null}
              </div>
            ))}
          </div>
        </figure>
      </div>
    </section>
  );
}

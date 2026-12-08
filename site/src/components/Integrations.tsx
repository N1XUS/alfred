const integrations = [
  "Zigbee2MQTT",
  "Matter",
  "Z-Wave JS",
  "Shelly",
  "Tuya (local)",
  "Philips Hue",
  "ESPHome",
  "MQTT",
  "Tasmota",
  "Sonos",
  "Google Cast",
  "Apple TV",
  "LG TVs",
  "Samsung TVs",
  "Plex",
  "Jellyfin",
  "Spotify",
  "Frigate",
  "Xiaomi routers",
  "Yeelight",
  "LIFX",
  "Nanoleaf",
  "WLED",
  "TP-Link",
];

/** "Works with what you have": one compact cloud of names, no logos. */
export function Integrations() {
  return (
    <section id="integrations" class="chapter">
      <div class="wrap max-w-5xl text-center">
        <h2 class="t-h2 ink">Works with what you have.</h2>
        <p class="t-lead mx-auto mt-6">
          Keep your lights, plugs, speakers and sensors. Alfred talks to them directly, mostly over your local network.
        </p>
      </div>
      <div class="mt-14 flex flex-col gap-1.5" role="group" aria-label="Integrations">
        {[integrations.slice(0, 12), integrations.slice(12)].map((row, r) => (
          <div class="marquee">
            <ul class={["drift", r === 1 && "drift--r", "mx-auto"]}>
              {row.map((name) => (
                <li class="pill">{name}</li>
              ))}
              {r === 1 ? <li class="pill pill--quiet">and plugins in any language</li> : null}
            </ul>
          </div>
        ))}
      </div>
    </section>
  );
}

import { Icon } from "@rivetjs/kit/icon";
import { Moon, Sun } from "lucide";
import { Tabs } from "@rivetjs/ui/tabs";
import { Picture } from "./Picture.tsx";

/** Chapter "Your house, in 3D": the one dark band, in the hub's neon-night theme, with a night / day switch. */
export function House() {
  return (
    <section id="house" class="dark chapter expand bg-background text-foreground" style={{ "--seam": "var(--seam-tint)", "--band": "var(--background)" }}>
      <div class="wrap">
        <div class="flex flex-col gap-8 md:flex-row md:items-end md:justify-between">
          <h2 class="t-h2 ink max-w-[9ch]">Your house, in 3D.</h2>
          <p class="t-lead md:mb-2 md:max-w-[24rem]">Rooms, temperatures, devices and heating, drawn where they really are. Live.</p>
        </div>

        <Tabs class="mt-12 sm:mt-16" defaultSelectedKey="night">
          <div class="w-fit">
            <Tabs.List aria-label="Theme">
              <Tabs.Tab id="night">
                <Icon icon={Moon} size={15} class="me-1.5" />
                Night
              </Tabs.Tab>
              <Tabs.Tab id="day">
                <Icon icon={Sun} size={15} class="me-1.5" />
                Day
              </Tabs.Tab>
            </Tabs.List>
          </div>
          <Tabs.Panel id="night" class="tilt-wrap mt-6">
            <div class="frame tilt">
              <Picture
                name="home-dark"
                sizes="(min-width: 1200px) 1152px, 92vw"
                alt="Alfred home screen in the dark theme: a glowing wireframe model of the ground floor with room temperatures."
              />
            </div>
          </Tabs.Panel>
          <Tabs.Panel id="day" class="mt-6">
            {() => (
              <div class="frame swap-in">
                <Picture
                  name="room-light"
                  sizes="(min-width: 1200px) 1152px, 92vw"
                  alt="Alfred in the light theme, zoomed into the entrance: a room card shows 19.6°, its target and a one-hour boost."
                />
              </div>
            )}
          </Tabs.Panel>
        </Tabs>
      </div>
    </section>
  );
}

// Settings › General: home name, location, time zone, units, appearance and your account.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Avatar } from "@rivetjs/ui/avatar";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Save } from "lucide";
import { api } from "../../api/client.ts";
import { attempt, config, displayName, isAdmin, user } from "../../api/store.ts";
import { Panel, FIELD } from "../../components/common.tsx";
import { Pick } from "../../components/Pick.tsx";
import { LocateButton } from "../../components/LocateButton.tsx";
import { TimeZonePicker } from "../../components/TimeZonePicker.tsx";
import { setTheme, theme } from "../../lib/theme.ts";
import { AdminOnly } from "./AdminOnly.tsx";

export function GeneralSection() {
  const c = untrack(config);
  const name = signal(c?.location_name ?? "");
  const lat = signal(c ? String(c.latitude) : "");
  const lon = signal(c ? String(c.longitude) : "");
  const elevation = signal(c ? String(c.elevation) : "");
  const tz = signal(c?.time_zone ?? "UTC");
  const units = signal<string>(c?.unit_system ?? "metric");
  const saving = signal(false);
  const themeKey = signal<string | number | null>(untrack(theme));

  // The config may arrive after the page opens: fill the form once it does (never over the user's typing).
  let filled = !!c;
  clientEffect(() => {
    const cfg = config();
    if (!cfg || filled) return;
    filled = true;
    name.set(cfg.location_name ?? "");
    lat.set(String(cfg.latitude));
    lon.set(String(cfg.longitude));
    elevation.set(String(cfg.elevation));
    tz.set(cfg.time_zone ?? "UTC");
    units.set(cfg.unit_system ?? "metric");
  });

  clientEffect(() => {
    const k = themeKey();
    if (k) setTheme(String(k) as "system" | "light" | "dark");
  });

  const save = async () => {
    // Saving before the config loaded would reset the home to the empty form.
    if (!config()) return;
    const la = Number(lat());
    const lo = Number(lon());
    if (!lat().trim() || !lon().trim()) {
      toast.danger("Enter the latitude and longitude");
      return;
    }
    if (
      !Number.isFinite(la) ||
      la < -90 ||
      la > 90 ||
      !Number.isFinite(lo) ||
      lo < -180 ||
      lo > 180
    ) {
      toast.danger("Latitude / longitude are out of range");
      return;
    }
    const next = await attempt(
      () =>
        api.patchConfig({
          location_name: name().trim(),
          latitude: la,
          longitude: lo,
          elevation: Number(elevation()) || 0,
          time_zone: tz(),
          unit_system: units() as "metric" | "imperial",
        }),
      "Could not save settings",
      "Settings saved",
      saving,
    );
    if (next) config.set(next);
  };

  return (
    <div class="grid gap-5 lg:grid-cols-[2fr_1fr]">
      <Panel>
        <h2 class="mb-4 font-semibold">Home</h2>
        {!isAdmin() && <AdminOnly />}
        <div class="grid gap-4 sm:grid-cols-2">
          <div class="sm:col-span-2">
            <TextField
              variant={FIELD}
              label="Name"
              value={name}
              placeholder="Home"
            />
          </div>
          <TextField
            variant={FIELD}
            label="Latitude"
            value={lat}
            inputMode="decimal"
          />
          <TextField
            variant={FIELD}
            label="Longitude"
            value={lon}
            inputMode="decimal"
          />
          <TextField
            variant={FIELD}
            label="Elevation (m)"
            value={elevation}
            inputMode="numeric"
          />
          <div class="flex items-end">
            <LocateButton lat={lat} lon={lon} />
          </div>
          <TimeZonePicker value={tz} />
          <Pick
            label="Units"
            items={[
              { value: "metric", label: "Metric (°C, km)" },
              { value: "imperial", label: "Imperial (°F, mi)" },
            ]}
            value={units}
          />
        </div>
        <div class="mt-5 flex items-center gap-3">
          <Button
            variant="primary"
            isPending={saving()}
            isDisabled={!isAdmin() || !config()}
            onPress={save}
          >
            <Icon icon={Save} size={16} />
            Save
          </Button>
          {() =>
            config() ? null : (
              <span class="text-xs text-muted">
                Waiting for the hub's settings…
              </span>
            )
          }
        </div>
      </Panel>
      <div class="flex flex-col gap-5">
        <Panel>
          <h2 class="mb-1 font-semibold">Appearance</h2>
          <p class="mb-3 text-sm text-muted">Stored on this device.</p>
          <Segment aria-label="Theme" selectedKey={themeKey}>
            <Segment.Item id="system">System</Segment.Item>
            <Segment.Item id="light">Light</Segment.Item>
            <Segment.Item id="dark">Dark</Segment.Item>
          </Segment>
        </Panel>
        <Panel>
          <h2 class="mb-3 font-semibold">Your account</h2>
          <div class="flex items-center gap-3">
            <Avatar size="md">
              <Avatar.Fallback>
                {(displayName() || "?").slice(0, 2).toUpperCase()}
              </Avatar.Fallback>
            </Avatar>
            <div class="min-w-0">
              <p class="truncate font-medium">
                {displayName() || user()?.username}
              </p>
              <p class="truncate text-xs text-muted">
                @{user()?.username}
                {user()?.is_admin ? " · Administrator" : ""}
              </p>
            </div>
          </div>
        </Panel>
      </div>
    </div>
  );
}

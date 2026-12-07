# rpi-gpio (Rust)

Raspberry Pi GPIO pins as entities: outputs → `switch`, inputs → `binary_sensor` (polled, publishes on change). Built on `crates/alfred-plugin`.

- Linux sysfs GPIO (`/sys/class/gpio`) — pure Rust, no C deps, cross-compiles cleanly. GPIO number offset auto-detected (`pinctrl-bcm*` / `pinctrl-rp1` chip; Pi kernels ≥ 6.6 use base 512) or set `chip_base`.
- Pins unexported on shutdown.
- `simulate: true` (automatic when `/sys/class/gpio` is missing) keeps pins in memory → develop/test on any machine.
- Character-device API (`/dev/gpiochipN`) would need ioctls (`gpio-cdev` crate); sysfs is enough for an example and still enabled on Raspberry Pi OS. Swap `Backend` for `gpio-cdev` if your kernel lacks `CONFIG_GPIO_SYSFS`.

Services:
- `switch.turn_on` / `turn_off` / `toggle` on output entities
- `rpi_gpio.simulate_input` `{ pin, value }` — simulation mode only

Config:

```json
{
  "pins": [
    { "pin": 17, "mode": "output", "name": "Relay", "initial": "off" },
    { "pin": 27, "mode": "input",  "name": "Front door", "device_class": "door", "invert": true }
  ],
  "poll_interval_ms": 100,
  "chip_base": null,
  "simulate": false
}
```

`invert` = active-low. Pin numbers are BCM numbers. Pull-ups are not configurable via sysfs — use `raspi-gpio`/`pinctrl` or `/boot/config.txt` (`gpio=27=ip,pu`).

The hub user needs write access to `/sys/class/gpio` (member of group `gpio` on Raspberry Pi OS).

## Build

Standalone crate (own `[workspace]`), not part of the hub workspace:

```sh
cd plugins/examples/rpi-gpio
cargo build                                     # dev binary → command fallback
rustup target add armv7-unknown-linux-gnueabihf aarch64-unknown-linux-gnu
# cross linkers: e.g. `cargo zigbuild` or `cross`
cargo zigbuild --release --target armv7-unknown-linux-gnueabihf
cargo zigbuild --release --target aarch64-unknown-linux-gnu
mkdir -p bin
cp target/armv7-unknown-linux-gnueabihf/release/alfred-rpi-gpio bin/alfred-rpi-gpio-armv7
cp target/aarch64-unknown-linux-gnu/release/alfred-rpi-gpio bin/alfred-rpi-gpio-arm64
```

`plugin.toml` picks `bin/…` via `[command_by_arch]` (`arm` = 32-bit Pi OS, `aarch64` = 64-bit).

## Try it (no Pi needed)

```sh
cargo build --manifest-path plugins/examples/rpi-gpio/Cargo.toml
python3 sdk/testing/fake_hub.py plugins/examples/rpi-gpio \
  -c '{"simulate": true, "pins": [{"pin": 17, "mode": "output", "name": "Relay"}, {"pin": 27, "mode": "input", "name": "Front door", "invert": true}]}' \
  -e 'wait-entities 2' -e 'call switch.turn_on switch.relay' \
  -e 'call rpi_gpio.simulate_input {"pin": 27, "value": false}' -e 'wait binary_sensor.front_door on' -e 'states'
```

(The fake hub falls back from a missing `command_by_arch` binary to `command`.)

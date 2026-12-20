# Alfred

**A smart home hub that runs itself, privately, on a Raspberry Pi as old as the Pi 2.**

Describe your home in a few answers and Alfred builds it: rooms, a 3D house you can tap, devices in the right places and the first automations. After that you ask for things in plain words, or not at all.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/home-dark.jpg">
  <img src="docs/images/home-light.jpg" alt="Alfred's home screen: a 3D model of the ground floor with each room's temperature, the lights that are on, and a box to ask Alfred anything">
</picture>

> **Early days.** Alfred runs in its author's home and has not had its first public release yet, so for now you build it yourself or use Docker. Expect rough edges, and please [report them](https://github.com/N1XUS/alfred/issues).

## What you get

- **Set up by conversation.** A short interview asks about floors, rooms and heating, draws the house, and adds the devices it finds on your network when you tap them.
- **Ask instead of configure.** "Turn off everything downstairs", "why is the hall light on?", "warm the bathroom before seven". Use Claude, OpenAI or a local model through Ollama. Everything except the chat works without any of them.
- **Heating that plans ahead.** Alfred learns how your house warms up, watches the weather and the electricity price, and shows what it saved compared with a plain thermostat.
- **Nothing happens behind your back.** A daily brief lists what Alfred did and why, with undo. Locks, alarms and other sensitive actions ask first.
- **Yours.** No account, no subscription, no cloud needed to control your home. Data stays on the hub; [what leaves it, and when](docs/guide/privacy.md), is written down.
- **Small.** One program, about 50 MB of memory on a Raspberry Pi 2.

The interface speaks 14 languages. Voice commands work on the hub itself in English and Ukrainian.

## Is it for you?

| Good fit | Not yet |
|---|---|
| You want a home that mostly runs itself and dislike dashboards | You need a device that only Home Assistant supports |
| You have an old Pi in a drawer | You want a product with a support line |
| You use Hue, Shelly, Tuya, ESPHome, Zigbee2MQTT, Sonos, HomeKit and the like | You want Alexa or Google Home |
| You are comfortable with one or two commands | You never want to see a command line |

**Coming from Home Assistant?** Alfred uses the same ideas (entities, services, automations, scenes, scripts) and imports your automations, scripts, scenes and blueprints. Home Assistant supports far more devices and has a large community; Alfred is smaller, sets itself up, and still runs on 32-bit boards.

## Try it

With Docker, using a made-up house full of devices:

```bash
docker build -t alfred -f deploy/hub/Dockerfile https://github.com/N1XUS/alfred.git
docker run --rm -p 8123:8123 -e ALFRED_DEMO=1 alfred
```

The first command compiles Alfred, which takes a while. Then open http://localhost:8123. The log of the second command shows the setup code for the first account.

## Install

You need a Raspberry Pi 2 or newer, or any Linux machine, and an SD card. Zigbee and Z-Wave devices also need a USB stick.

Step by step: **[Install Alfred](docs/guide/install.md)**, then [first run](docs/guide/first-run.md).

## Works with

- **Lights and plugs:** Philips Hue, Shelly, Tuya (local), WiZ, TP-Link Kasa and Tapo, LIFX, Nanoleaf, Yeelight, Govee, WLED, ESPHome, Tasmota
- **Radios:** Zigbee through Zigbee2MQTT, Z-Wave through Z-Wave JS, Matter through the Matter server, Bluetooth sensors
- **Heating and energy:** tado, Netatmo, Fronius, SolarEdge, Enphase, go-e and Easee chargers, Nord Pool, Tibber, Octopus and ENTSO-E prices
- **TV, music, cameras:** LG, Samsung, Apple TV, Google Cast, Sonos, Spotify, Plex, Jellyfin, Kodi, ONVIF cameras, Frigate
- **Presence:** phones, routers, Wi-Fi sensing
- **Apple Home and Siri** through the built-in HomeKit bridge
- **Anything else:** MQTT, REST, command line, and [plugins in any language](docs/plugin-guide.md)

Not every device has been tried on real hardware. If yours misbehaves, open an issue.

## Guides

- [Install](docs/guide/install.md) · [First run](docs/guide/first-run.md) · [Add devices](docs/guide/devices.md)
- [Use it away from home](docs/guide/remote-access.md) · [Backups and updates](docs/guide/backups-and-updates.md) · [Privacy](docs/guide/privacy.md)
- [Reference for every feature](docs/guide/README.md#reference)

## Help and contributing

- Bugs and ideas: [issues](https://github.com/N1XUS/alfred/issues)
- Security problems: **not** in an issue, see [SECURITY.md](SECURITY.md)
- Building and changing Alfred: [CONTRIBUTING.md](CONTRIBUTING.md)
- What changed: [CHANGELOG.md](CHANGELOG.md)

## Licence

Apache 2.0, see [LICENSE](LICENSE). Bundled third-party parts keep their own licences.

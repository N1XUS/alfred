# Privacy

The hub keeps everything on itself: states, history, people, what it has learned about your routine, chats. There is no Alfred account, no Alfred cloud and no usage statistics.

It does talk to the internet for some features. This is the list.

## Without you turning anything on

- **Update check:** release builds ask `github.com` once a day whether there is a new version. Off with `check = false` under `[update]` in `alfred.toml`.

## The assistant

Off until you choose a provider. With **Claude** or **OpenAI**, every message you send goes to them together with:

- the home's name, time zone, room names,
- names, rooms and current states of up to 250 devices and sensors that you may see,
- what Alfred has learned, for people allowed to see it: whether the house is awake, away or asleep, and when it expects someone to wake, leave or return,
- anything the assistant looks up to answer you, such as history, and files you attach.

With **Ollama** on your own computer, all of it stays at home. Simple commands ("turn off the kitchen lights") also work with no provider, in English and Ukrainian.

Sending less by default is [planned](https://github.com/N1XUS/alfred/issues/8).

## Only when you add or use it

| Feature | Who hears what |
|---|---|
| Weather | `api.met.no`: the location of your home |
| Electricity prices | the price service you pick: your price area, or your contract with Tibber and Octopus |
| Address search | `nominatim.openstreetmap.org`: what you type |
| Street map (off by default) | the map server: the area you look at and your address on the internet |
| Voice commands | `github.com` and `alphacephei.com` for one download. What you say stays on the hub |
| Notifications | the service you pick (ntfy, Telegram, Pushover, Apple): the message text |
| Cloud devices (Netatmo, tado, Easee, Spotify…) | their maker, as with the maker's own app |
| Tuya | Tuya's cloud once, to read the keys of your devices; afterwards local only |
| Remote access | see [Use it away from home](remote-access.md#who-can-see-the-traffic) |
| Plugins | whatever the plugin does; its page lists what it may touch in the hub |

Found something missing from this page? That is a bug, please [report it](https://github.com/N1XUS/alfred/issues).

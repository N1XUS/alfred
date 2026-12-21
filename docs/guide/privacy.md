# Privacy

The hub keeps everything on itself: states, history, people, what it has learned about your routine, chats. There is no Alfred account, no Alfred cloud and no usage statistics.

It does talk to the internet for some features. This is the list.

## Without you turning anything on

- **Update check:** release builds ask `github.com` once a day whether there is a new version. Off with `check = false` under `[update]` in `alfred.toml`.

## The assistant

Off until you choose a provider. With **Claude** or **OpenAI**, every message you send goes to them together with:

- the conversation so far and files you attach,
- how many lights, sensors and other devices you have, without their names,
- your extra instructions for the assistant, if you wrote any,
- anything the assistant looks up to answer you, such as the state of the kitchen lights or a history. Each answer lists what was looked up and says who received the message.

**Settings → Assistant** shows the exact text. There you can also choose to send a home overview every time: the home's name, rooms, up to 250 devices with their states, and what Alfred has learned about your day.

**Hide names** (Settings → Assistant, off by default) sends your devices, rooms and people as stand-ins such as "light 3" or "room 2", and turns the answer back into your names before you see it or anything is switched. The provider still sees states, numbers and what you type yourself: "is Anna's lamp on?" goes out as "is light 1 on?" only when "Anna's lamp" is the device's exact name. Answers may sound less natural, since the model cannot tell that "room 2" is a bedroom.

When you ask for an automation draft, the names and rooms of your devices go along. Savings tips send energy use, costs, tariff and weather, and repeat weekly while you keep them.

With **Ollama** on your own computer, all of it stays at home. Simple commands ("turn off the kitchen lights") also work with no provider, in every interface language.

Ollama also offers cloud models. Those leave your home, and Alfred says so.

## Only when you add or use it

| Feature | Who hears what |
|---|---|
| Weather | `api.met.no`: the location of your home |
| Electricity prices | the price service you pick: your price area, or your contract with Tibber and Octopus |
| Address search | `nominatim.openstreetmap.org`: what you type |
| Street map (off by default) | the map server: the area you look at and your address on the internet |
| Voice commands | `github.com` and `alphacephei.com` for one download. What you say stays on the hub |
| ElevenLabs (off unless you add it) | ElevenLabs: recordings of what you say to the pipelines that use it, and the texts of spoken replies |
| Notifications | the service you pick (ntfy, Telegram, Pushover, Apple): the message text |
| Cloud devices (Netatmo, tado, Easee, Spotify…) | their maker, as with the maker's own app |
| Tuya | Tuya's cloud once, to read the keys of your devices; afterwards local only |
| Remote access | see [Use it away from home](remote-access.md#who-can-see-the-traffic) |
| Plugins | whatever the plugin does: it runs on the hub with the hub's rights and can read what the hub stores. Its page lists what it may ask the hub to do. Install only plugins you trust (the owner installs them) |

Found something missing from this page? That is a bug, please [report it](https://github.com/N1XUS/alfred/issues).

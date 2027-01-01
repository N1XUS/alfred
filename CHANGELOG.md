# Changelog

Newest first. Versions follow [semantic versioning](https://semver.org); before 1.0 a minor version may change behaviour.

## Unreleased

- **Security update, please install:** a review of the whole hub closed gaps in who may do what, in what the assistant and AI apps can do without you, in the iPhone app, the relay and several integrations. What you may notice:
  - Security settings, ownership, connecting an AI app, backups and dashboard cards ask for your password again, at home too
  - Imports, scenes and blueprints that unlock, disarm or open something ask for it from away
  - The assistant and AI apps wait for you before they save such a scene, point an integration with a stored password at another address, connect one to an address outside your home, add a place notifications are sent to, or put an outside address on a dashboard; new users and tokens can only be approved in Alfred
  - Children and guests no longer add a phone themselves; an admin adds it for them
  - The local media folder must be `media` or a folder inside it
  - Tapo devices with old firmware may need their firmware updated, or the protocol set to `aes` in their settings: Alfred no longer hands them the TP-Link password by itself
  - Placing a lock or garage door on the house plan no longer changes its room
  - Moving a lock or garage door into another room or a group from away asks for your password
  - A thermostat, heating or "show a switch as" no longer runs a script, scene, lock or door: give it a switch
  - An ESP32 board you erased and add again gets a new key, after you confirm it
  - The iPhone app opens your home only at an address that proves to be your hub. Update the hub first, then the app

- **House plan:** the assistant can place and move devices on the plan again; it always failed with "entity_id required"

- **Add an ESP32 board from the browser:** plug it into your computer and open Add device. Alfred recognizes the board, saves what is on it to a file if you want, installs its own firmware, connects it to Wi-Fi and pairs with it, without a command line or a key to copy. Needs Chrome or Edge and Alfred's secure address
- **Updates for those boards over Wi-Fi:** the board's page shows when a newer firmware is there; nothing installs by itself. A board that cannot reach Alfred with the new firmware goes back to the old one
- **The small 0.96″ screen is useful now:** clock, room and outside temperature, and a dot when something moves
- **Adding an ESPHome board is one step at a time in one place:** Alfred tests the address and key right away and says what is wrong, then shows what the board can do (detect movement, listen for voice commands, extend Bluetooth range, its other sensors and controls) with a switch for each, and asks for one room used for all of it. The microphone stays off until you switch it on. Change any of it later on the board's device page, under What it does; boards you already added keep working as before
- **Touch panel you can arrange:** the 2.8″ panel shows devices, sliders, clock, weather, the temperature plan and more; drag and resize them in the board's settings, on up to three pages and a resting screen. The screen dims after a time you choose and can turn off completely; the first touch wakes it. Install the panel's firmware once more to get this
- **“Turn off the light” means this room:** without a room name, a voice command to a panel controls the lights of the panel's own room instead of being refused. The board's menu now says plainly which entry changes the connection and which its settings
- **A voice panel no longer fails on the second command:** it continues its conversation with Alfred, which Alfred refused as someone else's, so "turn on the light" right after "turn off the light" ended in "That did not work"
- **The touch panel has sounds:** when it starts to listen, when a command is done, when it did not understand or something failed; for taps and the connection too, if you switch them on. Volume and quiet hours are on the board's page. Needs a speaker connected to the board and its new firmware
- **The touch panel shows what came of a voice command:** a glowing ring listens and thinks with you, then turns into a check mark, the new number, a warning or a cross, with the device below it
- **Settings on the touch panel itself:** a gear on every screen opens brightness, volume and how readily the panel hears “Hey Alfred”. The blocks are a little lower to make room for it, and the arranging screen in Alfred shows the same
- **Restarts take seconds again on hubs with a lot of history:** the hub no longer rechecks its whole database after a normal restart or update, which took minutes on a Raspberry Pi and could make an update fail and roll back. After a power cut the check still runs, but the hub now shows a “starting” page with progress instead of not answering
- **No long database check after a normal restart or update:** a last write during shutdown could still cause one now and then. The installer also says when Alfred is checking its data and waits, instead of reporting it as running
- **ESPHome boards with current firmware connect again:** boards built with ESPHome 2026.1 or newer never finished connecting and showed no devices. Readings also stay separate on boards that no longer send ids for them, and the log now says why a board cannot be reached
- **Heating that does not show on your plan:** when a heated room is not matched to a room of the floor plan, Home and Heating say so and let you pick the room; the assistant can find the cause and fix it too, and tells simulated demo heating apart from your own
- **More consistent screens:** settings and other panels share one header style (title, short description, buttons on the right that wrap under the title on phones); empty lists, loading states, status dots and “show more” sections look the same everywhere; mode, preset, effect and weekday pickers are proper button groups you can move through with the arrow keys
- **Clearer screens for beginners:** Integrations says plainly that it lists what is installed on this hub, with Add integration right next to it; Bluetooth explains that a scanner is needed (with buttons to add one) instead of showing an empty device list; Home Assistant import shows short hints with examples you can open, and file pickers accept drops (floor plans) and let you pick the same file again; code, logs and secrets show in copyable blocks, and the widget and schedule-day pickers work with arrow keys
- **Settings › System is tidier:** the page is split into tabs (Overview, Backups, Updates & devices, Advanced) in one wide column, so backup and other forms no longer squeeze into half the width; links from repairs open the right tab, and folding sections (backups off-site copy, energy settings, automation recovery, voice advanced) no longer clip long summaries
- **Custom dashboard cards are owner-only:** uploading, turning on and deleting card modules (Settings › System › Dashboard resources) is now for the owner only, because a module runs in every viewer's browser session. Cards already added keep working
- **Assistant and AI apps:** creating an access token or a user always waits for a person's approval, also for access that may otherwise act without confirmation
- **Security documentation:** describes who may do what (owner, admins, members, restricted users, guests, the assistant, plugins) and what Alfred defends against and assumes (docs/security.md); plugins are described as fully trusted code
- **Release builds you can check:** each release now includes a list of every library and package inside it (`alfred-sbom.spdx.json`), and GitHub keeps a signed record of which build made each `alfred` program, checkable with `gh attestation verify` (see docs/security.md)
- **Dependencies:** updated `serde_json` (fixes for malformed or deeply nested JSON) and `serde`; dependency updates now come weekly for the web app, website and Docker images too
- **Build hardening:** the build pipeline uses fixed versions of every tool and base image, runs with the least access it needs, and checks each change for known vulnerable dependencies, leaked secrets and unsafe workflow settings

- **Signed installs:** the installer now checks that the download is signed by the Alfred project, not only its checksum, and stops if the signature is missing or does not match
- **Signed updates:** the hub's update helper checks the release signature of a new build itself before it runs or installs it. Unsigned builds still install when you allow them in Settings → System
- **Service settings arrive with updates:** an update now also brings the new version's service settings (and the updater itself), so there is nothing to re-run by hand; a rollback puts the old ones back
- **Tighter service:** Alfred runs with fewer rights (no raw network access, a limited set of system calls, no access to kernel settings or logs); ping presence uses ordinary pings or TCP. Local Bluetooth adapters need an extra right that is not granted by default: use an ESPHome Bluetooth proxy, or see the Bluetooth docs
- **Setup code:** read it with `sudo -u alfred alfred setup-code` (as the hub's user, not as root)
- **Release key:** a different release key can no longer be set in `alfred.toml`; only a root-owned `/etc/alfred/release-key.pub` overrides it
- **Helpers:** command-line sensors and switches, plugin downloads and the speech helper no longer see the hub's environment or extra rights
- **Sign-in links ask first:** opening a sign-in link (a pairing QR code) while you are already signed in on that device now asks "Sign in as …?" instead of switching accounts silently
- **Signing out:** if the hub cannot be reached to end your session, you are still signed out on the device and a warning tells you to sign that session out in Settings › Account & tokens › Sessions
- **Album art and thumbnails:** pictures that speakers and media servers report are fetched only from your home network or the internet, never from the hub itself; a Plex token is sent only to the Plex server you set up
- **Notifications:** ntfy and webhook targets can reach your home network and the internet as before; a target running on the hub itself needs the new "Allow addresses on this hub" switch (targets that already did are switched on automatically)
- **Blueprints:** importing from a link no longer sends the link's query string; the assistant imports from GitHub, gists and the Home Assistant forum directly and asks you before using any other site
- **Safer web app:** the hub now tells browsers to run only its own scripts, and links that come from devices, plugins or imported blueprints open only as normal web addresses
- **Hub version stays private:** the hub's version and uptime are shown only after sign-in (also on the relay's status page)

- **Next step: secure connection:** the suggestion now appears on devices still using the plain `http://` address (it never showed while HTTPS was on), and "Set it up" walks through trusting the hub's certificate and switching to the secure address right there, like the first-run setup
- **Next step on Home:** after setup, Alfred suggests one thing at a time on the Home screen (describe the house, set the home location, add places like work, connect an AI provider, turn on the secure connection, connect the phone app) and lets you finish it right there. "Not now" hides it for 3 days, "Don't suggest this" for good; at most one new suggestion a day. Steps finished anywhere else count. Members only see the phone step
- **Chat:** when the offline chat can't understand a request and no AI provider is set, admins get a card to connect one in place; the assistant may mention your next setup step once per conversation
- **Secure connection during setup:** opened over a plain `http://` address, the first-run setup now suggests trusting the hub's security certificate (with steps for your device) and continues on the secure address where you left off, so "Use my location", the microphone and notifications work. Recommended, and you can skip it
- **Fixed:** "Use my location" no longer shows over plain `http://`, where browsers refuse it; the setup and Settings › General show how to paste coordinates or a map link instead
- **Sign-in under load:** the hub checks at most two passwords at a time; more at once get "try again in a moment" instead of slowing the hub down or running it out of memory. Wrong passwords sent all at once count like ones sent one after another
- **Request limits:** requests larger than 1 MB are refused except where bigger ones are needed (assistant attachments, imports, dashboards, backups, updates); slow or stalled connections are closed, and one address can keep only so many connections open
- **Webhooks:** a webhook id no automation uses no longer reaches the event bus; bodies over 64 KB are refused. A flood of calls with made-up ids no longer blocks real webhooks or phones
- **Calendars:** feeds and events with extreme repeat rules or dates no longer stop the hub; such rules are refused
- **AI apps:** each connected app can keep only a few live connections, and can no longer push out other apps' sessions; the agent log keeps changes and sensitive actions even when an app reads a lot
- **Offline commands:** when a command names something the hub does not have ("turn on the lights" before any light is added), Alfred now says it could not find it instead of "didn't understand", and the AI hint points to Settings → Assistant
- **Room-limited accounts and guests** can no longer reach home-wide features (heating, routines, briefs, the house check, household notifications) by naming a device they control; they see the heating as not running and only their own devices on the house plan
- **Tags:** an automation started by scanning a tag runs with the rights of the person who scanned it; room-limited accounts and guests cannot report tags; tag ids are hidden from members
- **Groups:** a group acts on each device with the caller's rights, so a garage door in a "Doors" group still needs its own permission and, from away, the password
- **Automations that unlock:** saving or switching them on from away asks for your password; AI apps need your approval in the app
- **AI apps** read only the automations their user can see, with codes and webhook ids hidden for members
- **Backups, updates and plugins ask for your password:** downloading, uploading or restoring a backup, changing where backups go, installing a hub update or a plugin, and allowing unsigned builds ask for your password if you have not entered it in the last few minutes, at home too; not from a phone's sign-in. A NAS password is used only for the server it was saved for: point backups elsewhere and enter it again
- **Restores are stricter:** a backup can no longer bring a staged hub update or change which builds the hub trusts; very large archives are refused
- **Command-line sensors and switches:** only the owner sets them up or changes them, with their password; the assistant and AI apps cannot. The assistant changes only the backup schedule, never where backups go
- **Plugins** no longer see the hub's environment (API keys in the service file); on Linux they lose its extra network rights

- **Account changes ask for your password:** creating users, invites, guest links, tokens or phone pairings, and turning on two-factor, ask for your password (or authenticator code) if you have not entered it in the last few minutes, at home too. A phone's sign-in cannot make these changes or connect AI apps. Your own password and two-factor change only with your current password; an admin cannot lift their own home-only rule or end date
- **AI apps:** tokens and users an AI app creates need your approval in the app, and a new token never gets more than the app has. A copied sign-in of a connected AI app that is used twice signs that app out
- **Sensitive actions need a person, not the assistant:** the in-app assistant can no longer approve a sensitive action itself; the chat shows an Approve button. Unlocking, disarming and opening entries always wait for your approval, at home too and also for connected AI apps allowed to act without confirmation. The approval card counts every device it acts on
- **Away from home, decided one way:** requests through your own reverse proxy (Caddy, nginx, Tailscale Funnel), port forwarding or public IPv6 now count as away, like the relay and Cloudflare: unlocking asks for the password again, home-only accounts and links are refused. A proxy not listed in `http.trusted_proxies` counts as away for everyone behind it
- **Hindi offline commands:** typed commands such as "रसोई की लाइट चालू करो" or "क्या खिड़की खुली है?" work without an AI provider; now every interface language has them
- **Hide names from the AI provider:** a switch in Settings → Assistant sends devices, rooms and people as stand-ins such as "light 3" to a provider outside the home and turns answers back into your names. Off by default
- **Offline commands in more languages:** typed commands such as "apaga la luz de la cocina" or "打开客厅的灯" work without an AI provider in Russian, Spanish, Portuguese, Italian, Polish, Romanian, Chinese, Japanese, Hebrew and Arabic too; the language you use Alfred in is tried first. Voice stays English and Ukrainian
- **Assistant privacy:** chat messages to an AI provider outside the home no longer carry the home's name, device names and states or learned habits; the assistant looks up only what it needs. The old behaviour is a switch in Settings → Assistant. Models at home still get the full overview
- **Settings → Assistant:** shows where messages go and exactly what goes with them; each answer says who received the message
- **AI costs:** Settings → Assistant shows what the provider cost this month, per model; the evening summary mentions it. Optional monthly limit: when it is reached, only offline commands work until the next month
- **Cheaper default model:** new setups start with a small model (Claude Haiku 5.5 or GPT-6 Luna); the model list shows a rough monthly cost. Saved Claude settings keep their model. Hubs that get their key only from `ANTHROPIC_API_KEY` move to the small model: pick another in Settings → Assistant
- **OpenAI:** `gpt-4o-mini` and `gpt-4.1-mini` shut down on 14 January 2027; pick another model if you use one of them
- **ElevenLabs (opt-in):** speech recognition for any sentence and natural spoken replies through the ElevenLabs cloud, with your own API key. Shows this month's estimated cost; optional monthly limit. Recordings and reply texts leave the house, so it is off unless you add it
- **Fixed:** voice commands answered on the hub now say "Answered offline"; one offline answer no longer makes the chat look as if no AI provider is set up

## 0.1.0

First public version.

- **Setup:** interview that draws the house, adds found devices and suggests automations; restore from a backup on the first screen
- **Home:** 3D house, rooms, dashboards, energy, map, calendar, media; 14 languages
- **Assistant:** Claude, OpenAI or Ollama; approvals for sensitive actions, undo; MCP server for other AI apps
- **Automations:** Home Assistant compatible, with import, blueprints and traces; a daily brief that explains what happened
- **Heating:** planner that learns the house and uses weather and prices; savings report
- **House check:** tells you what is open, unlocked or still on when everyone leaves or goes to sleep, with one-tap fixes
- **Devices:** more than 70 integrations, HomeKit bridge, plugins in any language; replace a device and keep its history and automations
- **Voice:** commands on the hub in English and Ukrainian
- **People:** roles, guest links, invites, two-factor sign-in, access log
- **Running it:** signed updates with rollback, scheduled encrypted backups, safe mode, remote access without port forwarding

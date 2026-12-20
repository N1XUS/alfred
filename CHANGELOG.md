# Changelog

Newest first. Versions follow [semantic versioning](https://semver.org); before 1.0 a minor version may change behaviour.

## Unreleased

- **Assistant privacy:** chat messages to an AI provider outside the home no longer carry the home's name, device names and states or learned habits; the assistant looks up only what it needs. The old behaviour is a switch in Settings → Assistant. Models at home still get the full overview
- **Settings → Assistant:** shows where messages go and exactly what goes with them; each answer says who received the message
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

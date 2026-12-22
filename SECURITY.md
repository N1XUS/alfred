# Security

Alfred opens doors and knows when nobody is home, so security reports come first.

## Report a problem

**Please do not open a public issue.** Use GitHub's private form: [Report a vulnerability](https://github.com/N1XUS/alfred/security/advisories/new).

Helpful to include: the version (Settings → System), what an attacker needs (same network, an account, nothing), steps to repeat it, and what they gain. Leave out real passwords, keys and addresses.

This is a one-person project done in spare time. There is no bug bounty. You get an answer as soon as possible, credit in the release notes if you want it, and the fix is published before the details.

## Supported versions

Only the newest release gets fixes. Before the first release: the `main` branch.

## Scope

In scope: the hub, web interface, relay, installer and updates, phone app, plugin SDKs.

Known limits, documented rather than hidden:

- Whoever controls the machine controls the hub.
- A plugin runs as the hub's user on the hub. Install only ones you trust. [What plugins may do](docs/plugins.md#trust)
- The operator of a relay can read the traffic that passes through it. [Remote access](docs/remote.md)

How it is meant to work: [threat model](docs/security.md#threat-model) (what Alfred defends against and what it assumes), [who may do what](docs/security.md#who-may-do-what), [security model](docs/security.md).

## Release key

Updates inside the app are accepted only when signed with this Ed25519 key, which is built into every release:

```
JHWPQoAaIY/FI3ud3K9Foy6+O0hjwEYS+itHza8FQqU=
```

The same key is in [`deploy/release-key.pub`](deploy/release-key.pub).

# Use Alfred away from home

Never forward the hub's port on your router. Pick one of these; all work without it.

| | Costs | Needs | Good for |
|---|---|---|---|
| **Tailscale** or WireGuard | free for a household | the VPN app on every phone | the simplest private access |
| **Cloudflare Tunnel** | free plan | your own domain on Cloudflare | a normal web address, no app |
| **Alfred relay** | a small server you rent | a domain, some server knowledge | no third party besides your server |

- **Tailscale:** install it on the hub and the phones, then open `http://<hub>:8123` with the hub's Tailscale name.
- **Cloudflare Tunnel:** [step by step](../cloudflare-tunnel.md), then Settings → Remote.
- **Relay:** [how to run one](../remote.md), then Settings → Remote.

## Who can see the traffic

Cloudflare and the operator of a relay can technically read what passes through, because the encryption ends there. With Tailscale or WireGuard only your devices can. End-to-end encryption through the relay is [planned](https://github.com/N1XUS/alfred/issues/10).

## Safety

- Turn on two-factor sign-in: Settings → Security.
- From away, unlocking, disarming and opening doors ask for your password or code again.
- Guests and people limited to the home network cannot come in from outside unless you allow it.

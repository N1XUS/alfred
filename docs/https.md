# Local HTTPS

Browsers allow the microphone, "Use my location", clipboard and app install only on secure pages (HTTPS or `localhost`). No public CA issues certificates for `alfred.local` or `192.168.x.x`, so the hub runs its own small certificate authority (CA).

## How it works

- First start: hub creates a CA in `<config>/tls/` (`ca-key.pem` mode 0600, `ca.pem`, `ca.json`). Unique name per hub: "Alfred Local CA (<host> <id>)".
- Hub issues itself a server certificate (ECDSA P-256, 397 days, Apple limit) for:
  - `localhost`, `alfred.local`, `<hostname>.local`
  - every private LAN address of the machine, `127.0.0.1`, `::1`
  - `http.https_hosts` extras (local names / private IPs only)
- Reissued automatically (checked every 15 min) when addresses change (new DHCP lease) or < 30 days remain. No restart needed.
- HTTPS on port `8443`, plain HTTP stays on `8123` (CA download, older clients).
- HTTP/1.1 only (WebSockets unchanged).

## Safety

- CA is **name-constrained**: may only vouch for `.local`, `.lan`, `.home.arpa`, `.internal`, `localhost` and private ranges (10/8, 172.16/12, 192.168/16, 100.64/10, 127/8, fc00::/7, fe80::/10). A stolen CA key cannot impersonate public sites to devices that trust it.
- Key never leaves the hub; backups include `tls/` (treat backups as secret).
- Check the SHA-256 fingerprint shown in Settings → System → Secure access against what the device shows before trusting.
- Rotate: stop the hub, delete `<config>/tls/`, start; re-install the new CA on devices, remove the old one.

## Install the CA on a device (once)

Settings → System → **Secure access (HTTPS)** → Download certificate (`GET /api/tls/ca.crt`, no login needed), then:

- **iPhone / iPad**: open in Safari → Allow → Settings → General → VPN & Device Management → install profile → Settings → General → About → Certificate Trust Settings → enable full trust.
- **Mac**: open file → Keychain Access → double-click "Alfred Local CA" → Trust → Always Trust. Firefox: import under Certificates → Authorities.
- **Android**: Settings → Security → Encryption & credentials → Install a certificate → CA certificate.
- **Windows**: open file → Install Certificate → Current User → Trusted Root Certification Authorities.
- **Linux**: browser certificate manager → Authorities → Import, or `/usr/local/share/ca-certificates/` + `sudo update-ca-certificates`.

Then open `https://alfred.local:8443` (or `https://<ip>:8443`).

First-run setup over plain `http://` offers the same steps as a recommended, skippable step and continues on the HTTPS address where the user left off ([onboarding](onboarding.md)).

## Config (`alfred.toml`)

```toml
[http]
https_port = 8443          # 0 = off
https_hosts = ["alfred.lan"] # extra local names / private IPs
```

## API

- `GET /api/tls/ca.crt` — CA certificate (DER, `application/x-x509-ca-cert`), public.
- `GET /api/tls/status` — enabled, port, CA name + fingerprint, expiry dates, names, addresses, URLs (login required).

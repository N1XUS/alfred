# Install Alfred

## What you need

- A Raspberry Pi 2 or newer (1 GB of memory), or any Linux computer with systemd. ARMv7, ARM64 and x86_64. Not the Pi 1 or the first Zero.
- An SD card with Raspberry Pi OS Lite, SSH turned on (Raspberry Pi Imager does both).
- For Zigbee or Z-Wave: a USB or network stick, see [Add devices](devices.md).

## On a Raspberry Pi

```bash
curl -fsSL https://github.com/N1XUS/alfred/releases/latest/download/install.sh | sudo sh
```

It downloads the build for your processor, checks that it is complete and signed by the Alfred project, installs Alfred as a service that starts with the Pi, and prints the address to open. Nothing is changed if the port is taken, the disk is too full or the signature does not match.

It takes about 6 minutes on a Pi 2, mostly the download (about 23 MB). It shows the size and an estimate first, then a progress bar and numbered steps (download, checksum, unpack, system check, install, start), and at the end the address, how to see the log and how to uninstall.

- Running it again upgrades; your data stays. A version that does not start is rolled back.
- Later updates come from Settings → System, with the same signature check; they also bring the service settings of the new version, so there is nothing to run by hand.
- Options go after `sh -s --`, for example `| sudo sh -s -- --version 0.1.0`. `-h` lists them.
- `--uninstall` removes Alfred and keeps your data. `--purge` deletes the data too, and the `alfred` service user. An `alfred` account you log in with (home in `/home`) is kept.

Next: [First run](first-run.md).

## With Docker

```bash
docker run -d --name alfred --restart unless-stopped --network host -v alfred:/data ghcr.io/n1xus/alfred
```

- `--network host` lets Alfred find devices on your network. It works on Linux only; on a Mac or Windows use `-p 8123:8123 -p 8443:8443` instead and add devices by address.
- Updates: pull the new image and start the container again; your data is in the `alfred` volume.
- Setup code for the first account: `docker exec alfred alfred setup-code`
- To look around with a made-up house, add `-e ALFRED_DEMO=1` on the first start.

## Build it yourself

On a computer with [Rust](https://rustup.rs), Node 24 and [Zig](https://ziglang.org), then copied to the Pi over SSH. The steps are in [CONTRIBUTING.md](../../CONTRIBUTING.md#build-for-a-raspberry-pi).

## Where things are

| What | Where |
|---|---|
| Web address | `http://<hub>:8123`, and `https://<hub>:8443` |
| Settings, history, backups | `/var/lib/alfred` |
| Configuration file (port and similar) | `/var/lib/alfred/alfred.toml` |
| Secrets as environment variables | `/etc/alfred/env` |
| Log | `journalctl -u alfred` |
| Setup code for the first account | `sudo -u alfred alfred setup-code` |

## If it does not start

- `systemctl status alfred` and `journalctl -u alfred -n 50` say why.
- After three failed starts in a row Alfred comes up in **safe mode**, without integrations and automations, so you can still open it, restore a backup or update. Settings → System shows the reason; **Start normally** tries again.
- Forgot the address? Try `http://alfred.local:8123` or look in your router for the hub's name.

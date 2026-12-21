# Backups and updates

## Backups

Settings → System → Backup. Admins can back up now; the schedule, passwords, downloading, uploading and restoring are for the owner, who enters the password again.

- **Back up now**, or every day or week at a set time. Old ones are deleted once there are more than you want to keep.
- **Keep a copy off the hub.** SD cards fail. Alfred can copy each backup to a mounted folder (network drive, USB stick) or a WebDAV server.
- **Set a password.** A backup holds your device keys and sign-ins. Without the password an encrypted backup cannot be opened, also not by us.

### Restore

- From the app (owner): pick a backup or upload one, then **Restore**. The hub restarts with it and keeps the previous database next to it.
- On a new hub: choose **Restore from a backup** on the very first screen.
- When the app does not open:

  ```bash
  sudo systemctl stop alfred
  sudo -u alfred alfred -c /var/lib/alfred restore /tmp/alfred-backup-YYYYMMDD-HHMM.tar.gz
  sudo systemctl start alfred
  ```

  The `alfred` user must be able to read the file. For an encrypted backup, set `ALFRED_BACKUP_PASSWORD` for the second command.

## Updates

Settings → System → Update hub. Release builds look for a new version once a day and tell you; installing is one tap (owner, after entering the password again).

- Only releases signed with Alfred's key are accepted; one-tap updates never install an older version.
- If the new version does not come up, the previous one is put back by itself.
- An update also brings the new version's service settings; nothing to run by hand.
- Running the installer again also upgrades.
- With Docker, rebuild the image and start a new container on the same volume.

Versions and changes: [CHANGELOG.md](../../CHANGELOG.md).

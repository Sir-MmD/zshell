# Encrypted cloud sync

Zshell and Zftp share one sync configuration on each computer. They connect directly to the
chosen storage provider. Sync is optional. No Zshell account or hosted callback service is involved.

## Connect two computers

1. On the computer with your saved sessions, open **Tools → Cloud Sync**. Pick a destination
   and enter the storage details. Use a dedicated folder or bucket for this set of settings.
2. Keep **Connect or create** selected and choose a unique passphrase of at least 16 characters.
   **Generate Passphrase** creates one using 24 random bytes on this device. Save the result
   in a password manager. The strength hint checks length and repetition only. This passphrase
   is independent of the local master password and the storage login.
3. Choose **Sync Now** or **Sign In**. If you chose a browser provider, complete its sign-in
   in the system browser. Check the status and last sync time in **Tools → Cloud Sync**.
4. On another computer select the same provider, account, destination and sync passphrase.
   For browser providers use the same registered application. If asked which copy to keep,
   choose **Use Cloud** to load the settings from the first computer.

Manual sync asks for the passphrase each time. Opting into automatic sync saves it with the
existing local credential store. Automatic sync runs about every five minutes while either app
is open, unlocked and free of modal dialogs. If a local master password is set, unlock it first.
Complete any host key, certificate or sign-in prompts with **Sync Now**. If automatic sync
pauses on a conflict, open **Tools → Cloud Sync → Sync Now** to resolve it.

## Storage choices

| Choice | What to enter |
|---|---|
| Local or network folder | Choose an existing folder. A sync client such as Syncthing can replicate it. Wait for the folder to finish syncing before using another device. |
| SFTP | Supply the host, port, user and absolute path of an existing directory. Use a password, SSH key file or SSH agent. Verify the server host key. |
| FTPS | Use a server that supports explicit TLS and passive transfers, normally on port 21. Verify the certificate. A plain FTP server needs TLS enabled or a separate SFTP service. |
| WebDAV | Provide an existing folder's HTTPS WebDAV URL, username and app password. For Nextcloud the path typically ends with `/remote.php/dav/files/USERNAME/FOLDER/`. |
| Google Drive, OneDrive or Dropbox | Sign in through your browser. Release builds need the corresponding app registration below. |
| S3 compatible | Enter a bucket URL, region, access key ID and secret key. Allow listing the bucket and reading and writing objects prefixed with `zshell-v1-`. No delete permission is needed. |

S3 uses Signature Version 4 with a bucket root URL. Choose the correct endpoint for the bucket
to avoid redirects. For AWS use `https://BUCKET.s3.REGION.amazonaws.com/` and its region.
For Cloudflare R2 use `https://ACCOUNT_ID.r2.cloudflarestorage.com/BUCKET/` and `auto`.
For Backblaze B2 use `https://s3.REGION.backblazeb2.com/BUCKET/` and the bucket's region.
Storage, traffic and request fees depend on the provider. Automatic sync lists the folder and downloads
the latest key record and snapshot on each check. For FTPS, Zshell reads each upload back before
renaming it. A failed check leaves a temporary `.part` file outside the sync history.

## What travels

Each version contains saved sessions and folders, preferences, default session settings,
quick commands, color schemes, proxies, profile definitions, triggers, highlight sets, key
mappings, transfer schedules, favorites and bookmarks. Imported schedules start disabled.
An unchanged schedule keeps its activation and last run time on the current computer.
Settings that refer to files or external programs may need local adjustments.

The local session directory, window layout, open tabs, logs, command history, credentials in
the password store, private key files, host trust decisions and provider tokens stay local.
Text typed directly into a command or session setting is part of the encrypted snapshot.
Only sync settings from trusted devices. They can include scripts and commands.

Zshell compresses each snapshot and encrypts it locally with AES-256-GCM. The provider sees
the file names, sizes, sequence numbers and transfer times. The ordinary local session files
remain readable by the local user.
The provider connection details, including refresh tokens, are encrypted in the local
`cloud.toml`. Never point a general-purpose sync client at the entire Zshell configuration
directory. Choose a separate destination folder.

## Passphrases and recovery

- **Tools → Cloud Sync → Recovery Key** generates an optional random 256-bit recovery key.
  Save it offline, verify that you copied it, and choose **Activate**. It is displayed only
  during setup. Keep it separate from the cloud folder. Anyone with the key and a copy of the
  encrypted folder can read the data covered by that key.
- **Change Passphrase** asks for the current and new sync passphrases. After a successful
  change, disconnect and reconnect your other devices with the new passphrase. Generate
  a new recovery key if you want one. The local master password stays the same.
- If you forget the sync passphrase, start setup on a new device or disconnect this device
  first. Select **Recover with a key**, sign in to the same storage, and enter the recovery
  key and a new passphrase. Choose **Use Cloud** if prompted. Recovery replaces the passphrase
  for the whole sync folder and retires the recovery key. Generate a new key afterward.
  You still need the storage login. Recovery cannot restore an old device's private connection
  details or its local undo backup.
- Without a working passphrase, a saved copy in the credential store or an active recovery
  key, Zshell cannot unlock the cloud history. Local sessions remain available.

### Format and upgrades

ZS02 uses a random 256-bit data key and a fresh 96-bit nonce for each encrypted snapshot.
The encrypted key records use Argon2id v1.3 with a random 128-bit salt, 64 MiB of memory,
three passes and four lanes, following the [second RFC 9106 profile](https://www.rfc-editor.org/rfc/rfc9106.html#section-4).
AES-256-GCM authenticates the header, the file name or local purpose, and the contents.
The local provider profile and undo backup have independent keys protected by the sync passphrase.

Keep the encrypted `.keys` files and the `.sync` files together. Both retain the
`zshell-v1-` storage prefix for compatibility with existing provider permissions.
After a passphrase or recovery key change, a new key record protects the old data keys
and adds a fresh one for future uploads. Snapshot files stay unchanged. **An old passphrase
or recovery key can still unlock historical data with the matching old key record.**
Stop syncing other devices during initial setup, upgrades and key changes. Wait for folder
replication to finish before reconnecting them.

Before upgrading ZS01, back up the entire folder and update all devices. On an already
connected device, sync to upgrade automatically if the passphrase meets the new minimum.
For a shorter passphrase choose **Change Passphrase**. On a new installation choose
**Upgrade an old ZS01 folder** to supply the old passphrase and a new one. The upgrade reads
and verifies all old versions once and preserves their individual decryption keys inside
the encrypted key history. Old snapshots stay in their original format. After one device
has upgraded the folder, use **Connect or create** on all others with the current passphrase.

## Conflicts and version history

- **Keep Local** appends the current device's settings as a new cloud version.
- **Use Cloud** replaces local settings with the selected cloud copy. A local encrypted
  backup is made before the change.
- **History** lists versions, newest first. Restoring an older version publishes it again
  as the newest version. Concurrent edits are preserved as separate versions. There is no
  per-session merge.
- **Undo Restore** reinstates the previous local copy and pauses automatic sync. Review your
  settings before using **Sync Now** again. There is one local backup slot per connection.
- **Disconnect** removes the local connection and saved sync passphrase. It leaves sessions
  and remote history in place. To revoke provider access, use the provider's account settings.
  Disconnect and set up again to change providers or automatic sync preferences.

History is append-only. Keep the versions together. Missing versions trigger a conflict or
stop sync. Encrypted versions are limited to 8 MiB, with a 32 MiB limit before compression.
A storage provider can delete or withhold data. Keep an independent backup.

## Release setup for maintainers

Register each desktop application once. Builds without a provider ID show a field for that
ID when configuring that provider. Users of configured builds sign in with their existing
provider accounts. Other storage options work without these registrations.

| Provider | Environment variable | Registration |
|---|---|---|
| [Google Drive](https://developers.google.com/identity/protocols/oauth2/native-app) | `ZSHELL_GOOGLE_CLIENT_ID` | Enable Drive API, configure the consent screen and create a Desktop app client. Use [drive.appdata](https://developers.google.com/workspace/drive/api/guides/appdata). The callback uses a random loopback port on 127.0.0.1. |
| [Microsoft OneDrive](https://learn.microsoft.com/en-us/graph/onedrive-sharepoint-appfolder) | `ZSHELL_MICROSOFT_CLIENT_ID` | Register a mobile and desktop public client for personal and organizational accounts. Configure the loopback redirect `http://localhost` and delegated `Files.ReadWrite.AppFolder` with `offline_access`. |
| [Dropbox](https://developers.dropbox.com/oauth-guide) | `ZSHELL_DROPBOX_APP_KEY` | Choose App Folder access, allow public clients, register exactly `http://localhost:53689/` and enable `files.metadata.read`, `files.content.read` and `files.content.write`. |

Export the variables before `cargo build --release` or `packaging/release.sh`. Runtime
environment variables override build defaults. If a Google desktop registration requires
its installed-app client value, set `ZSHELL_GOOGLE_CLIENT_SECRET` for that desktop client.
Anything compiled into an installed app is public. Never use a confidential server secret,
a user's password, a storage key or a user token as a build setting.

The browser flow uses authorization code with PKCE, a random state, a loopback listener and
offline refresh. Complete the providers' production publishing or review steps as applicable.
Test sign-in, token refresh, upload, restore, concurrent edits and revocation with dedicated
test accounts before distributing a release.

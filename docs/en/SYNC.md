[Türkçe](../SENKRON-KULLANIM.md) | English

# Sync guide

kapi syncs devices through a shared **folder**. Paired devices can also **push packets to a server over HTTPS**.
You sync the folder yourself using Syncthing, a Nextcloud/Dropbox client, USB, or similar. kapi writes only
encrypted packets, signed control documents, and receipts to the folder; plaintext data never leaves the vault.

Sync starts **off**. Until you run `kapi sync enable`, kapi does not write anything or create any folder.
All commands take `--data-dir` and prompt for your password; secrets are never passed on the command line.

## Enabling sync (owner device)

```sh
kapi sync enable --folder ~/Syncthing/kapi --data-dir ~/.local/share/kapi
```

After your password, it asks for your **recovery key** (the owner key is wrapped with it). The group is
created, the folder is configured, and a baseline export of existing history begins. While `kapi serve` is
running, history is queued in batches; source collectors pause during the baseline and resume automatically
once it finishes. If `serve` is already running, the sync worker starts within a few seconds.
Check status with: `kapi sync status`.

## Pairing a second device

Six copy-paste steps. Messages are single-line strings; visually compare fingerprints on both screens.

1. Owner: `kapi sync invite` → prints an invite and the **owner fingerprint** (10 min validity, one-time use, contains a secret code).
2. New device: `kapi sync join --folder FOLDER` → paste the invite and **type** the fingerprint shown on the owner's screen. Prints a join request and its own fingerprints.
3. Owner: `kapi sync approve` → paste the request; the new device's name, ID, and two fingerprints are displayed. Type the **signing** fingerprint shown on the new device's screen (leaving it blank rejects approval). Reject with `kapi sync reject`. Prints an offer.
4. New device: `kapi sync join-confirm` → paste the offer; prints a confirmation.
5. Owner: `kapi sync finalize` → paste the confirmation; prints a completion message.
6. New device: `kapi sync join-finish` → paste the completion message. The device joins the group; sources owned by the owner device are not collected on this device.

Terminals may truncate single-line pastes longer than ~4 KiB (long control chains): save the message to a file
and pass `--input FILE`. When `kapi serve` is running on both devices, data flows through the folder.

## Pushing to a server over HTTPS

The server and the sending device must belong to the same sync group. On the sending device, set the target
from the panel's Sync page or with `kapi sync push-target https://SERVER --data-dir DIR`. If the group has
more than one active server, specify the target device ID as well.
This transport is for pushing from a device to a server. While the server is locked it responds with `503`,
and the sender retries on subsequent rounds. For server setup, see the [Docker guide](DOCKER.md#3-sync).

## Revoking a device

Owner: `kapi sync revoke DEVICE_ID`. The device is removed and the key epoch rotates. The new key is **never**
placed in the folder: the command prints a capsule for each remaining device; install it on that device with
`kapi sync capsule-install` (valid for 10 min; if it expires, re-issue from the owner with
`kapi sync capsule DEVICE_ID`). A device that has not installed the capsule cannot produce or read new packets.
A revoked device cannot rejoin with the same device ID, and revocation does not erase data already stored on
that device.

## Leaving a group

A member device (non-owner) can leave on its own; **the owner cannot leave** (dissolving a group is a separate
operation).

```sh
kapi sync leave --handoff lastfm=DEVICE_ID --release steam
```

- Make an explicit decision for **every** transferable source collected on this device: `--handoff SOURCE=DEVICE`
  transfers the source to that member (the cursor moves, secrets do not — reconnect the account there);
  `--release SOURCE` releases it back to the owner (who also reconnects the account). Running `kapi sync leave`
  with no flags lists the remaining sources without making changes. You cannot leave while a handoff or
  baseline export is in progress.
- Type `ayrıl` to confirm. **This cannot be undone.** From that point on, no new local data is sent to the
  group; queued packets continue sending until acknowledged by other devices (`kapi serve` must be running),
  after which a single "left" record is emitted and the device forgets the group: keys and sync state are
  deleted, while **your data (both locally collected and received from the group) stays in the vault**. Use
  `--force` to announce departure without waiting: other devices may not have applied your last records before
  the owner revokes the device.
- If the owner is unavailable or a device never responds while leaving is in progress, stop waiting with
  `kapi sync leave --force` (pass only `--force` when a leave is already underway). Privacy actions taken
  after leaving starts (pause, clear, delete) stay local to this vault and are not broadcast to the group.
- Status: run `kapi sync status` or re-run `kapi sync leave`. The panel shows the same state via
  `GET /v1/sync/status`.

The **owner** side is automatic: while `kapi serve` is running on the owner device with the vault unlocked,
each sync round approves pending source handoffs for a departing member; once the member's departure notice
has been applied, the member is removed from the group, the key epoch rotates, and unreleased sources fall
back to the owner. **Revocation never happens before the departure notice is applied**, preventing data loss.
`kapi sync status` reports this informationally (each automatic action also writes a single line to
`kapi serve`'s stderr). Only one manual step remains: delivering the new epoch's capsule to remaining devices
(`kapi sync capsule DEVICE_ID` on the owner, `kapi sync capsule-install` on the remaining device; an HTTPS
server target receives it automatically). If a round fails (e.g. capsule generation fails), nothing is left
half-applied; the state remains visible in `status` and is retried on the next round. As a recovery path,
`kapi sync leave-approve DEVICE_ID` ("Complete now" in the panel) runs the same step immediately; if the
automatic round already finished it reports that it is already complete. **Join approval (`join`/`approve`
with fingerprint verification) always stays manual.**

Adding the same device back later is a normal invite (`kapi sync invite` / `join`): the vault gets a **new
device ID**, while the old ID remains revoked. Events deduplicate by their upstream key so nothing is
double-counted; restart the running `kapi serve`. In setups that only push to a server over HTTPS, the owner
does not receive the departure record directly and removes the device manually with `kapi sync revoke`.

## Pre-join cloud history

Cloud records collected by a joining device **before** joining (Last.fm, ListenBrainz, Trakt, Steam,
Hardcover, Maloja, Koito, and `scrobble`) are uploaded to the group and appear on the owner and other devices.
No manual step is required: the owner's `kapi sync finalize` step signs a one-time permission (`history_grant`)
for the joining device, and the joining device's `kapi serve` sends the records in batches. For devices
upgraded from an older version without a history grant, the owner runs `kapi sync history-grant` (one revision
covering all ungranted devices). If two devices collected the same account, records deduplicate by key without
double-counting or overwriting existing group records. Progress is shown in `kapi sync status` and in the
`backfill` field of `GET /v1/sync/status`. `kapi sync leave` is rejected (`LEAVE_BASELINE`) until the backfill
finishes.
Note: an owner publishing a new grant stops the control chain on devices running older versions; upgrade all
devices first. Source credentials themselves are not transferred — collection stays on the owner. Over HTTPS,
the server's rate limit (8 MiB per device per minute) spreads very large histories across several minutes.

## Pausing sync

`kapi sync disable` stops the sync worker on this device only. It does **not delete** anything: the group,
keys, folder, and data remain intact, other devices are unaffected, and the device does not leave the group.
**Effect:** the folder is not read or written, and records accumulate in the queue (limit: 100,000 records;
once full, new writes may be rejected). Resume with: `kapi sync enable --folder FOLDER`.

## Choosing a folder

- A private Syncthing folder works well; files are already encrypted, though filenames carry device ID, month,
  and sequence number.
- Each device writes only to its own `<device-id>/` subdirectory; conflict copies such as `.sync-conflict-*`
  are ignored without being read.
- Do not pass a symlink as the folder; kapi resolves and stores the real path. Deleting the folder does not
  delete vault data, it only interrupts transport.

## What syncs and what does not

Synced: events (including pre-join cloud records), usage hours, source snapshots (Last.fm, Trakt, Steam,
ListenBrainz, Maloja, Koito, Hardcover, Super Productivity), device name, and delete/clear decisions.
Not synced: password, recovery key, source API keys and tokens, panel sessions, raw ActivityWatch store
(device-local), and view/token settings.

## Risks

- If you lose the recovery key, the owner key cannot be recovered: you will not be able to add or revoke
  devices.
- If the owner device is lost, the group cannot be administered (owner transfer is not supported in this
  release); the owner cannot leave the group.
- The folder provider can infer device count and approximate activity times from filenames, but cannot read
  contents.
- Leaving sync `disable`d or `serve` stopped for a long time can fill the outbound queue.
- Never copy a vault file to create a second device; each device must pair with its own vault.

## Panel

All of these steps are also available in the panel: the **Sync** page (status, pairing wizard, device
revocation, capsule installation) and the **Account** page (password change, recovery key rotation; CLI:
`kapi password`, `kapi recovery-key rotate`). Folder paths refer to the filesystem on the machine running
kapi. Endpoints: [API.md](API.md#58-sync-vds-pairing-relay-bundles-vds-read-mode-and-panel-grants).

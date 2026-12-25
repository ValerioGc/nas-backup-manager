# Contract of nas-backup-manager with the NAS launcher

The contract every application shares with the launcher (package, manifest, permissions, frame
protocol, launcher socket and providers) is `docs/development/external_apps/APPS.md` in the
nas-launcher repository, and the bridge is the one of `@valeriogc/nas-base-app`. This file keeps
only what is specific to nas-backup-manager, which builds and releases on its own.

## Identity

- id `nas-backup-manager`, category `storage`
- permissions `paths` ["/srv/storage"], `packages` ["7zip"], `cipher` true, `cloud` "write"

## Specific to this application

nas-disk-manager declares the `network-disks` capability at `/api/network-disks`, which answers with the network shares mounted on the host (`cifs`, `smb3`, `nfs`, `nfs4`, `fuse.sshfs`) in the same shape as `/api/disks`. An application sends `{ nas: 1, type: 'network-disks', requestId }` through `requestNetworkDisks()`; the launcher starts the first installed version 1 provider if necessary, reads the endpoint and returns `{ nas: 1, type: 'network-disks-result', requestId, success, data?: [{ name, mount, source, readOnly }], error? }`. No application asks for it at present. nas-backup-manager reaches the network disks through the Explorer picker like the other disks, while the cloud ones come from the launcher. Without any, the interface opens their section of nas-disk-manager with `location: '?kind=cloud'`.

Any application may read the power schedule of the NAS with `{ nas: 1, type: 'power-schedule', requestId }` through `requestPowerSchedule()`: the launcher answers `{ nas: 1, type: 'power-schedule-result', requestId, success, data?: { enabled, rules: [{ day, time, action }] }, error? }`, with only the active rules. nas-backup-manager uses it in the schedule step of a rule, to show when the NAS is off and to refuse a time that falls there.

With the `cipher` permission the backend uses the encryption routes of the launcher socket. It reads `GET /api/cipher` for the state and the version of the engine (answered to the interface as `GET /api/encryption`, `{ ready }`), and needs nas-cipher 0.2.0 or later. It creates the key of a rule with `PUT /api/cipher/rules/{key}`, removes it with `DELETE /api/cipher/rules/{key}` and changes its password with `POST /api/cipher/rules/{key}/password`, always with the password of the key in the body. It reads the key file with `GET /api/cipher/rules/{key}/key-file` or `/api/cipher/keys/default/key-file`, and writes the encrypted copies with `POST /api/cipher/jobs` (action `copy`, one `{ from, to }` pair for each original), following each job with `GET /api/cipher/jobs/{id}` and stopping it with `DELETE` when the run is stopped. A job holds at most 500 files and a body of 30 KiB. The key names start with `b`, followed by part of the rule id and the time of creation.

The commands that check the repository are in [DEVELOPMENT.md](DEVELOPMENT.md).

With the `cloud` permission the backend uses the cloud disks through the launcher socket, which keeps their credentials and never gives them to an application. It reads the disks with `GET /api/cloud` (answered to the interface as `GET /api/cloud`, `{ disks: [{ id, name, connected }], error? }`) and the free room with `GET /api/cloud/{disk}/usage`, lists and creates folders, uploads one file for each request and moves removed copies to the trash. The errors of these routes carry a `cloud_*` code in `error`.

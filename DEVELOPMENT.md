# Development of nas-backup-manager

The Vue/TypeScript UI is in `src/` and the Rust/Axum backend is in `backend/`. The shared scripts are in the library `@valeriogc/nas-base-app`, while manifest and version are in `nas-app.json`, `package.json` and the Cargo metadata. `src/assets/logo.svg` is the source of the logo and the UI icons are in `src/assets/icons/`.

## Conventions

Use the Composition API with `<script setup lang="ts">`, imports through the `@/` alias, scoped SFC styles, CSS names with `_` and UI texts in the catalogues `src/i18n/locales/en.ts` and `it.ts`. Code, method names, test descriptions, this document and the README are in English. The NAS theme comes from the context of the iframe, and palette, SCSS partials and shared components come from `@valeriogc/nas-base-app`. The bridge is the one of the library. `src/services/nasShell.ts` adapts its answers to the screens and `src/composables/useNasLauncherContext.ts` binds it to the catalogue of the app. The form fields share the `%field_label` and `%field_control` placeholders of `src/styles/global.scss`, and the two operation dialogs share `OperationModal.vue`. Sidebar, confirmations and the empty state of the list are `NasAppLayout`, `NasConfirmDialog` and `NasEmptyState`.

The FE tests are in `src/tests/unit`, `component`, `scripts`, `e2e`, with sub-paths mirroring `src/`. The Rust tests are in `backend/tests/unit`, in the same folders as `backend/src`, with a shared support (`support.rs`, with the in-memory database and the temporary folders) and three fake 7z programs in `fixtures/`. They are fixed files because a script written and started at once, while other tests fork, gives `Text file busy`. The E2E tests also start the real backend on temporary disks and database (`playwright.config.ts`) and run a backup from the list.

## How it runs the rules

In the backend these modules share the work.

- `rules/` holds the model, checks and routes of the rules (`mod.rs`), their schedules, filters and rename, and the encryption of their passwords (`secrets.rs`).
- `runs/` starts the executions. `runner.rs` runs one at a time per rule (at most two together), shows it among the operations of the launcher and writes its outcome (`last_run_*`). `scheduler.rs` computes the next run with `systemd-analyze calendar` and `watcher.rs` watches the sources of the real-time rules, cloud ones included, with `notify`. Uploads have a place of their own, so they never hold back the local backups.
- `files/` works on the disks. `walk.rs` visits the source and decides what is new, changed or gone, for any destination that implements `Place`. `sync.rs` is the destination on a disk, which copies, renames and mirrors one folder at a time, keeping in `rule_files` the files it copied and the key that encrypted each copy, and hands the originals of an encrypting rule to the engine in batches, which writes the encrypted copies in the destination. `cloud.rs` is the destination on a cloud disk. It uploads the originals, or the encrypted copies made in a hidden folder of the source disk in groups and removed once uploaded, and recognizes its own files by the note saved with each. `archive.rs` prepares a folder of links in the state of the app and writes the archive of the whole folder, and it removes the archives a mirror made in another form. `parts.rs` shares the files of a mirror among independent archives and keeps in `archive_files` which part holds each one. `packer.rs` writes the archive of a single file, which `sync.rs` uses in place of the plain copy. `seven_zip.rs` starts 7z with the password on standard input, never on the command line, and handles the pieces of a divided archive. `exif.rs` reads the dates of a photo without a library, only from the structures that lead there, and `naming.rs` gives each copy its name. `storage.rs` resolves the logical paths on the disks of the launcher registry and refuses a disk that is not mounted, and `trash.rs` moves what a run removes into the disk trash.
- `launcher/` talks to the launcher. `client.rs` uses its socket (`NAS_LAUNCHER_SOCKET`) for the background flag and the operations, `cipher.rs` for the keys and the jobs of the encryption engine, `cloud.rs` for the cloud disks, and `access.rs` admits on the app socket only the launcher.

The work on files runs on blocking threads, never on the two workers of the server. In development, without a registry, the paths are relative to `NAS_STORAGE_ROOT` (or `backend/data/storage`), and `NAS_BACKUP_7Z` replaces the 7z program.

## Dependencies and shared library

Dependencies, lockfiles and the use of `@valeriogc/nas-base-app` follow the section "For the
applications" of `DEVELOPMENT.md` in nas-base-app. In short, run `pnpm run lock:npm` after
`pnpm add`, `update` or `remove`, and keep a token with `read:packages` in `~/.npmrc` to install
the library.

## Checks

```bash
pnpm install
pnpm run format:check
pnpm run lint
pnpm run type-check
pnpm test
pnpm run test:e2e
pnpm run test:coverage
cargo fmt --manifest-path backend/Cargo.toml --all --check
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path backend/Cargo.toml
pnpm run nas:package
pnpm run nas:test
```

`pnpm run format` applies Prettier, ESLint and `format-sfc-spacing.mjs`, while `pnpm run format:sfc` runs only the last step. The E2E tests start their own Vite on port 14217 and Axum on `nas-backup-manager-e2e.sock`, with temporary storage and database, and never reuse a development server. `release:merge` creates commit and tag, so try it only in an isolated temporary Git repository.

The package must work even when moved out of the checkout, so do not reference `external-apps/` or files of the launcher. For the full contract see [APPS.md](APPS.md).

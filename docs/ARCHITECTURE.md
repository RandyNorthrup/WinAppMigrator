# Architecture

WinAppMigrator is a Rust workspace organized into seven crates with strict role
and privilege boundaries.

## Workspace Crates and Dependency Structure

```text
winappmigrator-gui (winappmigrator.exe — builder app, embeds stub + client)
 ├── winappmigrator-core   (discovery, footprint, packaging, restore, verify)
 ├── winappmigrator-ui     (shared egui design system, accessibility, hardening)
 ├── winappmigrator-link   (LAN discovery + SPAKE2 / ChaCha20-Poly1305 channel)
 └── winappmigrator-i18n   (24-language Fluent catalogs, compressed at build time)

winappmigrator-installer (winappmigrator-installer.exe — unsigned SFX stub)
 ├── winappmigrator-core   (sole caller of restore, journal, and rollback)
 ├── winappmigrator-ui
 └── winappmigrator-i18n

winappmigrator-client (winappmigrator-client.exe — read-only Windows 7+ agent)
 ├── winappmigrator-link
 └── winappmigrator-i18n
```

Key architectural invariants:

1. **Builder vs. installer separation:** `winappmigrator-gui` only discovers and
   packages; it never writes target installations. Restore, change journaling,
   and rollback live in `winappmigrator-core`, and `winappmigrator-installer` is
   their sole caller.
2. **Unsigned stub embedded inside signed app:** `winappmigrator.exe` embeds
   `winappmigrator-installer.exe` and `winappmigrator-client.exe` at build time
   (`crates/winappmigrator-gui/build.rs`). Only the app and client are signed in
   release builds; the installer stub stays unsigned so a package can never be
   hidden inside an Authenticode certificate table (see [signing.md](signing.md)).
3. **Read-only network client:** `winappmigrator-client` takes a volume shadow
   snapshot on an older Windows PC (Windows 7 through 11, 32-bit `i686` build)
   and serves read-only file and metadata requests over a mutually authenticated,
   encrypted link (`winappmigrator-link`).

## Core Data Flows

### 1. Discovery and Footprint Analysis (`winappmigrator-core`)

`source_fs` and `system_context` abstract four read-only sources behind one
interface:

- **Live PC:** direct local filesystem and registry.
- **Connected drive:** another Windows volume mounted on a drive letter (loads
  offline registry hives into isolated temporary keys and cleans them up).
- **Disk image (`disk_image.rs`):** read-only `.vhd`/`.vhdx` attachment.
- **Network PC (`remote.rs`):** requests routed through `winappmigrator-link`
  under a synthetic `\\?\WAMLINK-<id>\` prefix that Windows refuses to open via
  local file APIs.

Layered scanners (`app_inventory`, `install_source`, `file_discovery`,
`registry_scan`, `service_scan`, `task_scan`, `shortcut_scan`, `env_scan`,
`integration_scan`, `license_scan`, `pe_scan`, `dll_resolver`,
`runtime_detection`, `near_match`) build a deterministic footprint report, while
`secret_rules` and `account_settings` strip credentials and optional account
data before packaging.

### 2. Packaging and Self-Extracting Output (`archive.rs`, `packer.rs`, `zip_stream.rs`)

- Each file is read once, SHA-256 hashed, and streamed into a ZIP payload
  appended directly to the embedded `winappmigrator-installer.exe` stub (or
  written as a paired `.exe` loader + `.wamdata` archive when over Windows'
  4 GiB executable launch limit), followed by a hash-verified footer.
- `account_traces` performs a final pass over package metadata when User Data is
  off to report any residual account or computer traces.
- Required Microsoft runtimes (Visual C++ / .NET) are downloaded over HTTPS,
  verified for a valid Microsoft Authenticode signature (`authenticode.rs`), and
  embedded.

### 3. Review, Restore, Verification, and Rollback (`restore_review.rs`, `restore_policy.rs`, `restore.rs`, `journal.rs`, `rollback.rs`, `verify.rs`)

- `restore_review` evaluates the entire package against the target PC before any
  write occurs (`--dry-run` by default in CLI mode; explicit review screen in
  GUI mode).
- `restore_policy` enforces allowlists/denylists over target paths, registry
  keys, services, drivers, scheduled tasks, shortcuts, COM/file associations,
  and firewall rules.
- `restore` pins target directories to detect symlink races, writes a change
  journal under `%ProgramData%\WinAppMigrator\installs` (administrators-only
  ACL), installs and hash-verifies every file (`verify.rs`), carves an unsigned
  uninstaller from the stub, and rolls back automatically via `rollback.rs` on
  cancellation or error.

### 4. Encrypted Link Protocol (`winappmigrator-link`)

- **Discovery (`discovery.rs`):** UDP broadcast carrying a 64-bit OS-random
  query nonce (`getrandom::fill`). Discovery is unauthenticated and only locates
  candidate addresses.
- **Pairing & Transport (`channel.rs`):** SPAKE2 over Ed25519 with a 6-digit
  ephemeral code, transcript-bound HKDF-SHA256 derivation into separate
  builder-to-client and client-to-builder ChaCha20-Poly1305 keys (with immediate
  zeroization of raw shared secrets and derived key buffers), explicit key
  confirmation, and monotonic 64-bit counter nonces with exhaustion checks.

### 5. UI and Internationalization (`winappmigrator-ui`, `winappmigrator-i18n`)

- Shared `egui`/`eframe` UI layer forced to Direct3D 12 (`wgpu`), honoring
  Windows high-contrast themes, text scaling, reduced motion, RTL bidirectional
  layout (`bidi.rs`), and AccessKit screen-reader semantics
  ([ACCESSIBILITY.md](ACCESSIBILITY.md)).
- All 24 Fluent locale catalogs are deterministically sorted and deflate-compressed
  at build time (`crates/winappmigrator-i18n/build.rs`).

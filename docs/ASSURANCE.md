# Security Assurance Case

This document explains why WinAppMigrator meets its security requirements
([SECURITY.md](../SECURITY.md)), summarizing its threat model, trust boundaries,
secure design principles, and defenses against common implementation weaknesses.

## 1. Security Claims and Requirements

WinAppMigrator handles elevated Windows application extraction and restoration.
Its core security claims (documented for users in [SECURITY.md](../SECURITY.md))
are:

1. **No silent modification:** Neither the builder nor the installer changes the
   system without explicit user review and action (`--apply` or **Install**).
2. **Least-privilege separation across binaries:** The builder never executes
   restore code, the network client is strictly read-only, and the installer
   stub is never signed.
3. **Resistance to hostile source drives and malformed packages:** Path
   traversal, symlink/junction escapes, unsafe registry/service/task targets,
   and tampered payloads are rejected before or during restore.
4. **Credential hygiene:** Detected credentials are never packaged, and logs
   record paths and key names only — never secret values, license contents, or
   environment variable values.
5. **Process and supply-chain hardening:** Elevated binaries resist DLL
   hijacking and untrusted environment variables, runtime downloads require
   valid Microsoft Authenticode signatures, and release builds separate build,
   signing, and publishing jobs.

## 2. Threat Model and Trust Boundaries

| Trust Boundary | Untrusted / Lower-Trust Side | Higher-Trust Side | Primary Threats & Controls |
| --- | --- | --- | --- |
| **Source drive / disk image -> Builder** | Pulled drive, `.vhd`/`.vhdx`, or installed app files/registry | Elevated `winappmigrator.exe` | Symlinks pointing back to host OS, malicious registry/task definitions, credential leakage. Controlled by link rejection (`source_fs.rs`, `file_discovery.rs`), isolated offline hive mounts, and `secret_rules.rs` stripping. |
| **LAN -> Network Client / Builder** | Local network traffic (eavesdropping, spoofing, tampering, replay) | Paired `winappmigrator-gui` and `winappmigrator-client` | MITM, offline password guessing, message replay/reflection, path escape, and a modified builder asking for credentials. Controlled by SPAKE2 (Ed25519) + transcript-bound HKDF-SHA256 + directional ChaCha20-Poly1305 counter nonces (`winappmigrator-link/src/channel.rs`), OS-random discovery nonces, strict root-relative path validation (`paths.rs`), and a client-side refusal of Windows' credential stores and of files named as password or key stores, whoever has paired (`secrets.rs`). |
| **Unprivileged local process -> Elevated executable** | Standard user account (`PATH`, `TEMP`, `WGPU_*`, side-by-side DLLs, writable folders) | Elevated `winappmigrator.exe`, `winappmigrator-installer.exe`, `winappmigrator-client.exe` | DLL sideloading, environment hijacking, post-UAC executable swap, TOCTOU symlink swaps. Controlled by `/DEPENDENTLOADFLAG:0x800`, `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`, static CRT (`+crt-static`), CFG/`/CETCOMPAT` (x64) + ASLR/DEP linker flags, fixed tool environment from admin-only registry paths, client self-copy into `%ProgramFiles%`, verified `FILE_SHARE_READ`-locked installer self-open (`open_running_executable()`), handle-relative directory walking and pinning with kernel final-path and link-count verification (`privilege.rs`, `file_discovery.rs`), and `FILE_FLAG_OPEN_REPARSE_POINT` settings I/O (`window.rs`). |
| **Self-extracting package -> Target PC** | Installer `.exe` (potentially modified or crafted) | Elevated `winappmigrator-installer.exe` and target Windows OS | Arbitrary file overwrite, system/security registry tampering, hijacking existing services/tasks/COM, certificate-table smuggling (CVE-2013-3900). Controlled by single-handle verified self-open (`open_running_executable()`), footer SHA-256 verification before reading, refusing signed stubs and ignoring certificate tables, `restore_policy.rs` allowlists/denylists, preview-before-install, and journaled rollback. |
| **External runtime download -> Installer** | Network / Microsoft download endpoints or `winget` | Elevated builder / installer | MITM, oversized responses, or tampered runtime installers. Controlled by HTTPS enforcing TLS 1.2+ with default TLS certificate verification (`ureq` + `native-tls`), bounded streaming downloads, and Microsoft Authenticode signature verification (`authenticode.rs`) both at download and before execution. |
| **CI build -> Release signing -> Publishing** | Repository code and crates.io dependencies | Azure Artifact Signing OIDC role & GitHub Releases | Supply-chain compromise of signing credentials. Controlled by strict 7-job isolation in `.github/workflows/release.yml` (`check`, `licenses`, `client`, `sign-client`, `build`, `sign`, `publish`; see [signing.md](signing.md)): build/check/license jobs hold no secrets, signing jobs run no repo/crates.io code, publisher subject checks are anchored (`^CN=Randy Northrup(,|$)`), and publishing cannot sign. |

Residual risks that cannot be fully eliminated without breaking core design
constraints (such as unsigned installer origin, post-install writability outside
protected folders, and the narrow live-PC scan / client pre-copy windows) are
openly documented in [SECURITY.md — Known gaps](../SECURITY.md#known-gaps) and
tracked in [docs/PLAN.md](PLAN.md).

## 3. Secure Design Principles Applied

Following Saltzer and Schroeder's secure design principles:

- **Least Privilege & Separation of Privilege:** Restore code is reachable only
  from `winappmigrator-installer`; `winappmigrator-client` exposes read-only
  RPCs only; CI release jobs split build, Azure OIDC signing, and publishing
  into separate jobs with minimal `permissions` tokens.
- **Fail-Safe Defaults:** Installer CLI defaults to dry-run preview unless
  `--apply` is passed; User Data and License Data options default conservatively
  and strip credentials unconditionally; `restore_policy.rs` refuses unknown or
  dangerous system modifications; unknown elevation status fails closed.
- **Complete Mediation:** Every file path, ZIP entry, registry key, service,
  scheduled task, shortcut, COM registration, and firewall rule passes through
  one shared review and policy layer (`restore_review.rs`, `restore_policy.rs`)
  both for preview and immediately prior to installation.
- **Economy of Mechanism:** Single Rust workspace with minimal FFI (`unsafe`
  denied workspace-wide except `crates/winappmigrator-ui/src/hardening.rs`, which
  wraps `kernel32` DLL-search/path/mapping calls and `ntdll`
  `NtAreMappedFilesTheSame`) and standard reviewed cryptographic primitives.
- **Open Design:** Full MIT-licensed source, documented threat model and gaps,
  signed releases with GitHub build attestations (`gh attestation verify`), and
  repeatable builds (`/BREPRO`).
- **Psychological Acceptability:** Plain-language consent review lists every
  change before installation, explicitly flags warnings and unsigned installers,
  and never hides elevated actions.

## 4. Common Implementation Weaknesses Countered

| Weakness (CWE) | How WinAppMigrator Counters It | Verification / Evidence |
| --- | --- | --- |
| **Memory corruption & exploit mitigations (CWE-119, CWE-787, CWE-416)** | Written in safe Rust with `unsafe_code = "deny"` workspace-wide (only `hardening.rs` wraps `kernel32` DLL-search and live-image queries), `unwrap_used` / `expect_used` denied by Clippy, plus Control Flow Guard (`-C control-flow-guard`), `/CETCOMPAT` (x64), `/DYNAMICBASE`, `/HIGHENTROPYVA`, and `/NXCOMPAT`. | `Cargo.toml` workspace lints; `cargo clippy -- -D warnings` in CI; PE header checks in release/build scripts. |
| **Path traversal, symlink following & TOCTOU races (CWE-22, CWE-59, CWE-367)** | Strict component validation (`reject_unsafe_components`, `paths.rs`), synthetic `\\?\WAMLINK-<id>\` prefix for remote paths, handle-relative directory walking and pinning (`cap-std` `NtCreateFile` with `RootDirectory`) with kernel final-path (`winx`) and single-link (`winapi-util`) verification (`privilege.rs`, `file_discovery.rs`), single-handle verified installer self-open (`open_running_executable()`), and `FILE_FLAG_OPEN_REPARSE_POINT` settings I/O (`window.rs`). | Unit tests in `privilege.rs`, `file_discovery.rs`, `archive.rs`, `hardening.rs`, `window.rs`, and `paths.rs`, plus `elevated_offline_and_profiles.rs` and `elevated_round_trip.rs` hostile-link tests in CI. |
| **DLL search-order hijacking & untrusted environment (CWE-426, CWE-427)** | `/DEPENDENTLOADFLAG:0x800`, `SetDefaultDllDirectories(0x800)`, static CRT (`+crt-static`), fixed tool environment from admin-only registry paths, `WGPU_DX12_AGILITY_SDK_PATH` blocked, client self-relocation to `%ProgramFiles%`. | `elevated_packaging.rs` (poisoned `TEMP`/`ProgramData`/`ProgramFiles`/`SystemRoot`) and `real-windows` CI job planting a stand-in `D3D12Core.dll`. |
| **Weak or hard-coded cryptography / RNG (CWE-327, CWE-330, CWE-798)** | Standard FLOSS RustCrypto crates (`spake2` Ed25519, `hkdf` SHA-256, `chacha20poly1305`), OS CSPRNG via `getrandom::fill` for SPAKE2 and discovery nonces, zeroized shared/derived keys, monotonic counter nonces. | `winappmigrator-link` unit tests; GitHub CodeQL Rust security queries (`0` open alerts). |
| **Sensitive information exposure in logs or packages (CWE-312, CWE-532)** | `secret_rules.rs` strips credentials from files, registry, environment, services, tasks, and shortcuts; logs record paths and key names only, never values. | `crates/winappmigrator-core/tests/log_has_no_secrets.rs` and canary scans across unpacked packages and logs in `elevated_round_trip.rs` and `elevated_real_apps.rs`. |
| **Download of code without integrity check (CWE-494)** | HTTPS downloads enforcing TLS 1.2+ with default certificate verification (`ureq` + `native-tls`), bounded streaming size caps, Microsoft Authenticode signature verification (`authenticode.rs`), and SHA-256 package verification before restore. | `authenticode.rs` tests; live runtime download & signature checks in `elevated_round_trip.rs` and `elevated_real_apps.rs`. |
| **Vulnerable third-party dependencies (CWE-1395)** | Locked `Cargo.lock` checked by `cargo audit` and `cargo deny check` on every CI push, plus GitHub Dependabot alerts and grouped security updates. | `.github/workflows/ci.yml`, `deny.toml`, `.cargo/audit.toml`, GitHub Dependabot. |
| **Credential leaks in source control (CWE-798)** | GitHub Secret Scanning and Push Protection enabled; Azure signing uses OIDC federation with zero stored signing secrets or certificates. | GitHub Security settings; `.github/workflows/release.yml`. |

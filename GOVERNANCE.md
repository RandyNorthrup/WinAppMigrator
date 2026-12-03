# Governance

## Governance Model

WinAppMigrator uses a single-maintainer governance model.

- The project owner and lead maintainer makes final decisions on scope, design,
  pull request merges, security responses, and releases.
- Changes are proposed publicly through GitHub Issues and Pull Requests on
  [RandyNorthrup/WinAppMigrator](https://github.com/RandyNorthrup/WinAppMigrator).
- Design boundaries and non-goals are documented in [docs/PLAN.md](docs/PLAN.md)
  and [CONTRIBUTING.md](CONTRIBUTING.md) so contributors know up front what fits
  the project.
- Disputes are resolved in public issue or pull request threads with a written
  rationale from the maintainer.

## Roles and Responsibilities

| Role | Current Holder | Responsibilities |
| --- | --- | --- |
| **Owner / Maintainer** | Randy Northrup (`@RandyNorthrup`) | Reviews and merges pull requests, triages issues, responds to private security advisories, enforces [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), cuts signed releases, and maintains CI and website deployments. |
| **Contributors** | Community members submitting issues, translations, documentation, or pull requests | Follow [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), include automated tests for new features and bug fixes, and discuss large changes in an issue first. |
| **Security Reporters** | Anyone reporting a vulnerability privately | Report security issues through [GitHub Security Advisories](https://github.com/RandyNorthrup/WinAppMigrator/security/advisories/new) following [SECURITY.md](SECURITY.md). |

## Access Continuity

To ensure WinAppMigrator can continue with minimal interruption if the owner is
incapacitated, unavailable, or steps down:

- A designated trusted backup holder has offline access to the owner's account
  credentials and handover instructions covering the GitHub repository,
  `winappmigrator.com` domain/DNS, and Azure Artifact Signing release access.
- Within one week of confirmation that the owner can no longer maintain the
  project, the backup holder can triage or close issues, accept pull requests,
  publish security releases, or transfer maintainership.
- Because WinAppMigrator is MIT-licensed and builds entirely from public source
  code, anyone may also fork and redistribute it under [LICENSE](LICENSE).

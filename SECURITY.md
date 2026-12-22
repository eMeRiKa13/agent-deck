# Security policy

## Supported version

Agent Deck is currently distributed as source code only. Security fixes target
the latest commit on the `main` branch. No downloadable binary is maintained or
supported by this project.

## Report a vulnerability

Use [GitHub private vulnerability reporting](https://github.com/eMeRiKa13/agent-deck/security/advisories/new)
to report a security issue. Do not disclose a suspected vulnerability in a
public issue, discussion, or pull request.

Include the affected files or versions, reproduction steps, expected impact,
and any suggested mitigation. Use synthetic data. Omit real transcripts,
database files, cookies, tokens, local paths and identifying screenshots.
Reports are reviewed on a best-effort basis. This project does not promise
a response or remediation deadline.

## Sensitive data boundary

Agent Deck reads local conversation data and authenticated provider sessions.
Provider tokens stay in the Rust backend and are not serialized to the Vue
interface. A security report is especially helpful if it identifies a path that
could expose credentials, conversation content, or local files outside this
boundary.

## Security maintenance

The [CI workflow](./.github/workflows/ci.yml) runs on pushes to `main` and pull
requests. The security checks also run on Mondays at 06:17 UTC and on manual
dispatch. These two modes skip the frontend and macOS builds. If a scheduled
run is missing, check the Actions tab. GitHub can [disable schedules after
60 days of inactivity in public repositories](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule).

The workflow uses a read-only repository token and disables Git credential
persistence. Verify [action commit pins](https://docs.github.com/en/actions/reference/security/secure-use#using-third-party-actions)
against their upstream repository before merging changes. Review both lockfile
diffs and keep provider smoke tests out of CI.

### Local checks

Use pnpm from `package.json`, Python 3.11 or newer, and a stable Rust toolchain.
CI uses `cargo-audit` 0.22.2. Install it if needed with
`cargo install cargo-audit --locked --version '=0.22.2'`.

```bash
pnpm audit --audit-level high
cargo audit --file src-tauri/Cargo.lock
python3 -IB -m unittest discover -s .github/scripts
python3 -I .github/scripts/check_tauri.py
```

The pnpm audit includes development dependencies and fails on high or critical
advisories. Cargo audits the complete lockfile. Vulnerabilities fail the job.
Review informational warnings separately. If a registry or database is
unreachable, repeat the audit before considering it complete.

### Tauri advisory review

[GHSA-w28w-mhc8-qvjv](https://github.com/tauri-apps/tauri/security/advisories/GHSA-w28w-mhc8-qvjv)
motivates a separate check for stable Tauri 2.11.6 or later in the 2.x series.
CI checks every locked copy. Scheduled and manual runs also compare the
[publisher's advisories](https://github.com/tauri-apps/tauri/security/advisories)
with the [recorded IDs and update dates](./.github/scripts/tauri-advisories.json).
To repeat this comparison locally, run the following in a shell with `curl`.

```bash
(
  response=$(mktemp) || exit 1
  trap 'rm -f "$response"' EXIT
  curl -q --fail --silent --show-error --retry 2 --max-time 30 \
    'https://api.github.com/repos/tauri-apps/tauri/security-advisories?state=published&sort=updated&per_page=100' \
    --output "$response" &&
  python3 -I .github/scripts/check_tauri.py "$response"
)
```

A new, changed or missing advisory requires review. This signal alone does
not establish exposure. Compare affected versions, target OS, features and
IPC permissions with Agent Deck. Record the decision in the change review,
apply any necessary patch and test it before updating the relevant IDs and
dates. Investigate missing entries or an invalid response before editing the
baseline. A full page of 100 results requires pagination support.

### Dependency updates

[Dependabot](./.github/dependabot.yml) targets pnpm at the root and Cargo under
`/src-tauri`. Routine version PRs for these two ecosystems are disabled.
[Security updates have separate settings and limits](https://docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference#open-pull-requests-limit).
Verify alert and security update settings in GitHub before relying on them.
GitHub Actions version updates are grouped monthly, with at most one open
version PR and major upgrades excluded. Review each proposed pin manually.

### RustSec follow-up

The December 22, 2026 lockfile audit reported 14 warnings and no vulnerabilities.
Recheck this snapshot after dependency changes. For Apple Silicon, compare
`cargo tree --locked --manifest-path src-tauri/Cargo.toml --target aarch64-apple-darwin -e normal`
with `-e normal,build` before assessing runtime impact.

| Target and warning | Maintenance action |
| --- | --- |
| Apple Silicon normal dependencies include [chrono 0.4.45](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) and five unmaintained `unic-*` crates | Evaluate a maintained timestamp parser separately. Track upstream changes to `tauri-utils` and `urlpattern`. |
| Apple Silicon also resolves the [yanked](https://doc.rust-lang.org/cargo/commands/cargo-yank.html) `pin-project-lite 0.2.17` | Review a compatible replacement in a targeted lockfile change. |
| Outside the Apple Silicon normal and build graphs, [glib](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) and [rustix](https://rustsec.org/advisories/RUSTSEC-2026-0486.html) have soundness warnings | Reassess before targeting other platforms. |
| The same excluded graph contains unmaintained `proc-macro-error`, `zbus_names`, `zvariant` and `zvariant_derive`, plus yanked `async-executor 1.14.0` | Track upstream replacements. Keep all warnings visible. |

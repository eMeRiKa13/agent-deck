<p align="center">
  <img src="./agent-deck-logo.png" alt="Agent Deck" width="100%">
</p>

# Agent Deck

Agent Deck is a read-only macOS dashboard that brings your Codex, Claude, and Grok Build activity into one place.

Agent Deck is an independent source project. It is not affiliated with,
endorsed by, or sponsored by OpenAI, Anthropic, Anysphere, GitHub, or Corsair.

It was built specifically for the [CORSAIR XENEON EDGE 14.5-inch LCD touchscreen](https://www.corsair.com/fr/fr/p/monitors/cc-9011311-ww/corsair-xeneon-edge-14-5-lcd-touchscreen-white-cc-9011311-ww). The display’s native 2560 × 720, 32:9 canvas shaped Agent Deck’s three-pane layout and touch-friendly sizing.

![Agent Deck showing active sessions and usage at 2560 × 720](./agent-deck-2560x720.png)

## A companion display for AI coding sessions

Codex, Claude, and Grok Build each keep their conversations and usage information in a different place. Agent Deck turns those separate sources into a single, glanceable workspace.

The app is designed to stay open beside your main display or on a dedicated touchscreen. At a glance, you can see which agents are working, which sessions need attention, what happened in the selected conversation, and how much of each subscription quota you have used.

Agent Deck is intentionally passive. It does not create sessions, send prompts, resume work, or change provider settings.

## What you can monitor

- Recent Codex, Claude, and Grok Build sessions in one unified list.
- Working, waiting, completed, and attention-required states.
- The selected conversation’s summary, recent events, model, branch, duration, and token count.
- Available plan limits, reset times, credits, and usage measurements.
- Provider availability and partial-data warnings.
- Automatic refresh every 15 seconds without interrupting the interface.

On narrower displays, Agent Deck keeps sessions and usage visible while opening conversation details in a slide-over panel.

The interface follows your light or dark system appearance and supports English and French. A manual language choice is stored locally.

## Understand the local data boundary

Agent Deck has no account system and no dedicated cloud service. Its Rust adapters read the files and authenticated sessions already created by the installed desktop applications.

| Provider | Conversations | Usage |
| --- | --- | --- |
| Codex | `~/.codex/state_5.sqlite` and JSONL rollouts | The `codex app-server` bundled with the Codex app |
| Claude | `~/.claude/projects` and Claude Desktop session metadata | Live Claude Desktop usage, or Anthropic OAuth when no Desktop cookie store exists |
| Grok Build | `~/Library/Application Support/Cursor/User/globalStorage/state.vscdb` | Usage summary using the existing local session |

Local databases are opened in read-only mode. Conversation titles, summaries,
activity, project names, and usage measurements are serialized to the local Vue
interface for display. Credentials and tokens remain in the Rust backend and
are never serialized to Vue or written by Agent Deck. The quota contract excludes
account email addresses. Subagent summaries omit internal paths, timestamps and
token counts. Provider errors use fixed messages in the interface. Raw provider
errors are discarded before logging or serialization.

> These local formats are implementation details rather than stable public APIs. Updates to Codex, Claude, or Grok Build may require adapter changes.

### Local access and display limits

The main WebView can request the dashboard, select an About link by name and
locale, drag the title bar and toggle maximization. Rust resolves the external
URL. The WebView only navigates to the dashboard document and cannot create
new windows. Conversation markup, links and code are displayed as text.

On macOS, the file readers reject symbolic links. Keep provider data in its
standard locations. Codex activity must come from JSONL files under
`~/.codex/sessions` or `~/.codex/archived_sessions`. If a rollout is missing or
unreadable, the dashboard can still show the thread header. Release builds
look for the Codex executable inside ChatGPT.app or Codex.app in `/Applications`
or `~/Applications`. Only debug builds accept an absolute `CODEX_PATH` override.

Each provider returns at most ten sessions. For unusually large conversations
the dashboard prioritizes recent activity and labels partial history.

| Source | Maximum history read per conversation |
| --- | --- |
| Codex | Most recent 512 KiB and 8,192 records |
| Claude | Most recent 16 MiB and 16,384 records |
| Grok Build | Up to 16 MiB across the latest 2,048 stored bubbles |

Claude records and Grok Build bubbles over 2 MiB are skipped. When the input is
incomplete, totals that would require the missing records are omitted.
The interface receives up to 20 turns and 128 events per session. Encoded
limits are 120 KiB per session, 64 KiB per provider's quota and 4 MiB for
the entire dashboard. Oversized activity is trimmed first. If the remaining
session metadata alone exceeds the limit, that session is omitted.

### Network access

Agent Deck has no dedicated cloud service and does not upload conversations to
an Agent Deck server. The Rust backend makes these authenticated requests only
to retrieve account and quota information:

| Provider | Destination | Purpose |
| --- | --- | --- |
| Codex | The local `codex app-server` process | Read the authenticated account and rate limits. The Codex process manages its own provider connection. |
| Claude | `https://api.anthropic.com/api/oauth/usage` | Read usage when the Desktop cookie store is absent and local OAuth credentials are available. |
| Claude Desktop | `https://claude.ai/api/organizations` and `/api/organizations/{id}/usage` | Read the active Desktop organization's current limits using its existing session. |
| Grok Build | `https://cursor.com/api/usage-summary` | Read plan usage using the existing local session. |

Direct quota requests use HTTPS, reject redirects and time out after 15 seconds
per request. Each response and the local Codex quota exchange are limited
to 2 MiB. Agent Deck sends no conversation content in these requests.
The About panel can open allow-listed GitHub, Enchanter, and Corsair pages after
you select their links. The Vue frontend cannot initiate arbitrary external
connections.

Grok Build (formerly Cursor) still uses the Cursor storage directory. For an
encrypted IDE session, macOS may ask for access to **Cursor Safe Storage**.
The Rust adapter uses only the active access token and never refreshes it.
When a usage request fails without a sign-out or access denial, the IDE's
active local plan can replace the meters. The card labels this plan as local
and omits percentages and measurement times.

On macOS, live Claude Desktop usage reads only the `sessionKey` and
`lastActiveOrg` cookies from Claude's own cookie database, opened read-only.
macOS may ask for access to the **Claude Safe Storage** Keychain item on the
first refresh. Cookie decryption stays in Rust, and no credentials are saved by
Agent Deck or exposed to Vue. The selected organization is checked against the
authenticated session; multiple organizations without an active selection are
reported as unavailable rather than guessed. Browser cookie stores are not used.

On macOS, only the absence of both Desktop cookie stores enables the Claude
Code OAuth fallback. An unreadable database, missing or expired session,
ambiguous organization, denied access or network failure never triggers
a switch to another account. OAuth reads the local credentials file or, if
absent, the **Claude Code-credentials** Keychain item. Agent Deck does not
refresh OAuth tokens. A failed Keychain read pauses retries for that item for
ten minutes in the running process, including manual refreshes.

Claude's current `limits[]` measurements take precedence over legacy usage
fields. The Desktop `plan-usage-history.json` file is no longer used for quotas,
because newer Desktop versions can record zero placeholders there. Both current
`codex-cli/` bundles and older Codex binary locations are supported, without
requiring a separate CLI installation.

Usage percentages consistently mean **used**, with a live countdown until each
provider-reported reset. Exact dates, credits, costs, and model-specific limits
are available by tapping a provider to open its read-only detail panel. Claude’s
Fable limit stays visible alongside the weekly quota when reported. Missing quotas
are marked unavailable. An interrupted provider request can reuse a marked
reading for up to ten minutes from its original refresh if Rust can match
the current account or session and, for Claude Desktop, the organization.
Rust keeps a process-local comparison value and sends only the matching
timestamp to the interface. A full refresh clears old measurements on sign-out,
access denial, unknown or changed identity, or a failed IPC exchange. A new
successful reading replaces the previous one. Session-only polls do not check
account status or extend the lifetime of a reading.

Codex windows are named from their actual
duration; Grok Build's monthly model allowances share the reported billing-cycle end.

Free full-reset offers are shown only when explicitly returned by the provider:
Codex's `rateLimitResetCredits`, or Claude's `cedar_ember.grants` from the usage
request with `?cedar_ember=1`. Only counts and expiration dates reach Vue; grant
identifiers are not exposed. Expired offers are hidden, and Agent Deck never
calls a redemption endpoint or resets a quota.

## Run Agent Deck from source

Agent Deck does not provide an official downloadable binary. Build and run it
from source. The current release is tested on Apple Silicon; Intel Macs and
other operating systems are not verified.

You need macOS, Node.js 22.12 or later, pnpm 10.34.10, a stable Rust toolchain, and at
least one supported app that has already been used on the Mac.

```bash
git clone https://github.com/eMeRiKa13/agent-deck.git
cd agent-deck
pnpm install --frozen-lockfile
pnpm dev:desktop
```

Tauri starts the frontend at `http://127.0.0.1:1421` and opens the native macOS window. Agent Deck refreshes local sessions every 15 seconds and usage quotas every 2 minutes. A manual refresh updates both immediately.

To work on the interface in a browser without reading local application data, run the demo adapter:

```bash
pnpm dev
```

## Develop and verify

Agent Deck uses Tauri 2 and Rust for local data access, with Vue 3, TypeScript, Vue I18n, Vite, and Tailwind CSS for the interface.

Run the frontend checks:

```bash
pnpm typecheck
pnpm test
pnpm build
```

Run the Rust checks:

```bash
PATH="$HOME/.cargo/bin:$PATH" cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
PATH="$HOME/.cargo/bin:$PATH" cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
PATH="$HOME/.cargo/bin:$PATH" cargo test --locked --manifest-path src-tauri/Cargo.toml
```

Compile the desktop application without creating an installer.

```bash
pnpm build:desktop --ci --no-bundle -- --locked
```

[CI](./.github/workflows/ci.yml) runs these checks on pushes to `main` and pull
requests. The Monday security run and manual **Run workflow** option run only
the dependency and Tauri advisory checks. See [Security maintenance](./SECURITY.md#security-maintenance)
for local audit commands, the review process and Dependabot settings.

Cargo keeps compiled dependencies and incremental build caches in `src-tauri/target/`.
The directory is ignored by Git and can be safely regenerated. If it grows
too large, reclaim the space with:

```bash
pnpm clean:rust
```

Development and test profiles keep line tables for useful Rust backtraces but
omit debug symbols from third-party dependencies to limit future growth. Use
`CARGO_PROFILE_DEV_DEBUG=2` temporarily when a native debugging session needs
full symbols.

The default test suite uses synthetic data. The following optional smoke tests
access real conversation history and provider sessions, can contact providers
and may prompt for Keychain access. Keep them out of CI and routine verification.
Run them only with explicit permission on the relevant Mac.

```bash
PATH="$HOME/.cargo/bin:$PATH" cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored
```

## Project structure

```text
src/                    Vue interface and browser demo data
src/components/         Dashboard components
src/composables/        Polling and application state
src-tauri/src/providers Codex, Claude, and Grok Build adapters
src-tauri/              Tauri configuration and Rust backend
```

## Privacy

Agent Deck runs locally. It does not upload conversations to an Agent Deck service or expose credentials collected by the provider adapters to the frontend.

Report security issues through the private process in [`SECURITY.md`](./SECURITY.md).

## License and trademarks

Agent Deck source code is available under the [MIT License](./LICENSE).
Third-party icons, names, and trademarks remain the property of their
respective owners; see [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).

This repository is published as a showcase and does not currently accept
unsolicited issues or pull requests. See [`CONTRIBUTING.md`](./CONTRIBUTING.md).

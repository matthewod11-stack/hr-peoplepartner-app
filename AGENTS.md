# People Partner Desktop App

This repository contains the public MIT-licensed source for the commercial
People Partner macOS application. It is a Tauri 2 application with a React 18
and TypeScript frontend, a Rust core, SQLite storage, and a Cloudflare Worker
for the metered trial path.

The parent `/Users/homebase/Projects/hr-peoplepartner/AGENTS.md` supplies business
and cross-repository rules. This file adds app-specific constraints.

## Establish current truth

Do not copy status from `CLAUDE.md`. It contains useful architectural history
but also dated versions, test counts, module status, and file references.

For current app work, consult in this order:

1. `package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, code,
   migrations, and `.github/workflows/`
2. Local operational files: `PROGRESS.md`, `PROJECT_STATE.md`, `ROADMAP.md`,
   `DECISIONS.md`, and `features.json`
3. `README.md` and feature-specific plans under `docs/`
4. `CLAUDE.md` and archived documents for historical rationale

The operational files in item 2 are intentionally gitignored. They may be
newer than committed documentation on this machine but may be absent from a
fresh clone. Verify their claims against code before relying on them.

## Session start and repository safety

From this repository, run:

```bash
./scripts/dev-init.sh
```

The script can install missing npm dependencies and runs frontend verification;
read it before using it in a constrained or offline environment. Also inspect:

```bash
git status --short --branch
git branch --show-current
```

The expected production branch is `main`. Preserve unrelated work, generated
fixtures, local databases, Keychain entries, and installed production builds.

## Architecture

- `src/` is the React UI. Components are functional and state is managed with
  React Context and hooks rather than Redux/Zustand.
- `src/lib/tauri-commands.ts` is the typed frontend boundary for Rust IPC.
- `src-tauri/src/commands/` exposes Tauri commands. Keep command handlers thin;
  domain and security logic belongs in Rust modules.
- `src-tauri/src/db.rs` and `src-tauri/migrations/` own SQLite state. Use SQLx
  and parameterized SQL; do not introduce an ORM casually.
- `src-tauri/src/provider.rs` and `providers/` abstract Anthropic, OpenAI, and
  Gemini. Do not hardcode a provider at an individual call site.
- `src-tauri/src/chat.rs`, `pii.rs`, and `audit.rs` form the AI-egress security
  seam.
- `src-tauri/src/documents/` owns discovery, parsing, chunking, watching, and
  local document retrieval.
- `src-tauri/src/recruiting/` contains the gated recruiting pipeline.
- `src-tauri/src/people_map/` contains employee Prep Brief generation.
- `proxy/` is a separate TypeScript Cloudflare Worker package inside this repo.

## Load-bearing product and security invariants

Treat these as requirements unless the user explicitly authorizes a product
decision and the corresponding tests/docs are updated:

- HR data remains local in SQLite; API keys remain in macOS Keychain.
- Sensitive outbound operations stay in Rust. The webview must not gain a path
  that can spoof, bypass, edit, or delete audit records.
- All LLM and recruiting egress must pass through the redaction/audit boundary
  with the correct `EgressSource` and `RedactionPolicy`.
- `RedactionPolicy::Standard` deliberately passes employee names and emails;
  candidate egress additionally redacts email while preserving identity needed
  for sourcing. Do not broaden or narrow either policy accidentally.
- The audit log is append-only. Failed and cancelled streams still require an
  outcome record.
- Provider selection is centralized and must work for BYOK and trial paths.
- Recruiting is gated in two places: `src/lib/featureFlags.ts` and
  `src-tauri/src/commands/recruiting.rs`. Keep both values aligned; the Rust gate
  protects IPC even if the UI is bypassed.
- Prep Briefs must remain grounded, inference-labeled, ephemeral, unavailable
  for sample employees, and structurally prohibited from scoring, ranking,
  grading, tiering, or risk-rating employees. Preserve the allowlist and
  vocabulary-lock tests.
- Trial metering, paid-license behavior, and offline behavior are distinct
  paths. Test the path affected by a change rather than assuming chat coverage
  covers all three.
- License tokens and updater artifacts are cryptographic boundaries. Never
  weaken verification to make a local test pass.

## Development commands

Use the npm scripts so the dev-specific Tauri configuration is applied:

```bash
npm run tauri:dev       # Full app with com.peoplepartner.app.dev identity
npm run dev             # Vite frontend only
npm run type-check      # TypeScript, no emit
npm test                # Vitest/RTL frontend floor
npm run build           # TypeScript plus production Vite build
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
```

The dev config gives the app a separate bundle identifier and Application
Support directory. Do not replace `npm run tauri:dev` with a bare
`cargo tauri dev`; doing so can collide with the installed production app and
its data.

The `pretauri:dev` script force-kills the process listening on port 1420. Before
running it, confirm that the listener is the stale People Partner Vite process;
quiet output alone is not proof that a process is stuck.

For the Worker:

```bash
cd proxy
npm ci
npx tsc --noEmit
```

Do not deploy the Worker or change its production secrets without explicit
authorization.

## Testing and change discipline

Follow red-green-refactor for fixes and new behavior. Add the reproducing test
before the implementation. Existing patterns are colocated Rust `#[cfg(test)]`
modules and frontend `*.test.ts`/`*.test.tsx` files using Vitest, RTL, and the
mock IPC harness.

Minimum verification by scope:

| Scope | Verification |
|---|---|
| Frontend helper/component | Relevant Vitest test, `npm test`, `npm run type-check` |
| Rust/domain/security | Focused Rust test, full `cargo test --manifest-path src-tauri/Cargo.toml` |
| IPC contract | Frontend tests/type-check plus Rust tests |
| Trial Worker | `proxy` type-check and relevant Worker checks |
| Multi-file/release-sensitive | Frontend tests, type-check, Rust suite, `npm run build`, `git diff --check` |

Never claim CI is green from local results. Check the actual GitHub run before
merging or publishing when CI status is part of the task.

## Release boundary

`package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json` must have
the same version. A `v*` tag triggers `.github/workflows/release.yml`, which
builds both Apple Silicon and Intel artifacts, validates entitlements, signs,
notarizes, and creates updater assets.

Do not create tags, publish draft releases, rotate Apple/Tauri keys, deploy the
trial proxy, or modify updater endpoints without explicit authorization. A
successful build is not the same as a published release.

## Documentation

Update `PROGRESS.md`, `ROADMAP.md`, `features.json`, and `PROJECT_STATE.md` only
when their represented state changed. Do not rewrite them for a minor edit.
Use the parent `spec.md` and `decisions.md` for People Map product decisions;
use app `DECISIONS.md` and feature plans for recruiting and app architecture.

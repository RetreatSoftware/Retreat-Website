# Retreat-Website

The web platform of the Retreat ecosystem (catalog, Play, accounts, wallet, inventory, marketplace, rankings).

This file contains project facts and rules only. Personal preferences belong in `CLAUDE.local.md`.

The root `../CLAUDE.md` also applies here. This file may narrow its scope (see "Status") but not relax its rules; its
verification and infrastructure rules apply only once this repository has code that needs them.

## Status

Build step 1 (skeleton) is done (2026-12-09): workspace, config, design tokens, PostgreSQL with migrations, health
check, home page, command registry, script runner with PNG snapshots, check runner, CI. Build step 2 (accounts and
sessions) is done (2026-12-09): sign up, sign in, sign out with email and password, sessions, CSRF, rate limits,
sign-up and sign-in pages, signed-in header; `CURRENT_BUILD_STEP` is 2. Next is step 3. Do not implement beyond what is
explicitly requested; each later build step is its own session. The full specification is
[`../WEBSITE_SPEC.md`](../WEBSITE_SPEC.md) (vision: [`../PLATFORM.md`](../PLATFORM.md)); build order is its section 12.
Scope for now is ROADMAP steps 5 and 6: test balances only, no real currency.

## Layout

- `Cargo.toml`: the workspace (one crate for now). Build-size profile per the root `CLAUDE.md`.
- `config/site.toml`: THE platform name and currency name (compiled in by `config.rs`).
- `crates/retreat_site/`: the service (lib + binary `retreat_site`). Module map in `src/lib.rs`.
  - `assets/tokens.css`: THE design tokens (colors, spacing, sizes, fonts, `--logo-wordmark`). `assets/site.css`
    uses only `var(--...)`.
  - `migrations/`: one `.sql` file per schema change, `<YYYYMMDDNNNNNN>_<what>.sql`; never edit an applied one.
  - `tests/site/main.rs`: the one integration-test binary; one file per area.
- `scripts/verify/`: `all.mjs` (THE gate list), `engine_runner.mjs` (pins the engine's check runner), `*.cmds` scripts.
- `.github/workflows/ci.yml`: fmt, clippy, tests on push.

## Commands

- `node scripts/verify/all.mjs --fast [--verify home]` while working; the full check runs through the check queue:
  `node ../Retreat-Engine-3D/scripts/checks/queue_submit.mjs --wait` after committing.
- `target/debug/retreat_site run-script scripts/verify/<name>.cmds`: a script against a throwaway database and a live
  local server; PNGs in `target/snapshots/<name>.png` (open them).
- `target/debug/retreat_site serve` (needs `RETREAT_DATABASE_URL`; `RETREAT_BIND`, default `127.0.0.1:8080`).
- `target/debug/retreat_site commands`: every registered command id.

## Decisions (agent, build step 1, 2026-12-09)

- **One crate `retreat_site`** until a second one is needed. Server-rendered HTML from plain Rust functions
  (`pages.rs`, `html.rs`) with an escape helper; no template engine. axum + tokio + sqlx (Postgres, no TLS until the
  first managed host).
- **Tests and scripts get PostgreSQL from a throwaway private cluster** (`throwaway_postgres.rs`): `initdb` into the
  temp folder, trust auth on a free 127.0.0.1 port, deleted on drop; one cluster per test that needs a database. It
  needs only the server binaries (found via `RETREAT_PG_BIN`, PATH, `C:\Program Files\PostgreSQL\<v>\bin` or
  `/usr/lib/postgresql/<v>/bin`), never the PC's PostgreSQL 18 service or its password. CI uses the Ubuntu
  runner's preinstalled binaries.
- **Commands:** THE registry is `commands.rs` (`SITE_COMMANDS`). Every spec section 4 id is registered; ones of later
  build steps fail with `not_implemented` naming their step (raise `CURRENT_BUILD_STEP` and replace the stub when
  implementing). `site.home.open` (page `/`) and `site.health.check` are the step 1 commands; the catalog stays
  `site.catalog.open` (step 3). Agents drive the site through `POST /api/v1/commands` `{"line": "..."}`; page links
  carry `data-command` and take their href from the registry.
- **Scripts** (`script_runner.rs`): `.cmds` lines are command lines plus `expect_status`, `expect_text`,
  `expect_error`, `snapshot`. No randomness exists yet; the first step that needs it adds a `seed` line.
- **Snapshots** use Chrome/Edge's own `--headless --screenshot` (no Node packages, no driver), 1280x800, a fresh
  profile per capture deleted afterwards; `RETREAT_BROWSER` overrides the browser.
- **Design-token rule is a test:** `tests/site/design_tokens.rs` fails on a raw color or size in `site.css`, an
  inline style in a page, a second logo slot, or text below WCAG AA on any surface. The wordmark text exists only in
  the `--logo-wordmark` token (shown by `.site-logo::before`), separate from `platform_name` in the config.
- **No wasm32 check here:** the website is a native server only; the root rule about `wasm32` applies to code that
  runs in the browser, which this repository does not have (minimal JS is served as files, not compiled from Rust).
- **Check runner:** the engine's `scripts/checks/run_checks.mjs`, pinned to an engine commit in
  `scripts/verify/engine_runner.mjs` and fetched (sparse, shallow) into `target/engine-runner/`, because the website
  has no Cargo dependency on the engine and the queue's clone has no sibling folders. No timing gates.

## Decisions (agent, build step 2, 2026-12-09)

- **Schema:** `account` (`id`, `display_name`, `email`, `created_at`; email stored trimmed and lowercased, unique),
  `account_password` (Argon2id hash with its own parameters), `account_session` (SHA-256 of the session token only).
  Migration `20261209000002_accounts_and_sessions.sql`. Sign-up inserts `ON CONFLICT (email) DO NOTHING`, so a
  repeated or concurrent sign-up gives `email_taken` and never a second account (tested with two at once).
- **Password hash:** Argon2id v0x13, 19 MiB memory, 2 iterations, 1 lane, 16-byte random salt, 32-byte output (OWASP
  minimum), `password_hashing.rs`. Parameters stored per hash, so raising them later only affects new hashes.
  Sign-in with an unknown email still verifies a dummy hash (same time as a wrong password) and both answer
  `wrong_credentials`. `argon2` and `blake2` build with `opt-level = 3` in dev (workspace `Cargo.toml`) so tests stay
  fast.
- **Input rules** (`account_rules.rs`): email needs one `@` and a dotted domain, at most 254 characters; display name
  3-32 letters, digits, spaces, `_`, `-`, not unique; password 10-128 characters, no composition rules (NIST
  800-63B). Command arguments split on whitespace, so `site.account.signup` display names have no spaces (the form
  allows them).
- **Sessions** (`session_tokens.rs`): 32 random bytes as 64 hex characters in the cookie `retreat_session`
  (`HttpOnly; SameSite=Lax; Path=/`), 30 days absolute from sign-in (not sliding); sign-out deletes the row and
  clears the cookie and is idempotent. Sign-in replaces the browser's previous session and deletes the account's
  expired ones. The database clock (`now()`) is the one clock for expiry. **`Secure` is not set yet** (plain HTTP on
  localhost); add it, and the `__Host-` cookie prefix, with the first HTTPS host.
- **CSRF** (`csrf.rs`): double-submit. Middleware `ensure_csrf_cookie` on every route gives each browser a random
  token in `retreat_csrf` (`HttpOnly; SameSite=Strict`). Forms send it as the hidden field `csrf_token`; the command
  API sends it as the header `x-retreat-csrf` for commands whose `CommandAction::changes_state()` is true
  (sign-up, sign-in, sign-out; every later state-changing command must return true there). Agents read the token
  from `GET /api/v1/session` (`{"csrf_token", "account"}`). Refusals: `csrf_missing`, `csrf_mismatch` (403).
- **Rate limits** (`rate_limit.rs`, fixed window per key, in process memory because there is one service process;
  move them to the database if there are ever several): sign-up 10 per IP per hour and 5 per email per hour; sign-in
  30 attempts per IP per 15 min and 5 failed attempts per account per 15 min (`too_many_attempts`, 429, says how
  many seconds to wait). The IP is the TCP peer (`ConnectInfo`); behind a proxy it must come from the proxy header,
  decide that with the host.
- **Refusal codes and HTTP statuses** live in `account_rules.rs` and `app::status_of_error` (one table for forms and
  the command API): `invalid_email`, `invalid_display_name`, `invalid_password` 400; `wrong_credentials`,
  `not_signed_in` 401; `csrf_*` 403; `email_taken` 409; `too_many_attempts` 429; `database_error` 503.
- **Commands (step 2):** `site.signup_page.open` (`/signup`), `site.login_page.open` (`/login`),
  `site.account.signup <email> <display_name> <password>`, `site.account.login <email> <password>`,
  `site.account.logout` (all three then open `/`), `site.account.whoami`. Each form's `action` comes from the
  command (`commands::form_path_of`); the same path serves `GET` (page) and `POST` (form). Forms and commands call
  the same `accounts.rs` functions.
- **Scripts act like one browser:** the runner keeps cookies, sends the CSRF header with every command and starts
  with `GET /api/v1/session`. A `snapshot` renders the exact HTML the script's session received (written to a temp
  file with a `<base href>` to the live server, then captured), because a `--screenshot` browser cannot carry the
  script's session cookie. `scripts/verify/accounts.cmds` covers sign up, sign out, sign in, a wrong password and a
  duplicate email.
- **New dependencies:** `argon2` 0.6 (hashing), `getrandom` 0.3 (salts and tokens), `sha2` 0.11 (session token
  hash; same `digest` version sqlx already uses). None locks the project in.

## Decisions (approved by the user, 2026-12-09)

- **Stack: a Rust service plus PostgreSQL**, server-rendered pages with minimal JavaScript, one managed host.
  Why: it shares language and types with the engine's identity hook (`NetIdentityCheck`). The cloud vendor is still
  open; choose it when the first deployment is needed and record it here.
- **Real-currency model is deferred** (custody, chain or off-chain, supply, sale, legal). Steps 5-6 do not need it.
  The ledger is designed so it can be added without changing games or APIs. Needs legal advice before any real money.
  No code, schema or UI may imply real money before this is decided with the user.
- **The ledger is the only source of truth** for balances and ownership. Games never change balances; they only
  report "player P obtained item I" through the server-to-server API with their own key.
- **Every economic write is atomic and idempotent** (idempotency key on each call).
- **Test balance is a separate environment** from any future real ledger, labeled "test balance" in the UI, and can
  never be converted.
- Decided by an agent, recorded: the platform owns item records with a JSON `attributes` blob; login is email and
  password only (OAuth later); only the owner registers games by hand (no developer portal until Forge publishing
  exists); game builds are static files on the website's host, game servers run separately.

- **Names (2026-12-09):** platform "Retreat", currency "RET", each kept in one config value.
- **Visual identity (user, 2026-12-09):** minimalist, simple, modern, like Steam; dark purple backgrounds with white
  text; placeholder text logo. Details and starting color values: `../WEBSITE_SPEC.md` section 4a. All colors, spacing
  and the logo live in one design-token file; pages never use raw values.

## Still open (the user must decide before they are needed)

- Final logo (a placeholder text wordmark "RETREAT" is used until then).
- Currency model for step 7 (see above).
- Moderation and highlighting policy, tradability rules beyond the game's own flag, monetization and developer
  revenue share.

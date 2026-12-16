# Retreat-Website

The web platform of the Retreat ecosystem (catalog, Play, accounts, wallet, inventory, marketplace, rankings).

This file contains project facts and rules only. Personal preferences belong in `CLAUDE.local.md`.

The root `../CLAUDE.md` also applies here. This file may narrow its scope (see "Status") but not relax its rules; its
verification and infrastructure rules apply only once this repository has code that needs them.

## Status

Build step 1 (skeleton) is done (2026-12-09): workspace, config, design tokens, PostgreSQL with migrations, health
check, home page, command registry, script runner with PNG snapshots, check runner, CI. Build step 2 (accounts and
sessions) is done (2026-12-09): sign up, sign in, sign out with email and password, sessions, CSRF, rate limits,
sign-up and sign-in pages, signed-in header. Build step 3 (catalog, game pages, Play with a play token, verify-token
API) is done (2026-12-09). Build step 4 (ledger and wallet with the test faucet, integrity check) is done
(2026-12-09). Build step 5 (item types, grant/consume API, inventory) is done (2026-12-09). Build step 6
(marketplace: list, cancel, buy, trade history) is done (2026-12-09). Build step 7 (rankings: board declaration,
score reports, top N on the game page) is done (2026-12-10). Build step 8 (the arena shooter end to end) is done
(2026-12-10): the site side (arena seed, `/builds/arena/`, the no-store server offer) and the arena integration
(engine platform adapter and deferred identity check, module `match_rewards`, Retreat-Arena's "Platform" section and
its end-to-end gate `platform:end_to_end`); to try it by hand, Retreat-Arena's `play-site.bat` runs this site with
the arena on `127.0.0.1:8080`. `CURRENT_BUILD_STEP` stays 7 (step 8 adds no site command). Do not implement beyond what is explicitly requested. The full specification is
[`../WEBSITE_SPEC.md`](../WEBSITE_SPEC.md) (vision: [`../PLATFORM.md`](../PLATFORM.md)); build order is its section 12.
Scope for now is ROADMAP steps 5 and 6: test balances only, no real currency.

## Layout

- `Cargo.toml`: the workspace (one crate for now). Build-size profile per the root `CLAUDE.md`.
- `config/site.toml`: THE platform name and currency name (compiled in by `config.rs`).
- `crates/retreat_site/`: the service (lib + binary `retreat_site`). Module map in `src/lib.rs`.
  - `assets/tokens.css`: THE design tokens (colors, spacing, sizes, fonts, `--logo-wordmark`). `assets/site.css`
    uses only `var(--...)`.
  - `seeds/games.toml`: THE seeded game list (and the games file format the owner registers games with).
  - `game_builds/`: static game builds served at `/builds/` (`stub/` is the stub build of the seeded games).
  - `migrations/`: one `.sql` file per schema change, `<YYYYMMDDNNNNNN>_<what>.sql`; never edit an applied one.
  - `tests/site/main.rs`: the one integration-test binary; one file per area.
- `scripts/verify/`: `all.mjs` (THE gate list), `engine_runner.mjs` (pins the engine's check runner), `*.cmds` scripts.
- `.github/workflows/ci.yml`: fmt, clippy, tests on push.

## Commands

- `node scripts/verify/all.mjs --fast [--verify home]` while working; the full check runs through the check queue:
  `node ../Retreat-Engine-3D/scripts/checks/queue_submit.mjs --risk <low|medium|high> --wait` (level: root `CLAUDE.md`, "When to run which checks") after committing.
- `target/debug/retreat_site run-script scripts/verify/<name>.cmds`: a script against a throwaway database and a live
  local server; PNGs in `target/snapshots/<name>.png` (open them).
- `target/debug/retreat_site serve` (needs `RETREAT_DATABASE_URL`; `RETREAT_BIND`, default `127.0.0.1:8080`).
- `target/debug/retreat_site serve-throwaway`: the site on a free port with a throwaway database and the seeded games
  (for browser checks; stops when stdin closes). `node scripts/verify/play_stage.mjs`: the Play page browser check.
- `target/debug/retreat_site commands`: every registered command id.
- `target/debug/retreat_site owner <command line>` (needs `RETREAT_DATABASE_URL`): the owner's commands,
  e.g. `owner site.owner.games_load games.toml`, `owner site.owner.server_key_create arena` (prints the key once),
  `owner site.owner.ledger_check` (the ledger integrity check; exit 1 with every finding when inconsistent).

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
- **Snapshots** use Chrome/Edge's own `--headless --screenshot` (no Node packages, no driver), 1280x800 (taller with
  `snapshot <name> <height>`, step 6), a fresh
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

## Decisions (agent, build step 3, 2026-12-09)

- **Schema** (migration `20261209000003_games_and_play_tokens.sql`): `game` (spec fields plus `created_at`,
  `updated_at`; slug unique and shape-checked; status draft/published/hidden), `game_media` (the spec's `order` is
  `display_order`, because `order` is an SQL keyword), `game_tag`, `game_server_key` (SHA-256 only; a partial unique
  index allows one active key per game), `play_token` (SHA-256 only), `platform_secret`.
- **Statuses:** only `published` games are in the catalog, have a page and can be played; `draft` and `hidden`
  answer `game_not_found` to players (one rule, `games::published_game`).
- **Owner registration (D6):** the owner's commands `site.owner.games_seed`, `site.owner.games_load <file>`,
  `site.owner.server_key_create <slug>`, `site.owner.server_key_revoke <slug>` are in the one registry but
  `CommandAction::is_owner_only()`: they run only from `retreat_site owner <line>` (against `RETREAT_DATABASE_URL`)
  and from `.cmds` scripts (`owner_commands.rs`); `POST /api/v1/commands` refuses them with `operator_only` (403).
  A games file is TOML (`seeds/games.toml` is the example); loading upserts by slug and replaces tags and media in
  one transaction, so loading the same file again changes nothing. The owner account must exist (`owner_not_found`);
  only the compiled-in seed list may create its owner (`games-owner@example.com`, no password: nobody can sign in as
  it). Seeds: three published games, one draft, one hidden, all on the stub build.
- **Server key:** `rsk_` + 64 hex (32 random bytes), shown once, stored as SHA-256 (high entropy, so no slow hash);
  sent as `Authorization: Bearer <key>`. Creating a key revokes the game's active one in the same transaction
  (rotation); revoking is idempotent. Refusals: `server_key_missing`, `server_key_unknown`, `server_key_revoked` (401).
- **Play token** (`play_tokens.rs`): `rpt1.<game_id>.<expires_unix>.<nonce 32 hex>.<HMAC-SHA256 64 hex>`, about 115
  characters (engine limit 512). 5 minutes from issue by the database clock. Signed with the `play_token_signing`
  secret; the database row (SHA-256 of the token) binds it to the account and game and makes it single-use. Verify
  checks the key, then signature, game and expiry (pure), then spends it with one
  `UPDATE ... WHERE used_at IS NULL AND expires_at > now()`, so of two verifies at once exactly one wins (tested).
  A refused token is never spent. Optional `idempotency_key`: the same verify retried after a lost answer gets the
  same allow; any other second verify gets `token_used`. Refusals: `token_invalid` 400, `token_wrong_game` 403,
  `token_used` 409, `token_expired` 410. Old tokens are deleted a day after expiry. Verifies are rate-limited to 600
  per minute per key (in memory, like the account limits).
- **Secrets** (`platform_secrets.rs`): `play_token_signing` and `player_id_derivation` are 32 random bytes the service
  stores in `platform_secret` on first use, so no config is needed and every process agrees. **`player_id_derivation`
  must never change** (every game's player ids would change).
- **Player id** (`player_ids.rs`): `p_` + the first 16 bytes (hex) of HMAC-SHA256(`player_id_derivation`,
  `retreat-player-id-v1|<game_id>|<account_id>`): stable per game, unrelated across games, never the account id.
- **How the token reaches the game:** Play is a POST form (CSRF, signed in) that answers the Play page directly
  (`Cache-Control: no-store`, `Referrer-Policy: no-referrer`); the page frames the build at
  `<build_url>#play_token=<token>`. A URL fragment is never sent to a server (so never in server logs) and never in a
  Referer. The build reads `location.hash`, removes it with `history.replaceState`, and (step 8) calls
  `__retreat.command("net.identify <token>")`, so the engine's network Hello carries it to the game server, whose
  `NetIdentityCheck` calls `POST /api/v1/game/verify-token` and uses `player_id`. No engine change. Build URLs never
  contain `#`. Note for step 8: `NetIdentityCheck::check` is synchronous and must not block, so the arena's server
  needs a way to answer after the HTTP call returns (e.g. deny-then-retry or a check that waits on a prepared
  answer); decide that there.
- **`site.game.play` over the command API** answers `play_page` with `path`, `play_token` and the rendered `html`
  (a page load would need a new token, so the page cannot be fetched again); the same `no-store` headers apply.
  `site.game.verify_token <server_key> <token>` runs the same verify as the HTTP API, for scripts.
- **Builds (D7):** `GET /builds/<path>` serves files from `RETREAT_BUILDS_DIR` (default: the crate's `game_builds/`),
  known types only, no `..` or empty parts (`game_builds.rs`). Builds are trusted code (owner-registered) on the
  site's origin; serve them from a separate origin once third-party builds exist (Forge publishing).
- **Catalog:** `site.catalog.open` is `/games`; `site.catalog.filter <query>` takes the same query string as the
  page's form (`q` search over title, description and tags; `sort` newest|title; `tag`), parsed by
  `catalog_rules.rs`; filtering is in Rust over the published games. The home page links the catalog and needs no
  database. The header has a "Games" link. Game pages show title, tags, media (auto-fit grid), description and Play
  ("Sign in to play" when signed out); rankings, item types and listings are left out until their steps.
- **Scripts:** `remember <name> <field>` keeps a field of the previous answer and `${name}` uses it, for values the
  site makes at random (keys, tokens); the printed line keeps `${name}`, so secrets are not echoed.
  `scripts/verify/catalog.cmds` covers seeding, keys, catalog, filters, game pages, Play and the token flow.
- **New dependency:** `hmac` 0.13 (already in the lock through sqlx; same `digest` 0.11). No lock-in.

## Decisions (agent, build step 4, 2026-12-09)

- **Schema** (migration `20261209000004_ledger.sql`): `ledger_environment` (`name`, `convertible`), `ledger_tx`
  (`id`, `environment`, `kind`, `idempotency_key`, `created_at`; unique per environment and key), `ledger_entry`
  (the spec's `id`, `tx_id`, `account_id`, `delta`, `reason`, `created_at`, plus `environment`), and the view
  `ledger_balance` (`SUM(delta)` per environment and account). **No table stores a balance**; every balance is
  read from the view. Amounts are `bigint` in the smallest unit; `delta` is non-zero and within +-10^12, so sums
  cannot overflow. `account_id` has no `ON DELETE`: an account with ledger history cannot be deleted.
- **Currency unit:** RET has no fractional unit: one unit is one whole RET, shown as `1,000 RET` (no decimals,
  nothing that looks like a price). If step 7 needs a smaller unit, its migration rescales the stored deltas.
- **Append-only is enforced by the database:** `BEFORE UPDATE OR DELETE` row triggers and `BEFORE TRUNCATE`
  statement triggers on `ledger_entry`, `ledger_tx` and `ledger_environment` raise `... is append-only`. A mistake is
  corrected by a new transaction. (Only a superuser switching off triggers can bypass it; the tests do that on
  purpose to build corrupted states.)
- **Balance rule enforced at commit** (deferred constraint triggers): every transaction has entries and sums to
  zero, except a `test_faucet` transaction, which is exactly one positive entry with reason `test_faucet`; the reason
  `test_faucet` is refused in any other kind. So step 6's buy (two entries summing to zero in one transaction) and a
  later fee entry to a platform account (a third entry in the same zero-sum transaction, e.g. reasons `trade_buy`,
  `trade_sale`, `trade_fee`) need no schema change; tested in `tests/site/wallet.rs`. `kind` and `reason` are free
  lowercase words, so new kinds need no migration.
- **Separate environment:** every transaction and entry carries `environment`; an entry's must equal its
  transaction's (composite foreign key). The only environment is `test` (`ledger_rules::TEST_ENVIRONMENT`, the one
  constant the code writes and filters with); a `CHECK` refuses any other environment name until step 7, and a test
  environment can never be `convertible`. Nothing in the code converts a balance. A future real ledger is another
  environment added by step 7's own migration (and preferably its own database); games and APIs do not change.
- **Test faucet** (`site.wallet.faucet`, form `POST /wallet/faucet`): mints `FAUCET_AMOUNT` = 1,000 RET with reason
  `test_faucet`, once per account per **UTC calendar day by the database clock** (next claim at 00:00 UTC). The only
  way supply is created. **Idempotency:** the claim's `ledger_tx.idempotency_key` is
  `test_faucet/<account_id>/<unix day>`, inserted `ON CONFLICT DO NOTHING` in the same transaction as its entry, so a
  retried or concurrent claim finds the key taken and gets `faucet_already_claimed` (409, says when the next claim
  opens) and nothing is minted twice (tested with two claims at once, five rounds). Signed-out claims get
  `not_signed_in`; the command and the form need the CSRF token.
- **Later economic writes follow the same shape:** insert the `ledger_tx` with its idempotency key `ON CONFLICT DO
  NOTHING`, then its entries, in one transaction. A write that spends (step 6 buy) must first lock the spender's
  `account` row (`SELECT ... FOR UPDATE`) and then sum its entries, so two spends at once cannot both see the old
  balance (`wallet.rs` header).
- **Wallet page** (`site.wallet.open`, `GET /wallet`, signed in, `Cache-Control: no-store`): balance, the faucet
  (button, or "Claimed today" with the time to the next claim), the newest 50 entries (`WALLET_HISTORY_LIMIT`) with
  UTC time, reason, transaction and amount. The "Test balance" label (`.test-balance-label`, accent background) is on
  every render, next to the title and the balance, with the line that a test balance has no value and can never be
  converted. No buy, withdraw or cash-out, no fiat symbols (a test asserts it). The header shows a "Wallet" link when
  signed in (`html::site_nav_links`, the one list of header links). A refused form claim shows the wallet with the
  error (409).
- **Integrity check** (spec section 9; pure `ledger_rules::check_ledger_integrity`, read by `wallet::check_ledger`
  in one repeatable-read snapshot): per-account entry sums match the `ledger_balance` view (and the view has no extra
  rows), total supply (sum of every delta) equals total test mints (sum of `test_faucet` entries), every transaction
  keeps the balance rule and has entries, every entry has a transaction, no balance is negative, each faucet
  transaction pays the account its key names. It runs as the owner command `site.owner.ledger_check` (owner only, like
  the other operator commands: CLI and scripts) and as a **periodic job** every hour inside `retreat_site serve`
  (`LEDGER_CHECK_INTERVAL_SECS`, prints findings to stderr). Refusal `ledger_inconsistent` (500) lists every finding.
  Tests build corrupted states (an unbalanced mint outside the faucet, a wrong balance view) and check they are found.
  It loads the whole test ledger into memory; move the sums into SQL when the ledger gets large.
- **Scripts:** `scripts/verify/wallet.cmds` (signed-out refusals, empty wallet, claim, second claim refused, the
  integrity check, a second account). `home.cmds` and the script-runner tests now use `site.inventory.open` as their
  example of a later-step stub.
- **No new dependencies** (tokio's `time` feature for the periodic job).

## Decisions (agent, build step 5, 2026-12-09)

- **Grant needs a declared type, not a tradable one** (orchestrator decision, 2026-12-09): spec 5.2 says grant
  checks "declared and tradable", but sections 6 and 10 need non-tradable items to exist (listing one is refused).
  So grant requires the type to be declared by the calling game; `item_type.tradable` is stored and governs only
  listing (step 6). Tradability rules beyond the game's own flag stay open with the user.
- **Schema** (migration `20261209000005_items.sql`): `item_type` (PK `game_id, type_key`; `name`, `tradable`,
  `schema_version` >= 1), `item` (`id`, `game_id`, `type_key`, `owner_account`, `state` owned/listed/consumed,
  `attributes` jsonb object <= 4096 bytes; FK `(game_id, type_key)` -> `item_type`, so a game can never hold an item
  of another game's type), `item_event` (append-only history and THE idempotency record: `item_id`, `game_id`,
  `account_id`, `kind`, `idempotency_key`, unique per `(game_id, kind, idempotency_key)`; UPDATE/DELETE/TRUNCATE
  refused by triggers), `game_player` (per-game player id -> account). `item.owner_account` and `item.state` are
  THE ownership record; nothing caches them. sqlx has no `json` feature: attributes are bound as text and cast
  `::jsonb`, read as `attributes::text`.
- **Player id to account** (`game_access::account_of_player`): player ids are HMACs and cannot be reversed, so the
  platform records `game_player (game_id, player_id, account_id)` when a verify hands the id to the game. A game can
  only address players whose play token it verified; another game's player id or a never-seen one is
  `player_unknown` (404). The account id is never accepted (`p_` + 32 hex only).
- **API** (`items.rs`, routes in `app.rs`, server key as `Authorization: Bearer`; answers JSON or
  `{"error": {"code", "message"}}`, `Cache-Control: no-store`):
  `POST /api/v1/game/item-types` `{"schema_version", "types": [{"type_key", "name", "tradable"}]}` answers
  `{"schema_version", "inserted", "updated", "unchanged"}`; `POST /api/v1/game/items/grant`
  `{"player_id", "type_key", "idempotency_key", "attributes"?}` answers `{"item": {...}, "replayed"}`;
  `POST /api/v1/game/items/consume` `{"player_id", "item_id", "idempotency_key"}` answers `{"item_id", "replayed"}`;
  `GET /api/v1/game/items?player=P` answers `{"player_id", "items": [{"item_id", "type_key", "state", "available",
  "attributes"}]}` (owned = available, listed = unavailable, consumed left out). No game API changes a balance or
  moves an item between accounts (tested: ledger untouched, `/api/v1/game/balance` and `.../items/transfer` 404).
- **Schema-version rule** (`item_rules::plan_type_declaration`, per type): new type inserted; a known type changes
  only with a higher `schema_version`; the same version with the same name and tradable is a retry (unchanged, so
  declarations are idempotent by version, no idempotency key needed); anything else `schema_version_not_increased`.
  A declaration is all or nothing, runs with the game row locked, and never deletes a type (items refer to it).
  Type keys `^[a-z][a-z0-9_]*$` <= 40; names 1-60 characters; 1-200 types per call.
- **Grant/consume idempotency:** every grant and consume carries an `idempotency_key` (1-128 characters). The write
  and its `item_event` are one transaction; a retry with the same key answers the first result (`replayed: true`);
  the same key for a different write is `idempotency_key_reused` (409). Concurrent grants with one key: the second
  waits on the unique index, then rolls its own item back (tested 5 rounds). Consume locks the item row first, then
  checks the key, so two consumes at once with one key both answer OK and consume once (tested).
- **Consume rule** (`item_rules::check_consume`): another game's item (or none) is `item_not_found` (404, reveals
  nothing), another player's `item_not_owned` (403), a listed one `item_listed` (409), a consumed one
  `item_consumed` (409). Item states: only owned is usable in the game; owned and listed are "held".
- **Other refusals:** `invalid_item_request` 400 (body or shape), `item_type_not_declared` 422, `player_unknown` 404,
  `too_many_attempts` 429, server key `server_key_*` 401 as in step 3.
- **Rate limit:** `GRANT_PER_GAME` 600 grants per minute per game id (in memory like the others; keyed by game, so a
  key rotation does not reset it). Consume and declarations are not limited.
- **Attributes (D4):** a JSON object, at most 4096 bytes as compact JSON (also a database CHECK); absent means `{}`.
  The platform stores and shows them; it does not interpret them.
- **Inventory page** (`site.inventory.open`, `GET /inventory`, signed in, `no-store`): held items (owned, listed)
  grouped by game (games by title, items oldest first), each with name, state chip (listed in the accent color),
  Tradable / Not tradable, and attributes. Consumed items are not shown. No "List for sale" (step 6). The header
  shows "Inventory" when signed in. The **game page** lists the game's tradable item types (none: no section).
- **Commands:** `site.game.item_types_declare <server_key> <request...>`, `site.game.items_grant <server_key>
  <request...>`, `site.game.items_consume <server_key> <request...>` (state-changing, CSRF) and
  `site.game.items_list <server_key> <player_id>` run the same functions as the HTTP API, for scripts. A last
  argument name ending in `...` (`commands::REST_ARGUMENT_SUFFIX`) takes the rest of the line, spaces included, so
  the JSON body is passed as is. `home.cmds` and the script-runner tests used `site.market.open` (step 6) as
  their example of a later-step stub (since step 6: `site.game.scores_report`, step 7; since step 7 no stub is
  left, see the step 7 decisions).
  `scripts/verify/inventory.cmds` covers the whole flow and its refusals.
- **No new dependencies.**

## Decisions (agent, build step 6, 2026-12-09)

- **Schema** (migration `20261209000006_marketplace.sql`): `listing` (`id`, `item_id`, `seller`, `price` 1..10^9
  whole RET, `state` open/sold/cancelled, `created_at`, `closed_at` set iff closed) and `trade` (`listing_id` unique,
  `buyer`, `seller`, `price`, `tx_id` unique -> `ledger_tx`, buyer <> seller). **The database enforces:** at most one
  open listing per item (partial unique index `listing_one_open_per_item`); only an open listing changes state, and
  item, seller, price and created_at never change, no delete (trigger `listing_state_change`); at commit, an item is
  `listed` iff it has an open listing whose seller is its owner (deferred triggers via `item_listing_check`);
  `trade` is append-only.
- **Rules are pure** (`market_rules.rs`: `plan_listing`, `plan_cancel`, `plan_purchase`, `parse_price`,
  `MarketFilter`); `market.rs` runs them inside one transaction each.
- **List** (`site.market.list <item> <price>`, form `POST /inventory/items/{id}/list`): only the owner, only an
  owned item whose type is tradable; item -> `listed`. **Cancel** (`site.market.cancel <listing>`, form
  `POST /market/listings/{id}/cancel`): only the seller, only an open listing; item -> `owned`. A type made
  non-tradable while an item is listed leaves the listing open (tradability policy is still open with the user).
- **Buy** (`site.market.buy <listing>`, form `POST /market/listings/{id}/buy`) is one database transaction: lock the
  buyer's `account` row, then the listing, then the item (always this order, so no deadlock); sum the balance; insert
  `ledger_tx` kind `trade` with key `trade/<listing_id>` `ON CONFLICT DO NOTHING`; two entries `trade_buy` (-price,
  buyer) and `trade_sale` (+price, seller); item owner -> buyer, state `owned`, `game_id` unchanged; listing `sold`;
  `trade` row; `item_event`. Any failure rolls all of it back. No fee (a later `trade_fee` entry to a platform
  account fits the same transaction; the integrity check already allows it).
- **Idempotency is by state:** listing the same item again at the same price while open replays the listing (another
  price: `item_listed`); cancelling an already cancelled listing by its seller replays; buying a listing this buyer
  already bought replays the same trade (`replayed: true`). Anyone else's repeat gets the refusal of the current
  state. Item events `listed`, `unlisted`, `sold` use the key `listing/<id>`.
- **Refusals** (`app::status_of_error`): `invalid_price`, `invalid_market_request`, `invalid_market_filter` 400;
  `listing_not_yours`, `buy_own_listing` 403; `listing_not_found` 404; listing an unknown item `item_not_found` 404,
  someone else's `item_not_owned` 403 (codes of step 5); `listing_sold`, `listing_cancelled`, `insufficient_balance`, `item_listed`,
  `item_consumed` 409; `item_not_tradable` 422.
- **Integrity check** also checks every `trade` transaction: one negative `trade_buy`, one positive `trade_sale` to
  another account, any other entry a positive `trade_fee`. Wallet labels: "Marketplace purchase", "Marketplace sale".
- **Pages:** Marketplace (`site.market.open`, `/market`, `no-store`; `site.market.filter <query>` with `q`, `game`,
  `type`, filtered in Rust over open listings, newest 100 shown; move to SQL when large) shows the viewer's test
  balance and Buy (own listings: cancel; signed out: "Sign in to buy"). Trade history (`site.trades.open`,
  `/trades`, newest 50, bought and sold). Inventory: "List for sale" with a price field on tradable owned items,
  "Listed for X RET" plus cancel on listed ones. Game page: "Open listings" (newest 12) with a link to the filtered
  market. The "Test balance" label (`html::render_test_balance_label`) is on every page that shows amounts. Header:
  Games, Market (+ Wallet, Inventory, Trades signed in). Form refusals show the page the form was on (list/cancel:
  inventory; buy: market) with the error; success redirects (303) to the inventory.
- **Scripts:** `snapshot <name> [height]` takes an optional window height (800..=4000) for pages longer than one
  screen. `scripts/verify/market.cmds` covers list, buy, cancel, history, wallet, game page and the refusals.
  Negative checks (two buyers at once, one buyer covering only one of two, own listing, non-tradable, already
  listed/consumed/not yours, cancel someone else's, sold/cancelled, too little balance, repeats change nothing,
  ledger check after each) are in `tests/site/market.rs`.
- **No new dependencies.**

## Decisions (agent, build step 7, 2026-12-10)

- **Schema** (migration `20261209000007_rankings.sql`): `board` (PK `game_id, board_key`; `name`, `sort_order`
  higher_is_better/lower_is_better, `scope` all_time/weekly, inclusive `min_value`/`max_value` within +-10^15,
  `schema_version`), `score` (the spec entity plus `period`; PK `game_id, board_key, period, account_id`: one best
  value per account, board and period; FK `(game_id, board_key)` -> `board`, so a game can never report to another
  game's board), `score_report` (every report with value, best after it, `improved`, `idempotency_key`; unique per
  `(game_id, idempotency_key)`; append-only by triggers). Trigger `board_definition_fixed` refuses an order or scope
  change in the database too. Scores are not economic: no ledger table is touched (tested).
- **Board declaration is its own endpoint, same pattern as item types** (not folded into
  `POST /game/item-types`): `POST /api/v1/game/boards` `{"schema_version", "boards": [{"board_key", "name",
  "order", "scope", "min_value", "max_value"}]}` answers `{"schema_version", "inserted", "updated", "unchanged"}`.
  Rule (`ranking_rules::plan_board_declaration`): new board inserted; a known board changes (name, bounds) only with
  a higher `schema_version`; the same version with the same content is a retry (unchanged); anything else
  `schema_version_not_increased`. **Order and scope never change** (`board_definition_fixed`, 409): the stored best
  values were chosen by them; a game declares a new `board_key` instead. All or nothing, game row locked, boards
  never deleted. Keys like type keys (`^[a-z][a-z0-9_]*$` <= 40), names 1-60, 1-50 boards per call. New bounds
  apply to new reports only; stored best values stay.
- **`POST /api/v1/game/scores`** `{"player_id", "board_key", "value", "idempotency_key"}` answers `{"board_key",
  "player_id", "value", "period", "best_value", "improved", "replayed"}`. Checks: server key; player id shape and
  `game_player` (`player_unknown`, so never a player the game did not verify); board declared by this game
  (`board_not_declared` 422); value an integer within the board's bounds (`score_out_of_bounds` 422). The platform
  bounds values but does not judge cheating.
- **Best value** (`SortOrder::is_better`): strictly better replaces (and its `reported_at`); worse **and equal**
  reports change nothing, so the earlier report keeps its place. Write: insert the `score` row `ON CONFLICT DO
  NOTHING` (two first reports at once: one inserts, the other waits), else lock it `FOR UPDATE` and compare.
- **Week:** ISO 8601 week in UTC (Monday 00:00 to Monday 00:00; week 1 holds the year's first Thursday), stored as
  `period` `YYYY-Www` (all-time boards: `all`). Decided by the **database clock** (`now()`), computed by the pure
  `ranking_rules::IsoWeek`. Past weeks stay stored and are not shown; the page shows the current week only.
- **Idempotency:** the `score_report` row is inserted in the same transaction `ON CONFLICT DO NOTHING`. A retry
  (same key, board, player and value) answers the first result with `replayed: true`, even after the bounds or the
  week changed; the same key for another report is `idempotency_key_reused` (409). Two reports with one key at once:
  one writes, the other rolls back and replays (tested).
- **Rate limit:** `SCORE_PER_GAME` 600 reports per minute per game id (in memory like the others; a key rotation
  does not reset it). Declarations are not limited.
- **Refusals:** `invalid_board_request` 400 (body, shapes, bad order/scope/bounds, bad player id or idempotency
  key), `board_not_declared` 422, `score_out_of_bounds` 422, `board_definition_fixed` 409, plus the shared
  `schema_version_not_increased`, `idempotency_key_reused` 409, `player_unknown` 404, `too_many_attempts` 429,
  `server_key_*` 401.
- **Game page:** a "Rankings" section (before tradable items) with one card per declared board (by name, then key):
  top `RANKING_TOP_N` = 10 with rank, display name and value (thousands separators; a plain integer, units are the
  game's and belong in the board name, e.g. "Fastest run (ms)"). Never account ids or emails. **Ties:** standard
  competition ranking (equal values share a rank: 1, 1, 3), listed by earlier report, then account id. Weekly cards
  say "This week, since Mon 7 Dec 2026 (UTC)". **Empty boards are shown** with "No scores yet" (so players see what
  they can compete on); a game without boards has no section.
- **Commands:** `site.game.boards_declare <server_key> <request...>` and `site.game.scores_report <server_key>
  <request...>` (state-changing, CSRF) run the same functions as the HTTP API; `site.game.rankings <slug>
  <board_key>` (read) answers the board's top N as the page shows it. **No later-step stub remains** (step 8 adds no
  site command); the `NotImplemented` mechanism stays for future steps. `home.cmds` and the script-runner tests now
  use a refused command (`site.account.whoami` signed out, `not_signed_in`) as their error example.
- **Scripts:** `scripts/verify/rankings.cmds` (two boards, three players, worse/equal/better reports, the weekly
  period, retries, every refusal, `rankings_empty.png` and `rankings.png`). Integration tests in
  `tests/site/rankings.rs` (they reuse the step-5 helpers of `tests/site/items.rs`, made `pub(crate)`).
- **No new dependencies.**

## Decisions (agent, build step 8, 2026-12-10)

- **How the arena integration works** (the details live where the code is: engine `CLAUDE.md` "Platform adapter and
  deferred identity", Retreat-Modules `CLAUDE.md` "Match rewards", Retreat-Arena `CLAUDE.md` "Platform"): Play frames
  `/builds/arena/index.html#play_token=<token>`; the engine reads and clears the fragment **at launch** and the
  client's first hello carries the token (a page-side `net.identify` raced that hello, so step 3's note is replaced:
  the engine, not the page, hands the token over). The arena server, started with `RETREAT_PLATFORM_URL` and
  `RETREAT_PLATFORM_KEY`, calls `POST /api/v1/game/verify-token` from a worker thread while the engine's identity
  check answers `Pending` (a new engine contract value), then lets the player in under `player_id`. At start it
  declares `arena_champion_token` ("Arena Champion Token", tradable, schema 1; a placeholder) and grants one to each
  match winner through `POST /api/v1/game/items/grant` (idempotency key `<run id>/match-<n>/<player id>`). The
  browser never calls the economic API; nothing on the site changed for it.
- **Build hosting (D7):** the seeded `arena` game's `build_url` is `/builds/arena/index.html`; the other seeded games
  keep the stub. The real build (Retreat-Arena `target/web`, ~90 MB) is not committed: `game_builds/arena/index.html`
  is a placeholder saying how to install it; a site that plays the arena sets `RETREAT_BUILDS_DIR` to a folder with
  `arena/` (the build) and `stub/`. **How the page finds the game server:** the arena server writes
  `retreat-server.json` (port, certificate hash) into `<builds>/arena/` (`--server-offer-file`), served beside the
  build with `Cache-Control: no-store` (`game_builds::is_never_cached`: it changes at every server start), and the
  page joins `https://<page host>:<port>`: the game server runs on the site's host for now; a deployment needs the
  address from the site (decide with the cloud vendor).
- **Scores:** the arena reports no score yet (optional in step 8; left out to keep the step small).
- **The end-to-end check lives in Retreat-Arena** (`scripts/platform/end_to_end.mjs`, gate `platform:end_to_end`),
  because it needs the game's native and web builds; it fetches this repository at a commit pinned in its
  `scripts/platform/website.mjs` (bump the pin when a site change matters to it). It drives a real browser through
  the site's Play page and asserts the inventory and a marketplace listing, plus a reused token and a revoked key
  refused by the arena server. Catalog `play.png` now frames the arena placeholder.
- **No new dependencies here.**

## Decisions (agent, Play page loading screen and fullscreen, 2026-12-10)

- **Requested by the user:** a loading screen while a game loads (a placeholder for now) and a button to toggle the
  game fullscreen.
- **Stage:** the Play page wraps the frame in `.play-stage` (`data-play-stage`), which starts with
  `play-stage--loading` and `aria-busy="true"`. The placeholder loading screen (`game_pages::render_play_loading_screen`:
  the logo wordmark from `--logo-wordmark`, a spinner, "Loading <game>") covers the frame until the frame's `load`
  event. Replacing the placeholder is an edit there and in `site.css` (`.play-loading`). A build that keeps loading
  after its page (a large WASM game) shows its own progress inside the frame; a "game ready" message from builds can
  be added later if the site's screen should stay up until then.
- **Fullscreen** puts the whole stage in fullscreen (frame plus its toolbar), so the button stays reachable there;
  the label follows `fullscreenchange` ("Fullscreen" / "Exit fullscreen", `aria-pressed`), Esc works too, and focus
  goes back to the frame after a toggle. The button is disabled when the browser does not allow fullscreen.
- **Not a site command:** browsers allow fullscreen only from a user gesture, and the loading screen is page state,
  so neither can be a server command in `SITE_COMMANDS`. The page's minimal JavaScript is `assets/play.js`, compiled
  in and served at `/assets/play.js` (`html::PLAY_JS_PATH`).
- **Check:** `scripts/verify/play_stage.mjs` (gate `browser:play_stage`) runs the new `retreat_site serve-throwaway`
  (throwaway PostgreSQL, seeded games, stops when its stdin closes) and drives a headless Chrome/Edge over the
  DevTools protocol: it holds the build's request to picture the loading screen (`play_loading.png`), releases it,
  and clicks Fullscreen on and off (`play_fullscreen.png`). Headless Chrome needs the fullscreen permission granted
  (`Browser.setPermission`, `allowWithoutGesture: true`); a second fullscreen request in one headless page is
  refused, so the check enters and leaves once. No Node packages (Node's own `WebSocket`).

## Decisions (agent, game server relay, 2026-12-13, engine migration task N6)

- **Only connection setup passes through the site.** Game data flows directly between browser and game server over
  WebRTC. A C++ game server keeps one outbound WebSocket (`/api/v1/game/relay`, server key), so it needs no inbound
  TCP and no certificate; the page posts its offer to `POST /api/v1/relay/{server_id}/rtc` (`relay.rs`,
  `relay_http.rs`; engine `CLAUDE.md`, "C++ website link").
- **Server id** = 128 bits of SHA-256 of the game id and the server's per-run nonce: it survives a reconnect, so a
  loaded page stays valid. `GET /builds/<folder>/retreat-server.json` answers it while a server of that build's game
  is connected (newest wins), else the file on disk (the Rust arena's port and certificate hash, unchanged).
- **Offers need a signed-in session** (a junk offer costs a join slot) and are limited per account
  (`RELAY_PER_ACCOUNT` 10/min), per server (16 waiting, 2 of them per account, 10 s each) and per game (64 servers). Busy or not connected
  is 503 with `Retry-After: 1`; the engine's client retries.
- **Revocation** is seen at the next offer or ping (20 s): the owner's command runs in another process.
- **One instance:** the registry is in memory. With several site processes the socket and the page's request must
  reach the same one.
- Dependencies: axum's `ws` feature; `tokio-tungstenite` and `futures-util` for tests only (both already under axum).

## Decisions (agent, C++ builds, 2026-12-16, engine migration task A2)

- **Compressed build copies.** `GET /builds/<file>` sends `<file>.br` or `<file>.gz` (written by the engine's web build) with `Content-Encoding`, the file's own type and `Vary: Accept-Encoding` when the browser accepts it, else the file; the site compresses nothing. A copy is never served by its own name, nor without its file (`game_builds::COMPRESSED_COPIES`).
- **A C++ build installs like the Rust one:** its `index.html`, `.js`, `.wasm`, `asset_cache.js`, `assets/` and the copies go into `<RETREAT_BUILDS_DIR>/<game>/`; there is no upload API. Its offer is the relay's `{"server_id"}` (above).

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

## Decisions (agent, security review of the relay and login flow, 2026-12-16)

- Relayed offers: 10 a minute per account (was 60). Each accepted offer can hold one of the game server's 64
  connection slots until its join times out (about 60 s). Several accounts together can still fill a server;
  requiring an unspent play token on the offer is the next step if that happens (not done: it changes the client).
- Play presses: 30 a minute per account (each stores a `play_token` row).
- Token verify: the server key is checked before the limit, which counts per game. Unknown keys add no entry.

## Still open (the user must decide before they are needed)

- Final logo (a placeholder text wordmark "RETREAT" is used until then).
- Currency model (D1, see above).
- Moderation and highlighting policy, tradability rules beyond the game's own flag, monetization and developer
  revenue share.

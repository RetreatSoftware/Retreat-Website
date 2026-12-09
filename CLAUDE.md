# Retreat-Website

The web platform of the Retreat ecosystem (catalog, Play, accounts, wallet, inventory, marketplace, rankings).

This file contains project facts and rules only. Personal preferences belong in `CLAUDE.local.md`.

The root `../CLAUDE.md` also applies here. This file may narrow its scope (see "Status") but not relax its rules; its
verification and infrastructure rules apply only once this repository has code that needs them.

## Status

Specified, not built. Do not implement beyond what is explicitly requested. The full specification is
[`../WEBSITE_SPEC.md`](../WEBSITE_SPEC.md) (vision: [`../PLATFORM.md`](../PLATFORM.md)); build order is its section 12.
Scope for now is ROADMAP steps 5 and 6: test balances only, no real currency.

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

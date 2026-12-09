-- Build step 3: games, their media, tags and server keys, play tokens (WEBSITE_SPEC.md sections 3, 5.1, 9).

-- Random secrets the service makes itself on first use (platform_secrets.rs): the play-token signing key
-- and the player-id derivation key. The player-id key must never change: every game's player ids
-- derive from it.
CREATE TABLE platform_secret (
    name text PRIMARY KEY,
    value bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- The spec entity. Registered by the owner by hand (decision D6: `site.owner.games_load`).
CREATE TABLE game (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- game_rules::validate_slug: lowercase letters and digits in words joined by single hyphens.
    slug text NOT NULL,
    title text NOT NULL,
    description text NOT NULL,
    -- Where the browser loads the game build (static files, decision D7): `/builds/...` or an https URL.
    build_url text NOT NULL,
    status text NOT NULL,
    owner_account bigint NOT NULL REFERENCES account (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT game_slug_unique UNIQUE (slug),
    CONSTRAINT game_slug_shape CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 40),
    CONSTRAINT game_title_not_empty CHECK (length(btrim(title)) > 0),
    CONSTRAINT game_status_known CHECK (status IN ('draft', 'published', 'hidden'))
);

-- Screenshots and videos. The spec's `order` is `display_order` here (`order` is an SQL keyword); it is
-- explicit, never implied by insertion or id.
CREATE TABLE game_media (
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    display_order integer NOT NULL,
    kind text NOT NULL,
    url text NOT NULL,
    alt_text text NOT NULL,
    PRIMARY KEY (game_id, display_order),
    CONSTRAINT game_media_kind_known CHECK (kind IN ('screenshot', 'video'))
);

CREATE TABLE game_tag (
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    tag text NOT NULL,
    PRIMARY KEY (game_id, tag),
    CONSTRAINT game_tag_shape CHECK (tag ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(tag) <= 24)
);

-- Server-to-server credential. Only the SHA-256 of the key is stored; the key is shown once. At most one
-- active (not revoked) key per game; creating a new key revokes the old one in the same transaction.
CREATE TABLE game_server_key (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    key_sha256 bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    CONSTRAINT game_server_key_hash_unique UNIQUE (key_sha256)
);

CREATE UNIQUE INDEX game_server_key_one_active ON game_server_key (game_id) WHERE revoked_at IS NULL;

-- Play tokens (play_tokens.rs). Only the SHA-256 of the token is stored. Single use: verifying sets
-- `used_at` with `WHERE used_at IS NULL`, so two verifies at once cannot both succeed.
CREATE TABLE play_token (
    token_sha256 bytea PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    -- The idempotency key of the verify that used it: the same verify retried gets the same answer.
    used_idempotency_key text
);

CREATE INDEX play_token_by_expiry ON play_token (expires_at);

-- Build step 5: item types, items, the item history and the per-game player map (WEBSITE_SPEC.md sections 2,
-- 3 `item_type` and `item`, 5.2, 9; decision D4). The `item` table is THE record of item ownership; nothing
-- else stores or caches who owns an item.
--
-- What the database itself enforces (not just the code):
-- - A game's item can only be of a type that game declared (composite foreign key on `(game_id, type_key)`),
--   so a game can never grant an item of another game's type.
-- - `state` is owned, listed or consumed; `attributes` is a JSON object (decision D4) of at most 4096 bytes.
-- - `item_event` is append-only (the history of every grant and consume: actor game, account, idempotency
--   key, time) and keeps one event per (game, kind, idempotency_key): the idempotency record of the writes.
--   A retried grant or consume finds its key taken and answers the first result; nothing applies twice.
-- - `game_player` maps a per-game player id (player_ids.rs) to its account, one row per (game, account). It
--   is written when the platform first hands the id to the game (a verified play token), so a game can only
--   address players that played it.

-- The opaque per-game player id of an account (`p_` + 32 hex), as the game knows it.
CREATE TABLE game_player (
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    player_id text NOT NULL,
    account_id bigint NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    first_seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, player_id),
    CONSTRAINT game_player_one_id_per_account UNIQUE (game_id, account_id),
    CONSTRAINT game_player_id_shape CHECK (player_id ~ '^p_[0-9a-f]{32}$')
);

-- The spec entity: declared by the game. `tradable` is the game's rule; it only governs listing (step 6).
-- `schema_version` must increase on every change of the type (item_rules::plan_type_declaration).
CREATE TABLE item_type (
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    type_key text NOT NULL,
    name text NOT NULL,
    tradable boolean NOT NULL,
    schema_version bigint NOT NULL,
    declared_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, type_key),
    CONSTRAINT item_type_key_shape CHECK (type_key ~ '^[a-z][a-z0-9_]*$' AND length(type_key) <= 40),
    CONSTRAINT item_type_name_shape CHECK (length(btrim(name)) BETWEEN 1 AND 60),
    CONSTRAINT item_type_schema_version_positive CHECK (schema_version >= 1)
);

-- The spec entity. `owner_account` has no ON DELETE: an account that owns items cannot be deleted.
CREATE TABLE item (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    game_id bigint NOT NULL,
    type_key text NOT NULL,
    owner_account bigint NOT NULL REFERENCES account (id),
    state text NOT NULL DEFAULT 'owned',
    attributes jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT item_type_declared FOREIGN KEY (game_id, type_key) REFERENCES item_type (game_id, type_key),
    CONSTRAINT item_state_known CHECK (state IN ('owned', 'listed', 'consumed')),
    CONSTRAINT item_attributes_object CHECK (jsonb_typeof(attributes) = 'object'),
    CONSTRAINT item_attributes_bounded CHECK (octet_length(attributes::text) <= 4096)
);

CREATE INDEX item_by_owner ON item (owner_account, game_id, id);
CREATE INDEX item_by_game_owner ON item (game_id, owner_account, id);

-- The history of every item write (append-only) and THE idempotency record: one event per game, kind and
-- idempotency key. `kind` is a free lowercase word (`granted`, `consumed`; step 6 adds its own).
CREATE TABLE item_event (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    item_id bigint NOT NULL REFERENCES item (id),
    game_id bigint NOT NULL REFERENCES game (id),
    account_id bigint NOT NULL REFERENCES account (id),
    kind text NOT NULL,
    idempotency_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT item_event_kind_shape CHECK (kind ~ '^[a-z][a-z0-9_]*$' AND length(kind) <= 40),
    CONSTRAINT item_event_idempotency_key_shape CHECK (length(idempotency_key) BETWEEN 1 AND 128),
    CONSTRAINT item_event_idempotency_unique UNIQUE (game_id, kind, idempotency_key)
);

CREATE INDEX item_event_by_item ON item_event (item_id, id);

CREATE FUNCTION item_event_refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: % is refused; record a new event instead', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TRIGGER item_event_append_only BEFORE UPDATE OR DELETE ON item_event
    FOR EACH ROW EXECUTE FUNCTION item_event_refuse_change();
CREATE TRIGGER item_event_no_truncate BEFORE TRUNCATE ON item_event
    FOR EACH STATEMENT EXECUTE FUNCTION item_event_refuse_change();

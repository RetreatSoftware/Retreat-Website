-- Build step 7: rankings (WEBSITE_SPEC.md sections 3 `score`, 5.2 `POST /game/scores`, 8). Each game declares
-- its boards; the platform keeps the best reported value per account, board and period, and every report.
--
-- What the database itself enforces (not just the code):
-- - A score can only be on a board its game declared (composite foreign key on `(game_id, board_key)`), so a
--   game can never report to another game's board.
-- - A board's `sort_order` and `scope` never change once declared (trigger `board_definition_fixed`): its
--   stored best values were chosen by them (ranking_rules::plan_board_declaration).
-- - One best value per (game, board, period, account): `score`'s primary key. `period` is `all` for an
--   all-time board and the ISO 8601 week in UTC (`2026-W50`) for a weekly one.
-- - `score_report` is append-only (every report: game, board, period, account, value, the best after it,
--   idempotency key, time) and keeps one report per (game, idempotency_key): the idempotency record of
--   `POST /api/v1/game/scores`. A retried report finds its key taken and answers the first result.
-- Scores are not economic: no ledger table is touched.

-- A game's board. Bounds are inclusive and within +-10^15 (exact as JSON numbers).
CREATE TABLE board (
    game_id bigint NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    board_key text NOT NULL,
    name text NOT NULL,
    sort_order text NOT NULL,
    scope text NOT NULL,
    min_value bigint NOT NULL,
    max_value bigint NOT NULL,
    schema_version bigint NOT NULL,
    declared_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, board_key),
    CONSTRAINT board_key_shape CHECK (board_key ~ '^[a-z][a-z0-9_]*$' AND length(board_key) <= 40),
    CONSTRAINT board_name_shape CHECK (length(btrim(name)) BETWEEN 1 AND 60),
    CONSTRAINT board_sort_order_known CHECK (sort_order IN ('higher_is_better', 'lower_is_better')),
    CONSTRAINT board_scope_known CHECK (scope IN ('all_time', 'weekly')),
    CONSTRAINT board_bounds_ordered CHECK (min_value <= max_value),
    CONSTRAINT board_bounds_limited CHECK (
        min_value >= -1000000000000000 AND max_value <= 1000000000000000
    ),
    CONSTRAINT board_schema_version_positive CHECK (schema_version >= 1)
);

CREATE FUNCTION board_refuse_definition_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.sort_order <> OLD.sort_order OR NEW.scope <> OLD.scope THEN
        RAISE EXCEPTION 'board %/% keeps its sort_order and scope; declare a new board_key instead',
            OLD.game_id, OLD.board_key
            USING ERRCODE = 'restrict_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER board_definition_fixed BEFORE UPDATE ON board
    FOR EACH ROW EXECUTE FUNCTION board_refuse_definition_change();

-- The spec entity: the best value of an account on a board in a period. `reported_at` is when that best
-- value was reported (an equal or worse report changes nothing; the earlier report wins a tie).
CREATE TABLE score (
    game_id bigint NOT NULL,
    board_key text NOT NULL,
    period text NOT NULL,
    account_id bigint NOT NULL REFERENCES account (id),
    value bigint NOT NULL,
    reported_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, board_key, period, account_id),
    CONSTRAINT score_board_declared FOREIGN KEY (game_id, board_key) REFERENCES board (game_id, board_key),
    CONSTRAINT score_period_shape CHECK (period = 'all' OR period ~ '^[0-9]{4}-W[0-9]{2}$')
);

CREATE INDEX score_by_board_value ON score (game_id, board_key, period, value);

-- Every report, as the game sent it, and THE idempotency record of the scores API.
CREATE TABLE score_report (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    game_id bigint NOT NULL,
    board_key text NOT NULL,
    period text NOT NULL,
    account_id bigint NOT NULL REFERENCES account (id),
    value bigint NOT NULL,
    best_value bigint NOT NULL,
    improved boolean NOT NULL,
    idempotency_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT score_report_board_declared FOREIGN KEY (game_id, board_key) REFERENCES board (game_id, board_key),
    CONSTRAINT score_report_idempotency_key_shape CHECK (length(idempotency_key) BETWEEN 1 AND 128),
    CONSTRAINT score_report_idempotency_unique UNIQUE (game_id, idempotency_key)
);

CREATE FUNCTION score_report_refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: % is refused; report again instead', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TRIGGER score_report_append_only BEFORE UPDATE OR DELETE ON score_report
    FOR EACH ROW EXECUTE FUNCTION score_report_refuse_change();
CREATE TRIGGER score_report_no_truncate BEFORE TRUNCATE ON score_report
    FOR EACH STATEMENT EXECUTE FUNCTION score_report_refuse_change();

-- Build step 4: the ledger (WEBSITE_SPEC.md sections 2, 3 `ledger_entry`, 7, 9). THE only source of truth for
-- balances. Amounts are bigint in the smallest unit of the currency (no floats). A balance is the sum of an
-- account's deltas, read through the derived view `ledger_balance`; no table stores a balance.
--
-- What the database itself enforces (not just the code):
-- - Append-only: `ledger_entry`, `ledger_tx` and `ledger_environment` refuse UPDATE, DELETE and TRUNCATE.
-- - Environment: every transaction and entry carries `environment`; only 'test' exists and the CHECK on
--   `ledger_environment` refuses any other until build step 7 (decision D1) adds the real model. Test
--   environments can never be marked convertible. An entry's environment must be its transaction's (FK).
-- - Idempotency: one transaction per (environment, idempotency_key). The faucet's key is
--   `test_faucet/<account_id>/<unix day>`, so a retried or concurrent claim cannot mint twice.
-- - Balance rule (checked at commit): every transaction sums to zero, except a `test_faucet` mint, which is
--   exactly one positive entry with reason `test_faucet`; the reason `test_faucet` appears in no other kind.
--   So step 6's buy (two entries summing to zero) and a later fee entry fit without a schema change, and
--   total supply always equals total test mints.

CREATE TABLE ledger_environment (
    name text PRIMARY KEY,
    -- Whether a balance of this environment could ever be converted into anything outside the ledger.
    convertible boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- Step 7 (D1) replaces this CHECK in its own migration; until then only the test environment exists.
    CONSTRAINT ledger_environment_only_test CHECK (name = 'test'),
    CONSTRAINT ledger_environment_test_never_convertible CHECK (name <> 'test' OR convertible = false)
);

INSERT INTO ledger_environment (name, convertible) VALUES ('test', false);

-- One atomic economic operation. `kind` names what it is (`test_faucet` now; `trade` and others later).
CREATE TABLE ledger_tx (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    environment text NOT NULL REFERENCES ledger_environment (name),
    kind text NOT NULL,
    idempotency_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT ledger_tx_kind_shape CHECK (kind ~ '^[a-z][a-z0-9_]*$' AND length(kind) <= 40),
    CONSTRAINT ledger_tx_idempotency_key_shape CHECK (length(idempotency_key) BETWEEN 1 AND 160),
    CONSTRAINT ledger_tx_idempotency_unique UNIQUE (environment, idempotency_key),
    CONSTRAINT ledger_tx_id_environment UNIQUE (id, environment)
);

-- The spec entity. `account_id` has no ON DELETE: an account with ledger history cannot be deleted.
CREATE TABLE ledger_entry (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tx_id bigint NOT NULL,
    environment text NOT NULL,
    account_id bigint NOT NULL REFERENCES account (id),
    delta bigint NOT NULL,
    reason text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT ledger_entry_tx FOREIGN KEY (tx_id, environment) REFERENCES ledger_tx (id, environment),
    CONSTRAINT ledger_entry_delta_not_zero CHECK (delta <> 0),
    -- Bounds every sum far below bigint overflow.
    CONSTRAINT ledger_entry_delta_bounded CHECK (delta BETWEEN -1000000000000 AND 1000000000000),
    CONSTRAINT ledger_entry_reason_shape CHECK (reason ~ '^[a-z][a-z0-9_]*$' AND length(reason) <= 40)
);

CREATE INDEX ledger_entry_by_account ON ledger_entry (environment, account_id, id);
CREATE INDEX ledger_entry_by_tx ON ledger_entry (tx_id);

-- THE derived balance view: never stored, always the sum of the entries.
CREATE VIEW ledger_balance AS
SELECT environment, account_id, SUM(delta)::bigint AS balance, count(*)::bigint AS entries
FROM ledger_entry
GROUP BY environment, account_id;

-- Append-only.
CREATE FUNCTION ledger_refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is append-only: % is refused; correct a mistake with a new transaction', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TRIGGER ledger_entry_append_only BEFORE UPDATE OR DELETE ON ledger_entry
    FOR EACH ROW EXECUTE FUNCTION ledger_refuse_change();
CREATE TRIGGER ledger_entry_no_truncate BEFORE TRUNCATE ON ledger_entry
    FOR EACH STATEMENT EXECUTE FUNCTION ledger_refuse_change();
CREATE TRIGGER ledger_tx_append_only BEFORE UPDATE OR DELETE ON ledger_tx
    FOR EACH ROW EXECUTE FUNCTION ledger_refuse_change();
CREATE TRIGGER ledger_tx_no_truncate BEFORE TRUNCATE ON ledger_tx
    FOR EACH STATEMENT EXECUTE FUNCTION ledger_refuse_change();
CREATE TRIGGER ledger_environment_append_only BEFORE UPDATE OR DELETE ON ledger_environment
    FOR EACH ROW EXECUTE FUNCTION ledger_refuse_change();
CREATE TRIGGER ledger_environment_no_truncate BEFORE TRUNCATE ON ledger_environment
    FOR EACH STATEMENT EXECUTE FUNCTION ledger_refuse_change();

-- The balance rule of one transaction, checked at commit (deferred), once per inserted entry or transaction.
CREATE FUNCTION ledger_check_tx_balance() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    checked_tx bigint;
    tx_kind text;
    entry_count bigint;
    total numeric;
    mint_entries bigint;
BEGIN
    IF TG_TABLE_NAME = 'ledger_tx' THEN
        checked_tx := NEW.id;
    ELSE
        checked_tx := NEW.tx_id;
    END IF;
    SELECT kind INTO tx_kind FROM ledger_tx WHERE id = checked_tx;
    SELECT count(*), COALESCE(SUM(delta), 0), count(*) FILTER (WHERE reason = 'test_faucet')
        INTO entry_count, total, mint_entries
        FROM ledger_entry WHERE tx_id = checked_tx;
    IF entry_count = 0 THEN
        RAISE EXCEPTION 'ledger transaction % (%) has no entries', checked_tx, tx_kind
            USING ERRCODE = 'check_violation';
    END IF;
    IF tx_kind = 'test_faucet' THEN
        IF entry_count <> 1 OR mint_entries <> 1 OR total <= 0 THEN
            RAISE EXCEPTION 'test_faucet transaction % must be exactly one positive test_faucet entry', checked_tx
                USING ERRCODE = 'check_violation';
        END IF;
    ELSE
        IF mint_entries <> 0 THEN
            RAISE EXCEPTION 'ledger transaction % (%) has a test_faucet entry; only test_faucet transactions mint', checked_tx, tx_kind
                USING ERRCODE = 'check_violation';
        END IF;
        IF total <> 0 THEN
            RAISE EXCEPTION 'ledger transaction % (%) sums to %, not 0', checked_tx, tx_kind, total
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER ledger_entry_tx_balanced AFTER INSERT ON ledger_entry
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ledger_check_tx_balance();
CREATE CONSTRAINT TRIGGER ledger_tx_has_entries AFTER INSERT ON ledger_tx
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ledger_check_tx_balance();

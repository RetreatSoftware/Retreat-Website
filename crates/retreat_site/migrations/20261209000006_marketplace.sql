-- Build step 6: the marketplace (WEBSITE_SPEC.md sections 3 `listing` and `trade`, 6, 9). A listing puts one
-- owned, tradable item up for sale at a price in whole test RET; a buy is one transaction that moves the price
-- (two ledger entries summing to zero), the item (owner -> buyer, state -> owned), closes the listing and writes
-- the trade. `market.rs` writes them; `market_rules.rs` holds the pure rules.
--
-- What the database itself enforces (not just the code):
-- - At most one open listing per item (partial unique index `listing_one_open_per_item`).
-- - The listing state machine: open -> sold or open -> cancelled, once; item, seller, price and created_at never
--   change; listings are never deleted (`listing_state_change`).
-- - An item is `listed` exactly when it has an open listing, and that listing's seller owns it (deferred
--   constraint triggers on `item` and `listing`, checked at commit).
-- - `trade` is append-only, one per listing and one per ledger transaction; buyer and seller differ.

CREATE TABLE listing (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    item_id bigint NOT NULL REFERENCES item (id),
    seller bigint NOT NULL REFERENCES account (id),
    -- Whole RET (the smallest unit), at most market_rules::PRICE_MAX.
    price bigint NOT NULL,
    state text NOT NULL DEFAULT 'open',
    created_at timestamptz NOT NULL DEFAULT now(),
    closed_at timestamptz,
    CONSTRAINT listing_price_positive CHECK (price BETWEEN 1 AND 1000000000),
    CONSTRAINT listing_state_known CHECK (state IN ('open', 'sold', 'cancelled')),
    CONSTRAINT listing_closed_when_not_open CHECK ((state = 'open') = (closed_at IS NULL))
);

CREATE UNIQUE INDEX listing_one_open_per_item ON listing (item_id) WHERE state = 'open';
CREATE INDEX listing_open_by_time ON listing (created_at DESC, id DESC) WHERE state = 'open';
CREATE INDEX listing_by_seller ON listing (seller, id);

CREATE TABLE trade (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    listing_id bigint NOT NULL REFERENCES listing (id),
    buyer bigint NOT NULL REFERENCES account (id),
    seller bigint NOT NULL REFERENCES account (id),
    price bigint NOT NULL,
    tx_id bigint NOT NULL REFERENCES ledger_tx (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT trade_one_per_listing UNIQUE (listing_id),
    CONSTRAINT trade_one_per_tx UNIQUE (tx_id),
    CONSTRAINT trade_price_positive CHECK (price > 0),
    CONSTRAINT trade_buyer_not_seller CHECK (buyer <> seller)
);

CREATE INDEX trade_by_buyer ON trade (buyer, id);
CREATE INDEX trade_by_seller ON trade (seller, id);

-- The listing state machine.
CREATE FUNCTION listing_check_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'listing is never deleted: close it (sold or cancelled) instead'
            USING ERRCODE = 'restrict_violation';
    END IF;
    IF OLD.state <> 'open' THEN
        RAISE EXCEPTION 'listing % is % and can no longer change', OLD.id, OLD.state
            USING ERRCODE = 'restrict_violation';
    END IF;
    IF NEW.item_id <> OLD.item_id OR NEW.seller <> OLD.seller OR NEW.price <> OLD.price
        OR NEW.created_at <> OLD.created_at THEN
        RAISE EXCEPTION 'listing %: item, seller, price and created_at never change; cancel and list again', OLD.id
            USING ERRCODE = 'restrict_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER listing_state_change BEFORE UPDATE OR DELETE ON listing
    FOR EACH ROW EXECUTE FUNCTION listing_check_change();
CREATE TRIGGER listing_no_truncate BEFORE TRUNCATE ON listing
    FOR EACH STATEMENT EXECUTE FUNCTION item_event_refuse_change();

-- An item is listed exactly when it has an open listing, whose seller owns it. Checked at commit, so a
-- transaction may change the item and the listing in either order.
CREATE FUNCTION item_listing_check(checked_item bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    item_state text;
    item_owner bigint;
    open_seller bigint;
BEGIN
    SELECT state, owner_account INTO item_state, item_owner FROM item WHERE id = checked_item;
    SELECT seller INTO open_seller FROM listing WHERE item_id = checked_item AND state = 'open';
    IF (item_state = 'listed') <> (open_seller IS NOT NULL) THEN
        RAISE EXCEPTION 'item % is % but % an open listing; list and cancel through the marketplace',
            checked_item, item_state, CASE WHEN open_seller IS NULL THEN 'has no' ELSE 'has' END
            USING ERRCODE = 'check_violation';
    END IF;
    IF open_seller IS NOT NULL AND open_seller <> item_owner THEN
        RAISE EXCEPTION 'item % is owned by account % but listed by account %', checked_item, item_owner, open_seller
            USING ERRCODE = 'check_violation';
    END IF;
END;
$$;

CREATE FUNCTION item_listing_check_item() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM item_listing_check(NEW.id);
    RETURN NULL;
END;
$$;

CREATE FUNCTION item_listing_check_listing() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM item_listing_check(NEW.item_id);
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER item_listing_consistent_item AFTER INSERT OR UPDATE ON item
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION item_listing_check_item();
CREATE CONSTRAINT TRIGGER item_listing_consistent_listing AFTER INSERT OR UPDATE ON listing
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION item_listing_check_listing();

-- Trades are history: append-only.
CREATE TRIGGER trade_append_only BEFORE UPDATE OR DELETE ON trade
    FOR EACH ROW EXECUTE FUNCTION item_event_refuse_change();
CREATE TRIGGER trade_no_truncate BEFORE TRUNCATE ON trade
    FOR EACH STATEMENT EXECUTE FUNCTION item_event_refuse_change();

//! The marketplace against PostgreSQL (build step 6, WEBSITE_SPEC.md sections 3, 6, 9): list, cancel and buy
//! for the signed-in account, and the reads of the marketplace page, a game page's open listings and the
//! trade history. Pure rules: `market_rules`. Schema and the invariants the database enforces: migration
//! `20261209000006_marketplace.sql`.
//!
//! **Locking order** (every write takes its locks in this order, so two writes never wait on each other in a
//! cycle): the buyer's `account` row (buy only), then the `listing` row, then the `item` row. List locks only
//! the item (it creates the listing).
//!
//! **Buy is one transaction** (spec section 6): lock the buyer's account so two spends of one buyer run one
//! after another and the second sees the first's entries; lock the listing so two buys of one listing run one
//! after another and the second sees it sold; check the rule (`plan_purchase`) with the balance read under
//! those locks; insert the `ledger_tx` with the key `trade/<listing id>` (`ON CONFLICT DO NOTHING`, unique
//! per environment: a listing is paid for at most once); two entries summing to zero (`trade_buy` from the
//! buyer, `trade_sale` to the seller; no fee in step 6); the item to the buyer and `owned` (it keeps its
//! `game_id`); the listing `sold`; the trade; the item's `sold` event. Any error drops the transaction, which
//! rolls all of it back.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::account_rules::database_error;
use crate::commands::CommandError;
use crate::item_rules::ItemState;
use crate::ledger_rules::TEST_ENVIRONMENT;
use crate::market_rules::{
    CancelPlan, EVENT_LISTED, EVENT_SOLD, EVENT_UNLISTED, ListPlan, ListableItem, ListingFacts,
    ListingState, OpenListing, PurchasePlan, REASON_TRADE_BUY, REASON_TRADE_SALE,
    TRADE_HISTORY_LIMIT, TX_KIND_TRADE, listing_event_key, plan_cancel, plan_listing,
    plan_purchase, trade_idempotency_key,
};
use crate::wallet::balance_in;

/// Answer of a list request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedItem {
    pub listing_id: i64,
    pub item_id: i64,
    pub price: i64,
    /// True when this repeated an earlier list request and changed nothing.
    pub replayed: bool,
}

/// Answer of a cancel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelledListing {
    pub listing_id: i64,
    pub item_id: i64,
    pub replayed: bool,
}

/// Answer of a buy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purchase {
    pub trade_id: i64,
    pub listing_id: i64,
    pub item_id: i64,
    pub price: i64,
    /// The ledger transaction that moved the price.
    pub tx_id: i64,
    /// True when this buyer had bought it already: nothing changed.
    pub replayed: bool,
}

async fn begin(pool: &PgPool, what: &str) -> Result<Transaction<'static, Postgres>, CommandError> {
    pool.begin()
        .await
        .map_err(|error| database_error(&format!("starting {what}"), error))
}

async fn commit(transaction: Transaction<'_, Postgres>, what: &str) -> Result<(), CommandError> {
    transaction
        .commit()
        .await
        .map_err(|error| database_error(&format!("finishing {what}"), error))
}

/// Records a marketplace write in the item's append-only history (`item_event`).
async fn record_item_event(
    transaction: &mut Transaction<'_, Postgres>,
    item_id: i64,
    actor: i64,
    kind: &str,
    listing_id: i64,
) -> Result<(), CommandError> {
    sqlx::query(
        "INSERT INTO item_event (item_id, game_id, account_id, kind, idempotency_key) \
         SELECT id, game_id, $2, $3, $4 FROM item WHERE id = $1",
    )
    .bind(item_id)
    .bind(actor)
    .bind(kind)
    .bind(listing_event_key(listing_id))
    .execute(&mut **transaction)
    .await
    .map_err(|error| database_error("recording the item history", error))?;
    Ok(())
}

async fn set_item(
    transaction: &mut Transaction<'_, Postgres>,
    item_id: i64,
    owner: i64,
    state: ItemState,
) -> Result<(), CommandError> {
    sqlx::query("UPDATE item SET owner_account = $2, state = $3, updated_at = now() WHERE id = $1")
        .bind(item_id)
        .bind(owner)
        .bind(state.as_str())
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error("updating the item", error))?;
    Ok(())
}

/// Lists `seller`'s item for `price` whole RET (`plan_listing`): the item becomes `listed` (escrow: unavailable
/// to its game, consume refuses it). A repeat at the same price while the listing is open changes nothing.
pub async fn list_item(
    pool: &PgPool,
    seller: i64,
    item_id: i64,
    price: i64,
) -> Result<ListedItem, CommandError> {
    let mut transaction = begin(pool, "the listing").await?;
    let item = sqlx::query(
        "SELECT i.owner_account, i.state, t.tradable FROM item i \
         JOIN item_type t ON t.game_id = i.game_id AND t.type_key = i.type_key \
         WHERE i.id = $1 FOR UPDATE OF i",
    )
    .bind(item_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the item", error))?
    .map(|row| {
        let state: String = row.get(1);
        ListableItem {
            owner_account: row.get(0),
            state: ItemState::parse(&state).unwrap_or(ItemState::Consumed),
            tradable: row.get(2),
        }
    });
    let open = sqlx::query("SELECT id, price FROM listing WHERE item_id = $1 AND state = 'open'")
        .bind(item_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| database_error("reading the item's listing", error))?
        .map(|row| OpenListing {
            listing_id: row.get(0),
            price: row.get(1),
        });
    match plan_listing(item_id, item, seller, price, open)? {
        ListPlan::Replay { listing_id } => Ok(ListedItem {
            listing_id,
            item_id,
            price,
            replayed: true,
        }),
        ListPlan::Create => {
            let listing_id: i64 = sqlx::query_scalar(
                "INSERT INTO listing (item_id, seller, price, state) VALUES ($1, $2, $3, $4) RETURNING id",
            )
            .bind(item_id)
            .bind(seller)
            .bind(price)
            .bind(ListingState::Open.as_str())
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| database_error("storing the listing", error))?;
            set_item(&mut transaction, item_id, seller, ItemState::Listed).await?;
            record_item_event(&mut transaction, item_id, seller, EVENT_LISTED, listing_id).await?;
            commit(transaction, "the listing").await?;
            Ok(ListedItem {
                listing_id,
                item_id,
                price,
                replayed: false,
            })
        }
    }
}

/// Reads a listing under its row lock.
async fn lock_listing(
    transaction: &mut Transaction<'_, Postgres>,
    listing_id: i64,
) -> Result<Option<ListingFacts>, CommandError> {
    Ok(
        sqlx::query("SELECT item_id, seller, price, state FROM listing WHERE id = $1 FOR UPDATE")
            .bind(listing_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|error| database_error("reading the listing", error))?
            .map(|row| {
                let state: String = row.get(3);
                ListingFacts {
                    item_id: row.get(0),
                    seller: row.get(1),
                    price: row.get(2),
                    state: ListingState::parse(&state).unwrap_or(ListingState::Cancelled),
                }
            }),
    )
}

async fn close_listing(
    transaction: &mut Transaction<'_, Postgres>,
    listing_id: i64,
    state: ListingState,
) -> Result<(), CommandError> {
    sqlx::query("UPDATE listing SET state = $2, closed_at = now() WHERE id = $1")
        .bind(listing_id)
        .bind(state.as_str())
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error("closing the listing", error))?;
    Ok(())
}

async fn lock_item(
    transaction: &mut Transaction<'_, Postgres>,
    item_id: i64,
) -> Result<(), CommandError> {
    sqlx::query("SELECT id FROM item WHERE id = $1 FOR UPDATE")
        .bind(item_id)
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error("locking the item", error))?;
    Ok(())
}

/// Cancels `actor`'s open listing (`plan_cancel`): the item is `owned` again. A repeat changes nothing.
pub async fn cancel_listing(
    pool: &PgPool,
    actor: i64,
    listing_id: i64,
) -> Result<CancelledListing, CommandError> {
    let mut transaction = begin(pool, "the cancel").await?;
    let listing = lock_listing(&mut transaction, listing_id).await?;
    let plan = plan_cancel(listing_id, listing, actor)?;
    let item_id = listing.map(|listing| listing.item_id).unwrap_or_default();
    if plan == CancelPlan::Replay {
        return Ok(CancelledListing {
            listing_id,
            item_id,
            replayed: true,
        });
    }
    lock_item(&mut transaction, item_id).await?;
    close_listing(&mut transaction, listing_id, ListingState::Cancelled).await?;
    set_item(&mut transaction, item_id, actor, ItemState::Owned).await?;
    record_item_event(&mut transaction, item_id, actor, EVENT_UNLISTED, listing_id).await?;
    commit(transaction, "the cancel").await?;
    Ok(CancelledListing {
        listing_id,
        item_id,
        replayed: false,
    })
}

/// Buys a listing for `buyer` in one transaction (module header). A repeat by the same buyer answers the
/// trade and changes nothing.
pub async fn buy_listing(
    pool: &PgPool,
    buyer: i64,
    listing_id: i64,
) -> Result<Purchase, CommandError> {
    let mut transaction = begin(pool, "the purchase").await?;
    sqlx::query("SELECT id FROM account WHERE id = $1 FOR UPDATE")
        .bind(buyer)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("locking the buyer's account", error))?;
    let listing = lock_listing(&mut transaction, listing_id).await?;
    let earlier = sqlx::query("SELECT id, buyer, tx_id FROM trade WHERE listing_id = $1")
        .bind(listing_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| database_error("reading the listing's trade", error))?
        .map(|row| {
            (
                row.get::<i64, _>(0),
                row.get::<i64, _>(1),
                row.get::<i64, _>(2),
            )
        });
    let balance = balance_in(&mut transaction, buyer).await?;
    let plan = plan_purchase(
        listing_id,
        listing,
        buyer,
        balance,
        earlier.map(|(_, earlier_buyer, _)| earlier_buyer),
    )?;
    // plan_purchase refuses a missing listing, so it is present from here on.
    let Some(listing) = listing else {
        unreachable!("plan_purchase refuses a missing listing");
    };
    if plan == PurchasePlan::Replay {
        let Some((trade_id, _, tx_id)) = earlier else {
            unreachable!("plan_purchase replays only a sold listing with its trade");
        };
        return Ok(Purchase {
            trade_id,
            listing_id,
            item_id: listing.item_id,
            price: listing.price,
            tx_id,
            replayed: true,
        });
    }
    lock_item(&mut transaction, listing.item_id).await?;
    let tx_id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ($1, $2, $3) \
         ON CONFLICT ON CONSTRAINT ledger_tx_idempotency_unique DO NOTHING RETURNING id",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(TX_KIND_TRADE)
    .bind(trade_idempotency_key(listing_id))
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("recording the payment", error))?;
    let Some(tx_id) = tx_id else {
        // Cannot happen while the listing row is locked and open; refuse rather than pay twice.
        return Err(database_error(
            "recording the payment",
            format!("the ledger already holds a payment for listing {listing_id}"),
        ));
    };
    for (account, delta, reason) in [
        (buyer, -listing.price, REASON_TRADE_BUY),
        (listing.seller, listing.price, REASON_TRADE_SALE),
    ] {
        sqlx::query(
            "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(tx_id)
        .bind(TEST_ENVIRONMENT)
        .bind(account)
        .bind(delta)
        .bind(reason)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("moving the price", error))?;
    }
    set_item(&mut transaction, listing.item_id, buyer, ItemState::Owned).await?;
    close_listing(&mut transaction, listing_id, ListingState::Sold).await?;
    let trade_id: i64 = sqlx::query_scalar(
        "INSERT INTO trade (listing_id, buyer, seller, price, tx_id) VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(listing_id)
    .bind(buyer)
    .bind(listing.seller)
    .bind(listing.price)
    .bind(tx_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| database_error("writing the trade", error))?;
    record_item_event(
        &mut transaction,
        listing.item_id,
        buyer,
        EVENT_SOLD,
        listing_id,
    )
    .await?;
    commit(transaction, "the purchase").await?;
    Ok(Purchase {
        trade_id,
        listing_id,
        item_id: listing.item_id,
        price: listing.price,
        tx_id,
        replayed: false,
    })
}

/// One open listing as the marketplace and game pages show it.
#[derive(Debug, Clone, PartialEq)]
pub struct MarketListing {
    pub listing_id: i64,
    pub item_id: i64,
    pub price: i64,
    pub seller: i64,
    pub seller_name: String,
    /// `YYYY-MM-DD HH:MM` in UTC.
    pub listed_utc: String,
    pub game_slug: String,
    pub game_title: String,
    /// Only published games have a page to link to.
    pub game_published: bool,
    pub type_key: String,
    pub type_name: String,
    pub attributes: serde_json::Value,
}

/// The open listings, newest first: all of them, or those of one game (`game_id`), at most `limit`.
pub async fn load_open_listings(
    pool: &PgPool,
    game_id: Option<i64>,
    limit: Option<i64>,
) -> Result<Vec<MarketListing>, CommandError> {
    let rows = sqlx::query(
        "SELECT l.id, l.item_id, l.price, l.seller, a.display_name, \
                to_char(l.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
                g.slug, g.title, g.status = 'published', i.type_key, t.name, i.attributes::text \
         FROM listing l JOIN item i ON i.id = l.item_id JOIN game g ON g.id = i.game_id \
              JOIN item_type t ON t.game_id = i.game_id AND t.type_key = i.type_key \
              JOIN account a ON a.id = l.seller \
         WHERE l.state = 'open' AND ($1::bigint IS NULL OR i.game_id = $1) \
         ORDER BY l.created_at DESC, l.id DESC LIMIT $2",
    )
    .bind(game_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the open listings", error))?;
    rows.into_iter()
        .map(|row| {
            let attributes: String = row.get(11);
            Ok(MarketListing {
                listing_id: row.get(0),
                item_id: row.get(1),
                price: row.get(2),
                seller: row.get(3),
                seller_name: row.get(4),
                listed_utc: row.get(5),
                game_slug: row.get(6),
                game_title: row.get(7),
                game_published: row.get(8),
                type_key: row.get(9),
                type_name: row.get(10),
                attributes: serde_json::from_str(&attributes)
                    .map_err(|error| database_error("reading the item attributes", error))?,
            })
        })
        .collect()
}

/// Which side of a trade the viewer was on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeSide {
    Bought,
    Sold,
}

/// One row of the trade history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeRow {
    pub trade_id: i64,
    pub tx_id: i64,
    pub side: TradeSide,
    pub price: i64,
    pub counterparty_name: String,
    pub item_name: String,
    pub game_slug: String,
    pub game_title: String,
    pub game_published: bool,
    /// `YYYY-MM-DD HH:MM` in UTC.
    pub created_utc: String,
}

/// The account's purchases and sales, newest first, at most `TRADE_HISTORY_LIMIT`.
pub async fn load_trade_history(
    pool: &PgPool,
    account_id: i64,
) -> Result<Vec<TradeRow>, CommandError> {
    let rows = sqlx::query(
        "SELECT tr.id, tr.tx_id, tr.buyer = $1, tr.price, \
                CASE WHEN tr.buyer = $1 THEN s.display_name ELSE b.display_name END, \
                t.name, g.slug, g.title, g.status = 'published', \
                to_char(tr.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
         FROM trade tr JOIN listing l ON l.id = tr.listing_id JOIN item i ON i.id = l.item_id \
              JOIN game g ON g.id = i.game_id \
              JOIN item_type t ON t.game_id = i.game_id AND t.type_key = i.type_key \
              JOIN account b ON b.id = tr.buyer JOIN account s ON s.id = tr.seller \
         WHERE tr.buyer = $1 OR tr.seller = $1 ORDER BY tr.id DESC LIMIT $2",
    )
    .bind(account_id)
    .bind(TRADE_HISTORY_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the trade history", error))?;
    Ok(rows
        .into_iter()
        .map(|row| TradeRow {
            trade_id: row.get(0),
            tx_id: row.get(1),
            side: if row.get::<bool, _>(2) {
                TradeSide::Bought
            } else {
                TradeSide::Sold
            },
            price: row.get(3),
            counterparty_name: row.get(4),
            item_name: row.get(5),
            game_slug: row.get(6),
            game_title: row.get(7),
            game_published: row.get(8),
            created_utc: row.get(9),
        })
        .collect())
}

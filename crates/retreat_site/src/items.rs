//! Item types and items against PostgreSQL (build step 5, WEBSITE_SPEC.md sections 2, 5.2, 6; decision D4):
//! the game server's writes (declare types, grant, consume) and reads (a player's items), and the account's
//! inventory and a game's tradable types for the pages. Pure rules: `item_rules`. Schema and the invariants
//! the database enforces: migration `20261209000005_items.sql`.
//!
//! Every game call authenticates the game's server key (`game_access::authenticate_server_key`), so a game
//! acts only on its own types and items, and addresses players only by their per-game player id
//! (`game_access::account_of_player`), never by account id. No call here touches the ledger: games never
//! change balances (spec section 2), and nothing here moves an item between accounts (only the marketplace
//! buy does, `market.rs`).
//!
//! Idempotency: a grant or consume records one `item_event` per (game, kind, idempotency_key) in the same
//! transaction as its change. A retry finds the key taken and answers the first result (`replayed: true`);
//! the same key for a different write is refused (`idempotency_key_reused`). Two grants at once with one
//! key: the second waits on the unique index, then finds the key and rolls its own item back.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::account_rules::{database_error, too_many_attempts_error};
use crate::commands::CommandError;
use crate::game_access::{account_of_player, authenticate_server_key};
use crate::item_rules::{
    DeclaredType, EVENT_CONSUMED, EVENT_GRANTED, ItemFacts, ItemState, StoredType, TypeChange,
    check_consume, idempotency_key_reused_error, item_type_not_declared_error,
    plan_type_declaration, validate_attributes, validate_declaration, validate_idempotency_key,
    validate_player_id, validate_type_key,
};
use crate::market_rules::OpenListing;
use crate::rate_limit::{GameRateLimits, lock};

/// One type in `POST /api/v1/game/item-types`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemTypeEntry {
    pub type_key: String,
    pub name: String,
    pub tradable: bool,
}

/// Body of `POST /api/v1/game/item-types`: the types at this schema version. Types left out stay as they
/// are (items refer to them; a type is never deleted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclareItemTypesRequest {
    pub schema_version: i64,
    pub types: Vec<ItemTypeEntry>,
}

/// Answer of a declaration: how many types it inserted, updated, or found unchanged (a retry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemTypesDeclared {
    pub schema_version: i64,
    pub inserted: u64,
    pub updated: u64,
    pub unchanged: u64,
}

/// Body of `POST /api/v1/game/items/grant`: "player P obtained an item of type T".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrantItemRequest {
    pub player_id: String,
    pub type_key: String,
    pub idempotency_key: String,
    /// A JSON object (decision D4), at most 4096 bytes; absent means `{}`.
    #[serde(default)]
    pub attributes: Option<serde_json::Value>,
}

/// Body of `POST /api/v1/game/items/consume`: the player used or destroyed the item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumeItemRequest {
    pub player_id: String,
    pub item_id: i64,
    pub idempotency_key: String,
}

/// An item as a game sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameItem {
    pub item_id: i64,
    pub type_key: String,
    /// `owned` or `listed` (`consumed` only in a consume answer).
    pub state: String,
    /// True when the game may use it now (owned); a listed item is in escrow and unavailable.
    pub available: bool,
    pub attributes: serde_json::Value,
}

/// Answer of a grant. `replayed` is true when this was a retry of an earlier grant with the same key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrantedItem {
    pub item: GameItem,
    pub replayed: bool,
}

/// Answer of a consume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumedItem {
    pub item_id: i64,
    pub replayed: bool,
}

/// Answer of `GET /api/v1/game/items?player=P`: what the platform says P holds in this game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerItems {
    pub player_id: String,
    pub items: Vec<GameItem>,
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

/// Declares or updates the calling game's item types (schema version rule: `item_rules`). All or nothing:
/// one refused type refuses the call. Declarations of one game run one at a time (the game row is locked).
pub async fn declare_item_types(
    pool: &PgPool,
    server_key: Option<&str>,
    request: &DeclareItemTypesRequest,
) -> Result<ItemTypesDeclared, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    let declared: Vec<DeclaredType> = request
        .types
        .iter()
        .map(|entry| DeclaredType {
            type_key: entry.type_key.clone(),
            name: entry.name.clone(),
            tradable: entry.tradable,
        })
        .collect();
    let types = validate_declaration(request.schema_version, &declared)?;
    let mut transaction = begin(pool, "the item type declaration").await?;
    sqlx::query("SELECT id FROM game WHERE id = $1 FOR UPDATE")
        .bind(game_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("locking the game", error))?;
    let mut answer = ItemTypesDeclared {
        schema_version: request.schema_version,
        inserted: 0,
        updated: 0,
        unchanged: 0,
    };
    for declared in &types {
        let stored = sqlx::query(
            "SELECT name, tradable, schema_version FROM item_type WHERE game_id = $1 AND type_key = $2",
        )
        .bind(game_id)
        .bind(&declared.type_key)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| database_error("reading the item type", error))?
        .map(|row| StoredType {
            name: row.get(0),
            tradable: row.get(1),
            schema_version: row.get(2),
        });
        match plan_type_declaration(stored.as_ref(), request.schema_version, declared)? {
            TypeChange::Insert => {
                sqlx::query(
                    "INSERT INTO item_type (game_id, type_key, name, tradable, schema_version) \
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(game_id)
                .bind(&declared.type_key)
                .bind(&declared.name)
                .bind(declared.tradable)
                .bind(request.schema_version)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("storing the item type", error))?;
                answer.inserted += 1;
            }
            TypeChange::Update => {
                sqlx::query(
                    "UPDATE item_type SET name = $3, tradable = $4, schema_version = $5, updated_at = now() \
                     WHERE game_id = $1 AND type_key = $2",
                )
                .bind(game_id)
                .bind(&declared.type_key)
                .bind(&declared.name)
                .bind(declared.tradable)
                .bind(request.schema_version)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("updating the item type", error))?;
                answer.updated += 1;
            }
            TypeChange::Unchanged => answer.unchanged += 1,
        }
    }
    commit(transaction, "the item type declaration").await?;
    Ok(answer)
}

/// Reads one item of `game_id` as the game sees it.
async fn game_item_in(
    executor: &mut sqlx::PgConnection,
    item_id: i64,
) -> Result<GameItem, CommandError> {
    let row = sqlx::query("SELECT id, type_key, state, attributes::text FROM item WHERE id = $1")
        .bind(item_id)
        .fetch_one(executor)
        .await
        .map_err(|error| database_error("reading the item", error))?;
    game_item_of_row(&row)
}

fn game_item_of_row(row: &sqlx::postgres::PgRow) -> Result<GameItem, CommandError> {
    let state: String = row.get(2);
    let attributes: String = row.get(3);
    Ok(GameItem {
        item_id: row.get(0),
        type_key: row.get(1),
        available: ItemState::parse(&state).is_some_and(ItemState::is_usable_in_game),
        state,
        attributes: serde_json::from_str(&attributes)
            .map_err(|error| database_error("reading the item attributes", error))?,
    })
}

/// Grants the calling game's player an item of a type the game declared (tradable or not: `tradable`
/// governs only listing). Rate-limited per game. Idempotent by `idempotency_key`.
pub async fn grant_item(
    pool: &PgPool,
    limits: &GameRateLimits,
    server_key: Option<&str>,
    request: &GrantItemRequest,
) -> Result<GrantedItem, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    validate_player_id(&request.player_id)?;
    validate_type_key(&request.type_key)?;
    validate_idempotency_key(&request.idempotency_key)?;
    let attributes = validate_attributes(request.attributes.as_ref())?;
    lock(&limits.grant_per_game)
        .check_and_record(&game_id.to_string(), limits.now_secs())
        .map_err(|retry| too_many_attempts_error("item grant", retry))?;
    let account_id = account_of_player(pool, game_id, &request.player_id).await?;
    let declared: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM item_type WHERE game_id = $1 AND type_key = $2)",
    )
    .bind(game_id)
    .bind(&request.type_key)
    .fetch_one(pool)
    .await
    .map_err(|error| database_error("reading the item type", error))?;
    if !declared {
        return Err(item_type_not_declared_error(&request.type_key));
    }

    let mut transaction = begin(pool, "the item grant").await?;
    let item_id: i64 = sqlx::query_scalar(
        "INSERT INTO item (game_id, type_key, owner_account, state, attributes) \
         VALUES ($1, $2, $3, $4, $5::jsonb) RETURNING id",
    )
    .bind(game_id)
    .bind(&request.type_key)
    .bind(account_id)
    .bind(ItemState::Owned.as_str())
    .bind(&attributes)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| database_error("storing the item", error))?;
    let recorded: Option<i64> = sqlx::query_scalar(
        "INSERT INTO item_event (item_id, game_id, account_id, kind, idempotency_key) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT ON CONSTRAINT item_event_idempotency_unique DO NOTHING RETURNING id",
    )
    .bind(item_id)
    .bind(game_id)
    .bind(account_id)
    .bind(EVENT_GRANTED)
    .bind(&request.idempotency_key)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("recording the grant", error))?;
    if recorded.is_some() {
        let item = game_item_in(&mut transaction, item_id).await?;
        commit(transaction, "the item grant").await?;
        return Ok(GrantedItem {
            item,
            replayed: false,
        });
    }
    // The key was used before: undo this item and answer the first grant, if it was the same grant.
    transaction
        .rollback()
        .await
        .map_err(|error| database_error("undoing the repeated grant", error))?;
    let row = sqlx::query(
        "SELECT i.id, i.type_key, i.state, i.attributes::text, \
                (i.owner_account = $4 AND i.type_key = $5 AND i.attributes = $6::jsonb) \
         FROM item_event e JOIN item i ON i.id = e.item_id \
         WHERE e.game_id = $1 AND e.kind = $2 AND e.idempotency_key = $3",
    )
    .bind(game_id)
    .bind(EVENT_GRANTED)
    .bind(&request.idempotency_key)
    .bind(account_id)
    .bind(&request.type_key)
    .bind(&attributes)
    .fetch_one(pool)
    .await
    .map_err(|error| database_error("reading the earlier grant", error))?;
    let same_grant: bool = row.get(4);
    if !same_grant {
        return Err(idempotency_key_reused_error(
            &request.idempotency_key,
            "grant",
        ));
    }
    Ok(GrantedItem {
        item: game_item_of_row(&row)?,
        replayed: true,
    })
}

/// Consumes an item of the calling game that the player holds and that is not listed. Idempotent by
/// `idempotency_key`. The item row is locked first, so two consumes at once see each other.
pub async fn consume_item(
    pool: &PgPool,
    server_key: Option<&str>,
    request: &ConsumeItemRequest,
) -> Result<ConsumedItem, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    validate_player_id(&request.player_id)?;
    validate_idempotency_key(&request.idempotency_key)?;
    let account_id = account_of_player(pool, game_id, &request.player_id).await?;

    let mut transaction = begin(pool, "the item consume").await?;
    let facts =
        sqlx::query("SELECT game_id, owner_account, state FROM item WHERE id = $1 FOR UPDATE")
            .bind(request.item_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|error| database_error("reading the item", error))?
            .map(|row| {
                let state: String = row.get(2);
                ItemFacts {
                    game_id: row.get(0),
                    owner_account: row.get(1),
                    state: ItemState::parse(&state).unwrap_or(ItemState::Consumed),
                }
            });
    let earlier: Option<i64> = sqlx::query_scalar(
        "SELECT item_id FROM item_event WHERE game_id = $1 AND kind = $2 AND idempotency_key = $3",
    )
    .bind(game_id)
    .bind(EVENT_CONSUMED)
    .bind(&request.idempotency_key)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the earlier consume", error))?;
    if let Some(earlier_item) = earlier {
        return if earlier_item == request.item_id {
            Ok(ConsumedItem {
                item_id: request.item_id,
                replayed: true,
            })
        } else {
            Err(idempotency_key_reused_error(
                &request.idempotency_key,
                "consume",
            ))
        };
    }
    check_consume(request.item_id, facts, game_id, account_id)?;
    sqlx::query("UPDATE item SET state = $2, updated_at = now() WHERE id = $1")
        .bind(request.item_id)
        .bind(ItemState::Consumed.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("consuming the item", error))?;
    sqlx::query(
        "INSERT INTO item_event (item_id, game_id, account_id, kind, idempotency_key) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(request.item_id)
    .bind(game_id)
    .bind(account_id)
    .bind(EVENT_CONSUMED)
    .bind(&request.idempotency_key)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error("recording the consume", error))?;
    commit(transaction, "the item consume").await?;
    Ok(ConsumedItem {
        item_id: request.item_id,
        replayed: false,
    })
}

/// What the platform says `player_id` holds in the calling game: owned (available) and listed
/// (unavailable) items, oldest first. Consumed items are left out.
pub async fn list_player_items(
    pool: &PgPool,
    server_key: Option<&str>,
    player_id: &str,
) -> Result<PlayerItems, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    validate_player_id(player_id)?;
    let account_id = account_of_player(pool, game_id, player_id).await?;
    let rows = sqlx::query(
        "SELECT id, type_key, state, attributes::text FROM item \
         WHERE game_id = $1 AND owner_account = $2 AND state <> $3 ORDER BY id",
    )
    .bind(game_id)
    .bind(account_id)
    .bind(ItemState::Consumed.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the player's items", error))?;
    let items = rows
        .iter()
        .map(game_item_of_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PlayerItems {
        player_id: player_id.to_string(),
        items,
    })
}

/// One item of the inventory page.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryItem {
    pub item_id: i64,
    pub type_key: String,
    pub type_name: String,
    pub tradable: bool,
    pub state: ItemState,
    pub attributes: serde_json::Value,
    /// The open listing of a listed item (build step 6): its id (to cancel) and price.
    pub listing: Option<OpenListing>,
}

/// The items of one game in the inventory.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryGame {
    pub slug: String,
    pub title: String,
    /// Only published games have a page to link to.
    pub published: bool,
    pub items: Vec<InventoryItem>,
}

/// What the inventory page shows: the account's held items (owned and listed), grouped by game (games by
/// title, items oldest first). Consumed items are not shown.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryView {
    pub games: Vec<InventoryGame>,
}

/// Reads an account's inventory.
pub async fn load_inventory(pool: &PgPool, account_id: i64) -> Result<InventoryView, CommandError> {
    let rows = sqlx::query(
        "SELECT g.slug, g.title, g.status = 'published', i.id, i.type_key, t.name, t.tradable, i.state, \
                i.attributes::text, l.id, l.price \
         FROM item i JOIN game g ON g.id = i.game_id \
              JOIN item_type t ON t.game_id = i.game_id AND t.type_key = i.type_key \
              LEFT JOIN listing l ON l.item_id = i.id AND l.state = 'open' \
         WHERE i.owner_account = $1 AND i.state <> $2 \
         ORDER BY g.title, g.id, i.id",
    )
    .bind(account_id)
    .bind(ItemState::Consumed.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the inventory", error))?;
    let mut games: Vec<InventoryGame> = Vec::new();
    for row in rows {
        let slug: String = row.get(0);
        let state: String = row.get(7);
        let attributes: String = row.get(8);
        let item = InventoryItem {
            item_id: row.get(3),
            type_key: row.get(4),
            type_name: row.get(5),
            tradable: row.get(6),
            state: ItemState::parse(&state).unwrap_or(ItemState::Owned),
            attributes: serde_json::from_str(&attributes)
                .map_err(|error| database_error("reading the item attributes", error))?,
            listing: row.get::<Option<i64>, _>(9).map(|listing_id| OpenListing {
                listing_id,
                price: row.get(10),
            }),
        };
        match games.last_mut() {
            Some(game) if game.slug == slug => game.items.push(item),
            _ => games.push(InventoryGame {
                slug,
                title: row.get(1),
                published: row.get(2),
                items: vec![item],
            }),
        }
    }
    Ok(InventoryView { games })
}

/// A tradable item type of a game page (spec section 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradableItemType {
    pub type_key: String,
    pub name: String,
}

/// The game's tradable item types, by name.
pub async fn tradable_item_types(
    pool: &PgPool,
    game_id: i64,
) -> Result<Vec<TradableItemType>, CommandError> {
    let rows = sqlx::query(
        "SELECT type_key, name FROM item_type WHERE game_id = $1 AND tradable ORDER BY name, type_key",
    )
    .bind(game_id)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the game's item types", error))?;
    Ok(rows
        .into_iter()
        .map(|row| TradableItemType {
            type_key: row.get(0),
            name: row.get(1),
        })
        .collect())
}

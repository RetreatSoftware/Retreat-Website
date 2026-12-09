//! Pure rules of the marketplace (build step 6, WEBSITE_SPEC.md sections 3, 6, 10): the listing state
//! machine, prices, which items may be listed, who may cancel, when a buy is valid, the marketplace filter,
//! the ledger reasons and idempotency keys of a trade, and every refusal code. `market.rs` applies them
//! against PostgreSQL (which enforces the same invariants: migration `20261209000006_marketplace.sql`);
//! `app::status_of_error` maps the codes to HTTP statuses.
//!
//! Idempotency is by state (decision recorded in Retreat-Website/CLAUDE.md, step 6): a repeated list of the
//! same item at the same price while its listing is open, a repeated cancel of a cancelled listing by its
//! seller, and a repeated buy of a listing this buyer bought answer the first result (`replayed: true`) and
//! change nothing. The buy's ledger transaction carries the key `trade/<listing id>`, unique in the ledger,
//! so a listing can be paid for at most once.

use crate::commands::CommandError;
use crate::item_rules::{
    ERROR_ITEM_CONSUMED, ERROR_ITEM_LISTED, ERROR_ITEM_NOT_FOUND, ERROR_ITEM_NOT_OWNED, ItemState,
};

pub const ERROR_INVALID_PRICE: &str = "invalid_price";
pub const ERROR_INVALID_MARKET_REQUEST: &str = "invalid_market_request";
pub const ERROR_INVALID_MARKET_FILTER: &str = "invalid_market_filter";
pub const ERROR_ITEM_NOT_TRADABLE: &str = "item_not_tradable";
pub const ERROR_LISTING_NOT_FOUND: &str = "listing_not_found";
pub const ERROR_LISTING_NOT_YOURS: &str = "listing_not_yours";
pub const ERROR_LISTING_SOLD: &str = "listing_sold";
pub const ERROR_LISTING_CANCELLED: &str = "listing_cancelled";
pub const ERROR_BUY_OWN_LISTING: &str = "buy_own_listing";
pub const ERROR_INSUFFICIENT_BALANCE: &str = "insufficient_balance";

/// The highest price a seller may ask, in whole RET (the database checks it too). Well inside the ledger's
/// per-entry bound of 10^12.
pub const PRICE_MAX: i64 = 1_000_000_000;

/// `ledger_tx.kind` of a buy, and the reasons of its two entries (buyer pays, seller receives). A later fee is
/// a third entry `trade_fee` in the same zero-sum transaction (spec section 6), no schema change.
pub const TX_KIND_TRADE: &str = "trade";
pub const REASON_TRADE_BUY: &str = "trade_buy";
pub const REASON_TRADE_SALE: &str = "trade_sale";
/// Reserved for the later fee (not written in step 6); the integrity check already allows it in a trade.
pub const REASON_TRADE_FEE: &str = "trade_fee";

/// `item_event.kind` of each marketplace write on an item (its history); the event's idempotency key is
/// `listing_event_key(listing id)`.
pub const EVENT_LISTED: &str = "listed";
pub const EVENT_UNLISTED: &str = "unlisted";
pub const EVENT_SOLD: &str = "sold";

/// At most this many listings on the marketplace page, newest first.
pub const MARKET_PAGE_LIMIT: usize = 100;
/// At most this many open listings on a game page.
pub const GAME_PAGE_LISTING_LIMIT: usize = 12;
/// At most this many rows of trade history.
pub const TRADE_HISTORY_LIMIT: i64 = 50;

/// The ledger idempotency key of the buy of a listing: one per listing, so it is paid for at most once.
pub fn trade_idempotency_key(listing_id: i64) -> String {
    format!("{TX_KIND_TRADE}/{listing_id}")
}

/// The `item_event` idempotency key of a marketplace write on a listing's item.
pub fn listing_event_key(listing_id: i64) -> String {
    format!("listing/{listing_id}")
}

fn market_error(code: &'static str, message: impl Into<String>) -> CommandError {
    CommandError {
        code,
        message: message.into(),
    }
}

/// A listing's state (`listing.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingState {
    Open,
    Sold,
    Cancelled,
}

impl ListingState {
    pub const ALL: [ListingState; 3] = [
        ListingState::Open,
        ListingState::Sold,
        ListingState::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ListingState::Open => "open",
            ListingState::Sold => "sold",
            ListingState::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<ListingState> {
        ListingState::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
    }

    /// The state machine: only an open listing changes, to sold or cancelled, once.
    pub fn can_become(self, next: ListingState) -> bool {
        self == ListingState::Open && next != ListingState::Open
    }
}

/// A price as the seller types it: whole RET, digits only (surrounding spaces allowed), 1 to `PRICE_MAX`.
pub fn parse_price(text: &str) -> Result<i64, CommandError> {
    let trimmed = text.trim();
    let invalid = || {
        market_error(
            ERROR_INVALID_PRICE,
            format!(
                "price `{text}` must be a whole number of RET from 1 to {PRICE_MAX}, digits only (e.g. `120`)"
            ),
        )
    };
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    match trimmed.parse::<i64>() {
        Ok(price) if (1..=PRICE_MAX).contains(&price) => Ok(price),
        _ => Err(invalid()),
    }
}

/// An item or listing id given as a command argument or a form path: a positive integer.
pub fn parse_id(text: &str, what: &str) -> Result<i64, CommandError> {
    match text.trim().parse::<i64>() {
        Ok(id) if id > 0 => Ok(id),
        _ => Err(market_error(
            ERROR_INVALID_MARKET_REQUEST,
            format!(
                "{what} `{text}` is not an id; use the number the inventory or marketplace shows (e.g. `12`)"
            ),
        )),
    }
}

/// What a list request needs to know about the item, read under its row lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListableItem {
    pub owner_account: i64,
    pub state: ItemState,
    pub tradable: bool,
}

/// An item's open listing, if it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenListing {
    pub listing_id: i64,
    pub price: i64,
}

/// What a list request does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListPlan {
    /// A new open listing; the item becomes `listed`.
    Create,
    /// The same list request again (same seller, item and price, listing still open): answer it, change nothing.
    Replay { listing_id: i64 },
}

/// The list rule (spec section 6): only the owner, only an `owned` item, only a tradable type. A repeat of
/// the same request while its listing is open is a replay; a different price is refused (cancel first).
pub fn plan_listing(
    item_id: i64,
    item: Option<ListableItem>,
    seller: i64,
    price: i64,
    open_listing: Option<OpenListing>,
) -> Result<ListPlan, CommandError> {
    let Some(item) = item else {
        return Err(market_error(
            ERROR_ITEM_NOT_FOUND,
            format!(
                "there is no item {item_id}; list an item your inventory shows (`site.inventory.open`)"
            ),
        ));
    };
    if item.owner_account != seller {
        return Err(market_error(
            ERROR_ITEM_NOT_OWNED,
            format!("item {item_id} is not yours; you can only list items in your own inventory"),
        ));
    }
    match item.state {
        ItemState::Owned => {}
        ItemState::Listed => {
            return match open_listing {
                Some(open) if open.price == price => Ok(ListPlan::Replay {
                    listing_id: open.listing_id,
                }),
                Some(open) => Err(market_error(
                    ERROR_ITEM_LISTED,
                    format!(
                        "item {item_id} is already listed (listing {}, price {}); cancel that listing \
                         (`site.market.cancel {}`) before listing it at another price",
                        open.listing_id, open.price, open.listing_id
                    ),
                )),
                None => Err(market_error(
                    ERROR_ITEM_LISTED,
                    format!("item {item_id} is already listed"),
                )),
            };
        }
        ItemState::Consumed => {
            return Err(market_error(
                ERROR_ITEM_CONSUMED,
                format!("item {item_id} was used up in its game and can no longer be listed"),
            ));
        }
    }
    if !item.tradable {
        return Err(market_error(
            ERROR_ITEM_NOT_TRADABLE,
            format!(
                "item {item_id} is of a type its game marks as not tradable; only tradable items can be listed"
            ),
        ));
    }
    Ok(ListPlan::Create)
}

/// What a cancel or buy needs to know about a listing, read under its row lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingFacts {
    pub item_id: i64,
    pub seller: i64,
    pub price: i64,
    pub state: ListingState,
}

/// What a cancel does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelPlan {
    /// The listing becomes `cancelled` and the item `owned` again.
    Cancel,
    /// The seller cancelled it already: answer it, change nothing.
    Replay,
}

fn listing_not_found_error(listing_id: i64) -> CommandError {
    market_error(
        ERROR_LISTING_NOT_FOUND,
        format!(
            "there is no listing {listing_id}; open the marketplace (`site.market.open`) for the open listings"
        ),
    )
}

/// The cancel rule (spec section 6): only the seller, only an open listing (a repeat by the seller is a
/// replay).
pub fn plan_cancel(
    listing_id: i64,
    listing: Option<ListingFacts>,
    actor: i64,
) -> Result<CancelPlan, CommandError> {
    let Some(listing) = listing else {
        return Err(listing_not_found_error(listing_id));
    };
    if listing.seller != actor {
        return Err(market_error(
            ERROR_LISTING_NOT_YOURS,
            format!("listing {listing_id} is someone else's; only its seller can cancel it"),
        ));
    }
    match listing.state {
        ListingState::Open => Ok(CancelPlan::Cancel),
        ListingState::Cancelled => Ok(CancelPlan::Replay),
        ListingState::Sold => Err(market_error(
            ERROR_LISTING_SOLD,
            format!(
                "listing {listing_id} was already sold and cannot be cancelled; the sale is in your trade history"
            ),
        )),
    }
}

/// What a buy does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurchasePlan {
    /// Move the price and the item, close the listing, write the trade.
    Execute,
    /// This buyer bought it already: answer the trade, change nothing.
    Replay,
}

/// The purchase rule (spec section 6): an open listing of someone else, and a balance that covers the
/// price. `buyer_of_sold` is the buyer recorded for a sold listing (a repeat by that buyer is a replay).
pub fn plan_purchase(
    listing_id: i64,
    listing: Option<ListingFacts>,
    buyer: i64,
    buyer_balance: i64,
    buyer_of_sold: Option<i64>,
) -> Result<PurchasePlan, CommandError> {
    let Some(listing) = listing else {
        return Err(listing_not_found_error(listing_id));
    };
    match listing.state {
        ListingState::Sold if buyer_of_sold == Some(buyer) => return Ok(PurchasePlan::Replay),
        ListingState::Sold => {
            return Err(market_error(
                ERROR_LISTING_SOLD,
                format!(
                    "listing {listing_id} was already sold to another buyer; pick another listing on the marketplace"
                ),
            ));
        }
        ListingState::Cancelled => {
            return Err(market_error(
                ERROR_LISTING_CANCELLED,
                format!("listing {listing_id} was cancelled by its seller; pick another listing"),
            ));
        }
        ListingState::Open => {}
    }
    if listing.seller == buyer {
        return Err(market_error(
            ERROR_BUY_OWN_LISTING,
            format!(
                "listing {listing_id} is your own; you cannot buy it. Cancel it (`site.market.cancel {listing_id}`) \
                 to get the item back"
            ),
        ));
    }
    if buyer_balance < listing.price {
        return Err(market_error(
            ERROR_INSUFFICIENT_BALANCE,
            format!(
                "listing {listing_id} costs {} test RET but your test balance is {buyer_balance}; claim the test \
                 faucet (`site.wallet.faucet`) or pick a cheaper listing",
                listing.price
            ),
        ));
    }
    Ok(PurchasePlan::Execute)
}

/// The marketplace filter (`/market?q=..&game=..&type=..`, `site.market.filter <query>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarketFilter {
    /// Case-insensitive search over the item name and the game title; empty shows everything.
    pub search: String,
    /// A game slug.
    pub game: Option<String>,
    /// An item type key.
    pub item_type: Option<String>,
}

/// One listing as the filter sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterableListing {
    pub game_slug: String,
    pub game_title: String,
    pub type_key: String,
    pub type_name: String,
}

const SEARCH_MAX_CHARS: usize = 100;

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => {
                let hex = text.get(index + 1..index + 3)?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 2;
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push('+'),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

fn filter_error(message: impl Into<String>) -> CommandError {
    market_error(ERROR_INVALID_MARKET_FILTER, message)
}

/// Parses a marketplace query string (`q`, `game`, `type`; empty values mean "any").
pub fn parse_market_filter(query: &str) -> Result<MarketFilter, CommandError> {
    let mut filter = MarketFilter::default();
    for pair in query.trim_start_matches('?').split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, raw) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(raw)
            .ok_or_else(|| filter_error(format!("`{pair}` is not a valid query parameter")))?;
        let value = value.trim().to_string();
        match name {
            "q" => {
                if value.chars().count() > SEARCH_MAX_CHARS {
                    return Err(filter_error(format!(
                        "the search has more than {SEARCH_MAX_CHARS} characters; shorten it"
                    )));
                }
                filter.search = value;
            }
            "game" => filter.game = Some(value).filter(|value| !value.is_empty()),
            "type" => filter.item_type = Some(value).filter(|value| !value.is_empty()),
            other => {
                return Err(filter_error(format!(
                    "unknown marketplace filter `{other}`; use q=<search>, game=<game slug>, type=<item type key>"
                )));
            }
        }
    }
    Ok(filter)
}

impl MarketFilter {
    /// The query string of this filter (empty when it shows everything), in a fixed order.
    pub fn to_query_string(&self) -> String {
        let mut parts = Vec::new();
        if !self.search.is_empty() {
            parts.push(format!("q={}", percent_encode(&self.search)));
        }
        if let Some(game) = &self.game {
            parts.push(format!("game={}", percent_encode(game)));
        }
        if let Some(item_type) = &self.item_type {
            parts.push(format!("type={}", percent_encode(item_type)));
        }
        parts.join("&")
    }

    /// True when the listing passes every part of the filter.
    pub fn matches(&self, listing: &FilterableListing) -> bool {
        let game_ok = self
            .game
            .as_deref()
            .is_none_or(|game| game == listing.game_slug);
        let type_ok = self
            .item_type
            .as_deref()
            .is_none_or(|item_type| item_type == listing.type_key);
        let search = self.search.to_lowercase();
        let search_ok = search.is_empty()
            || listing.type_name.to_lowercase().contains(&search)
            || listing.game_title.to_lowercase().contains(&search);
        game_ok && type_ok && search_ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SELLER: i64 = 10;
    const BUYER: i64 = 20;

    fn item(owner: i64, state: ItemState, tradable: bool) -> Option<ListableItem> {
        Some(ListableItem {
            owner_account: owner,
            state,
            tradable,
        })
    }

    fn listing(state: ListingState, price: i64) -> Option<ListingFacts> {
        Some(ListingFacts {
            item_id: 1,
            seller: SELLER,
            price,
            state,
        })
    }

    #[test]
    fn the_listing_state_machine_only_closes_an_open_listing_once() {
        for state in ListingState::ALL {
            assert_eq!(ListingState::parse(state.as_str()), Some(state));
        }
        assert_eq!(ListingState::parse("listed"), None);
        assert!(ListingState::Open.can_become(ListingState::Sold));
        assert!(ListingState::Open.can_become(ListingState::Cancelled));
        assert!(!ListingState::Open.can_become(ListingState::Open));
        for closed in [ListingState::Sold, ListingState::Cancelled] {
            for next in ListingState::ALL {
                assert!(!closed.can_become(next), "{closed:?} -> {next:?}");
            }
        }
    }

    #[test]
    fn prices_are_whole_positive_ret_up_to_the_maximum() {
        assert_eq!(parse_price("120"), Ok(120));
        assert_eq!(parse_price(" 7 "), Ok(7));
        assert_eq!(parse_price(&PRICE_MAX.to_string()), Ok(PRICE_MAX));
        for bad in [
            "",
            " ",
            "0",
            "-5",
            "+5",
            "1.5",
            "1e3",
            "abc",
            "1,000",
            "1000000001",
            "99999999999999999999",
        ] {
            assert_eq!(
                parse_price(bad).unwrap_err().code,
                ERROR_INVALID_PRICE,
                "{bad}"
            );
        }
        assert_eq!(parse_id("12", "listing"), Ok(12));
        for bad in ["0", "-1", "x", ""] {
            assert_eq!(
                parse_id(bad, "listing").unwrap_err().code,
                ERROR_INVALID_MARKET_REQUEST
            );
        }
    }

    #[test]
    fn only_the_owner_lists_an_owned_tradable_item() {
        let owned = item(SELLER, ItemState::Owned, true);
        assert_eq!(
            plan_listing(1, owned, SELLER, 50, None),
            Ok(ListPlan::Create)
        );
        assert_eq!(
            plan_listing(1, None, SELLER, 50, None).unwrap_err().code,
            ERROR_ITEM_NOT_FOUND
        );
        assert_eq!(
            plan_listing(1, owned, BUYER, 50, None).unwrap_err().code,
            ERROR_ITEM_NOT_OWNED
        );
        assert_eq!(
            plan_listing(1, item(SELLER, ItemState::Owned, false), SELLER, 50, None)
                .unwrap_err()
                .code,
            ERROR_ITEM_NOT_TRADABLE
        );
        assert_eq!(
            plan_listing(1, item(SELLER, ItemState::Consumed, true), SELLER, 50, None)
                .unwrap_err()
                .code,
            ERROR_ITEM_CONSUMED
        );
        let listed = item(SELLER, ItemState::Listed, true);
        let open = Some(OpenListing {
            listing_id: 9,
            price: 50,
        });
        assert_eq!(
            plan_listing(1, listed, SELLER, 50, open),
            Ok(ListPlan::Replay { listing_id: 9 }),
            "the same list request again changes nothing"
        );
        let error = plan_listing(1, listed, SELLER, 60, open).unwrap_err();
        assert_eq!(error.code, ERROR_ITEM_LISTED);
        assert!(
            error.message.contains("site.market.cancel 9"),
            "{}",
            error.message
        );
        assert_eq!(
            plan_listing(1, listed, BUYER, 50, open).unwrap_err().code,
            ERROR_ITEM_NOT_OWNED,
            "someone else's listed item is not theirs to list"
        );
    }

    #[test]
    fn only_the_seller_cancels_an_open_listing() {
        assert_eq!(
            plan_cancel(3, listing(ListingState::Open, 50), SELLER),
            Ok(CancelPlan::Cancel)
        );
        assert_eq!(
            plan_cancel(3, listing(ListingState::Cancelled, 50), SELLER),
            Ok(CancelPlan::Replay)
        );
        assert_eq!(
            plan_cancel(3, listing(ListingState::Open, 50), BUYER)
                .unwrap_err()
                .code,
            ERROR_LISTING_NOT_YOURS
        );
        assert_eq!(
            plan_cancel(3, listing(ListingState::Sold, 50), SELLER)
                .unwrap_err()
                .code,
            ERROR_LISTING_SOLD
        );
        assert_eq!(
            plan_cancel(3, None, SELLER).unwrap_err().code,
            ERROR_LISTING_NOT_FOUND
        );
    }

    #[test]
    fn a_purchase_needs_an_open_listing_of_someone_else_and_enough_balance() {
        let open = listing(ListingState::Open, 50);
        assert_eq!(
            plan_purchase(3, open, BUYER, 50, None),
            Ok(PurchasePlan::Execute)
        );
        assert_eq!(
            plan_purchase(3, open, BUYER, 49, None).unwrap_err().code,
            ERROR_INSUFFICIENT_BALANCE
        );
        assert_eq!(
            plan_purchase(3, open, SELLER, 1000, None).unwrap_err().code,
            ERROR_BUY_OWN_LISTING
        );
        assert_eq!(
            plan_purchase(3, None, BUYER, 1000, None).unwrap_err().code,
            ERROR_LISTING_NOT_FOUND
        );
        let sold = listing(ListingState::Sold, 50);
        assert_eq!(
            plan_purchase(3, sold, BUYER, 0, Some(BUYER)),
            Ok(PurchasePlan::Replay),
            "a repeated buy by the same buyer changes nothing, whatever the balance now"
        );
        assert_eq!(
            plan_purchase(3, sold, BUYER, 1000, Some(30))
                .unwrap_err()
                .code,
            ERROR_LISTING_SOLD
        );
        assert_eq!(
            plan_purchase(3, listing(ListingState::Cancelled, 50), BUYER, 1000, None)
                .unwrap_err()
                .code,
            ERROR_LISTING_CANCELLED
        );
    }

    #[test]
    fn trade_keys_are_one_per_listing() {
        assert_eq!(trade_idempotency_key(7), "trade/7");
        assert_eq!(listing_event_key(7), "listing/7");
        assert_ne!(trade_idempotency_key(7), trade_idempotency_key(8));
    }

    #[test]
    fn the_market_filter_parses_round_trips_and_matches() {
        let filter = parse_market_filter("q=Iron+sword&game=arena&type=iron_sword").unwrap();
        assert_eq!(filter.search, "Iron sword");
        assert_eq!(filter.game.as_deref(), Some("arena"));
        assert_eq!(filter.item_type.as_deref(), Some("iron_sword"));
        assert_eq!(
            parse_market_filter(&filter.to_query_string()),
            Ok(filter.clone())
        );
        assert_eq!(
            parse_market_filter("game=&type=&q=").unwrap(),
            MarketFilter::default()
        );
        assert_eq!(MarketFilter::default().to_query_string(), "");
        assert_eq!(
            parse_market_filter("sort=price").unwrap_err().code,
            ERROR_INVALID_MARKET_FILTER
        );
        assert!(parse_market_filter("q=%zz").is_err());

        let sword = FilterableListing {
            game_slug: "arena".into(),
            game_title: "Arena".into(),
            type_key: "iron_sword".into(),
            type_name: "Iron Sword".into(),
        };
        assert!(filter.matches(&sword));
        assert!(MarketFilter::default().matches(&sword));
        let by_title = parse_market_filter("q=aren").unwrap();
        assert!(by_title.matches(&sword), "search covers the game title");
        assert!(
            !parse_market_filter("game=block-garden")
                .unwrap()
                .matches(&sword)
        );
        assert!(
            !parse_market_filter("type=ember_potion")
                .unwrap()
                .matches(&sword)
        );
        assert!(!parse_market_filter("q=potion").unwrap().matches(&sword));
    }
}

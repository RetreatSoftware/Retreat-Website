//! Pages of build step 6: the marketplace and the trade history, and the listing card the game page reuses.
//! Pure functions from data to HTML, token-styled classes only. Every page that shows a price or a balance
//! carries the permanent "Test balance" label (`html::render_test_balance_label`) and says prices are in test
//! RET; nothing implies real money (no fiat symbols, no "pay", no cash-out). Forms carry `data-command` and
//! `data-command-args`, and their action comes from the command registry's path helpers.

use crate::commands::{
    CommandError, GAME_OPEN_COMMAND_ID, LOGIN_PAGE_COMMAND_ID, MARKET_BUY_COMMAND_ID,
    MARKET_CANCEL_COMMAND_ID, MARKET_COMMAND_ID, MARKET_FILTER_COMMAND_ID, MARKET_PATH,
    WALLET_COMMAND_ID, buy_listing_path, cancel_listing_path, game_page_path, page_path_of,
};
use crate::config::SiteConfig;
use crate::html::{
    PageViewer, csrf_hidden_field, escape_html, render_page, render_test_balance_label,
};
use crate::inventory_pages::render_attributes;
use crate::ledger_rules::{format_amount, format_delta};
use crate::market::{MarketListing, TradeRow, TradeSide};
use crate::market_rules::{FilterableListing, MarketFilter};
use crate::pages::render_form_error;

/// What the marketplace page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct MarketView {
    pub filter: MarketFilter,
    /// The listings the filter shows, newest first, at most `market_rules::MARKET_PAGE_LIMIT`.
    pub shown: Vec<MarketListing>,
    /// How many open listings the filter matches (more than `shown` when the page limit cut it).
    pub matching: usize,
    /// `(slug, title)` of every game with an open listing, by title: the game select's options.
    pub games: Vec<(String, String)>,
    /// `(type key, name)` of every item type with an open listing, by name: the type select's options.
    pub item_types: Vec<(String, String)>,
    /// The signed-in viewer's account id (their own listings get Cancel instead of Buy) and test balance.
    pub viewer_account: Option<i64>,
    pub viewer_balance: Option<i64>,
}

/// The filter's view of a listing.
pub fn filterable(listing: &MarketListing) -> FilterableListing {
    FilterableListing {
        game_slug: listing.game_slug.clone(),
        game_title: listing.game_title.clone(),
        type_key: listing.type_key.clone(),
        type_name: listing.type_name.clone(),
    }
}

/// The action of a listing card: Buy (signed in, someone else's), Cancel (own), or a sign-in link.
fn render_listing_action(
    config: &SiteConfig,
    viewer: &PageViewer,
    viewer_account: Option<i64>,
    listing: &MarketListing,
) -> String {
    let id = listing.listing_id;
    let price = escape_html(&format_amount(listing.price, &config.currency_name));
    match viewer_account {
        None => format!(
            "<a class=\"button button--primary listing-card__button\" href=\"{login}\" data-command=\"{LOGIN_PAGE_COMMAND_ID}\">Sign in to buy</a>",
            login = page_path_of(LOGIN_PAGE_COMMAND_ID),
        ),
        Some(account) if account == listing.seller => format!(
            "<form class=\"listing-card__form\" method=\"post\" action=\"{action}\" data-command=\"{MARKET_CANCEL_COMMAND_ID}\" data-command-args=\"{id}\">\
             {csrf}<button class=\"button listing-card__button\" type=\"submit\" data-listing-action=\"cancel\">Your listing: cancel</button></form>",
            action = cancel_listing_path(id),
            csrf = csrf_hidden_field(viewer),
        ),
        Some(_) => format!(
            "<form class=\"listing-card__form\" method=\"post\" action=\"{action}\" data-command=\"{MARKET_BUY_COMMAND_ID}\" data-command-args=\"{id}\">\
             {csrf}<button class=\"button button--primary listing-card__button\" type=\"submit\" data-listing-action=\"buy\">Buy for {price}</button></form>",
            action = buy_listing_path(id),
            csrf = csrf_hidden_field(viewer),
        ),
    }
}

/// One listing as a card: item, game, attributes, seller, price and the action. Used by the marketplace and
/// the game page.
pub fn render_listing_card(
    config: &SiteConfig,
    viewer: &PageViewer,
    viewer_account: Option<i64>,
    listing: &MarketListing,
) -> String {
    let game_title = escape_html(&listing.game_title);
    let game = if listing.game_published {
        format!(
            "<a class=\"listing-card__game\" href=\"{path}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">{game_title}</a>",
            path = escape_html(&game_page_path(&listing.game_slug)),
            slug = escape_html(&listing.game_slug),
        )
    } else {
        format!("<span class=\"listing-card__game\">{game_title}</span>")
    };
    format!(
        "<li class=\"item-card listing-card\" data-listing-id=\"{id}\" data-item-id=\"{item_id}\">\
         <p class=\"item-card__name\">{name}</p>{game}{attributes}\
         <p class=\"listing-card__price\" data-listing-price=\"{price_units}\">{price}</p>\
         <p class=\"listing-card__seller\">Listed by {seller}, {listed} UTC</p>{action}</li>",
        id = listing.listing_id,
        item_id = listing.item_id,
        name = escape_html(&listing.type_name),
        attributes = render_attributes(&listing.attributes),
        price_units = listing.price,
        price = escape_html(&format_amount(listing.price, &config.currency_name)),
        seller = escape_html(&listing.seller_name),
        listed = escape_html(&listing.listed_utc),
        action = render_listing_action(config, viewer, viewer_account, listing),
    )
}

/// The line under every marketplace title: prices are test balance.
fn render_test_price_note(config: &SiteConfig) -> String {
    format!(
        "<p class=\"page-lead\">Prices are in test {currency}. A test balance has no value and can never be converted. \
         Buying moves the price from your test balance to the seller's and the item to your inventory, in one step.</p>",
        currency = escape_html(&config.currency_name)
    )
}

fn select_options(options: &[(String, String)], selected: Option<&str>, any: &str) -> String {
    let mut html = format!("<option value=\"\">{any}</option>");
    for (value, label) in options {
        let mark = if selected == Some(value.as_str()) {
            " selected"
        } else {
            ""
        };
        html.push_str(&format!(
            "<option value=\"{}\"{mark}>{}</option>",
            escape_html(value),
            escape_html(label)
        ));
    }
    html
}

/// The marketplace page: the viewer's test balance, search and filters, and the listing grid.
/// `error` is a refused buy or cancel to show above the grid.
pub fn render_market_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    view: &MarketView,
    error: Option<&CommandError>,
) -> String {
    let label = render_test_balance_label();
    let balance = match view.viewer_balance {
        Some(balance) => format!(
            "<p class=\"market-balance\">Your balance {label} \
             <a class=\"market-balance__amount\" href=\"{wallet}\" data-command=\"{WALLET_COMMAND_ID}\" data-market-balance=\"{balance}\">{amount}</a></p>",
            wallet = page_path_of(WALLET_COMMAND_ID),
            amount = escape_html(&format_amount(balance, &config.currency_name)),
        ),
        None => String::new(),
    };
    let filter = &view.filter;
    let results = if view.shown.is_empty() {
        "<p class=\"page-lead\" data-market-empty>No open listings match. Clear the search or pick another game.</p>"
            .to_string()
    } else {
        let cards: String = view
            .shown
            .iter()
            .map(|listing| render_listing_card(config, viewer, view.viewer_account, listing))
            .collect();
        format!("<ul class=\"item-grid\">{cards}</ul>")
    };
    let note = if view.matching > view.shown.len() {
        format!(
            "<p class=\"ledger-note\">Showing the newest {} of {} listings; narrow the search to see the rest.</p>",
            view.shown.len(),
            view.matching
        )
    } else {
        String::new()
    };
    let count = view.matching;
    let body = format!(
        "<div class=\"wallet-heading\"><h1 class=\"page-title\">Marketplace</h1>{label}</div>\n{lead}\n{balance}\
         {error}<form class=\"catalog-controls\" method=\"get\" action=\"{MARKET_PATH}\" data-command=\"{MARKET_FILTER_COMMAND_ID}\" role=\"search\">\
         <label class=\"catalog-controls__label\" for=\"market-search\">Search</label>\
         <input class=\"form__input catalog-controls__search\" id=\"market-search\" name=\"q\" type=\"search\" value=\"{search}\" placeholder=\"Search items\">\
         <label class=\"catalog-controls__label\" for=\"market-game\">Game</label>\
         <select class=\"form__input\" id=\"market-game\" name=\"game\">{games}</select>\
         <label class=\"catalog-controls__label\" for=\"market-type\">Item</label>\
         <select class=\"form__input\" id=\"market-type\" name=\"type\">{types}</select>\
         <button class=\"button button--primary\" type=\"submit\">Apply</button>\
         <a class=\"tag-filter\" href=\"{MARKET_PATH}\" data-command=\"{MARKET_COMMAND_ID}\">Clear</a></form>\n\
         <p class=\"catalog-count\" data-market-count=\"{count}\">{count} {listings}</p>\n{results}{note}",
        lead = render_test_price_note(config),
        error = error.map(render_form_error).unwrap_or_default(),
        search = escape_html(&filter.search),
        games = select_options(&view.games, filter.game.as_deref(), "All games"),
        types = select_options(&view.item_types, filter.item_type.as_deref(), "All items"),
        listings = if count == 1 { "listing" } else { "listings" },
    );
    render_page(config, viewer, "Marketplace", &body)
}

fn render_trade_row(row: &TradeRow, currency: &str) -> String {
    let (side, delta, counterparty) = match row.side {
        TradeSide::Bought => ("Bought", -row.price, "from"),
        TradeSide::Sold => ("Sold", row.price, "to"),
    };
    let direction = if delta > 0 { "in" } else { "out" };
    let game_title = escape_html(&row.game_title);
    let game = if row.game_published {
        format!(
            "<a href=\"{path}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">{game_title}</a>",
            path = escape_html(&game_page_path(&row.game_slug)),
            slug = escape_html(&row.game_slug),
        )
    } else {
        game_title
    };
    format!(
        "<tr class=\"ledger-table__row\" data-trade-id=\"{id}\" data-trade-side=\"{side_key}\">\
         <td class=\"ledger-table__cell\">{when}</td>\
         <td class=\"ledger-table__cell\">{side} {item} ({game}) {counterparty} {name}</td>\
         <td class=\"ledger-table__cell ledger-table__cell--tx\">#{tx}</td>\
         <td class=\"ledger-table__cell ledger-table__cell--amount ledger-table__cell--{direction}\">{amount}</td></tr>",
        id = row.trade_id,
        side_key = side.to_lowercase(),
        when = escape_html(&row.created_utc),
        item = escape_html(&row.item_name),
        name = escape_html(&row.counterparty_name),
        tx = row.tx_id,
        amount = escape_html(&format_delta(delta, currency)),
    )
}

/// The trade history page: the signed-in account's purchases and sales, newest first.
pub fn render_trades_page(config: &SiteConfig, viewer: &PageViewer, trades: &[TradeRow]) -> String {
    let label = render_test_balance_label();
    let content = if trades.is_empty() {
        format!(
            "<p class=\"page-lead\" data-trades-empty>No trades yet. Buy on the \
             <a href=\"{MARKET_PATH}\" data-command=\"{MARKET_COMMAND_ID}\">marketplace</a> or list an item from your inventory.</p>"
        )
    } else {
        let rows: String = trades
            .iter()
            .map(|row| render_trade_row(row, &config.currency_name))
            .collect();
        format!(
            "<table class=\"ledger-table\"><thead><tr>\
             <th class=\"ledger-table__head\" scope=\"col\">When (UTC)</th>\
             <th class=\"ledger-table__head\" scope=\"col\">Trade</th>\
             <th class=\"ledger-table__head\" scope=\"col\">Transaction</th>\
             <th class=\"ledger-table__head ledger-table__head--amount\" scope=\"col\">Amount</th>\
             </tr></thead><tbody>{rows}</tbody></table>"
        )
    };
    let body = format!(
        "<div class=\"wallet-heading\"><h1 class=\"page-title\">Trade history</h1>{label}</div>\n\
         <p class=\"page-lead\">Your marketplace purchases and sales. Amounts are test {currency}: a test balance has no value \
         and can never be converted.</p>\n{content}",
        currency = escape_html(&config.currency_name),
    );
    render_page(config, viewer, "Trade history", &body)
}

//! The inventory page (build step 5): the signed-in account's items grouped by game, each with its state
//! (owned or listed), whether its game lets it be traded, and its attributes. A pure function from data to
//! HTML, token-styled classes only. Consumed items are not shown (they are history, not possessions).
//!
//! Build step 6: an owned tradable item has a "List for sale" form (price in whole test RET); a listed item
//! shows its price and a cancel form. The page carries the "Test balance" label because it shows prices.

use crate::commands::{
    CATALOG_COMMAND_ID, CATALOG_PATH, CommandError, GAME_OPEN_COMMAND_ID, MARKET_CANCEL_COMMAND_ID,
    MARKET_LIST_COMMAND_ID, cancel_listing_path, game_page_path, list_item_path,
};
use crate::config::SiteConfig;
use crate::html::{
    PageViewer, csrf_hidden_field, escape_html, render_page, render_test_balance_label,
};
use crate::item_rules::ItemState;
use crate::items::{InventoryGame, InventoryItem, InventoryView};
use crate::ledger_rules::format_amount;
use crate::market_rules::PRICE_MAX;
use crate::pages::render_form_error;

/// An attribute value as text: a string as is, anything else as compact JSON.
pub fn attribute_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// An item's attributes as a definition list (nothing when it has none). The marketplace cards use it too.
pub fn render_attributes(attributes: &serde_json::Value) -> String {
    let Some(object) = attributes.as_object().filter(|object| !object.is_empty()) else {
        return String::new();
    };
    let rows: String = object
        .iter()
        .map(|(name, value)| {
            format!(
                "<div class=\"item-attributes__row\"><dt class=\"item-attributes__name\">{}</dt>\
                 <dd class=\"item-attributes__value\">{}</dd></div>",
                escape_html(name),
                escape_html(&attribute_text(value))
            )
        })
        .collect();
    format!("<dl class=\"item-attributes\">{rows}</dl>")
}

/// The marketplace part of an item card: "List for sale" for an owned tradable item, price and cancel for a
/// listed one, nothing otherwise. The list form's price comes from its `price` field
/// (`site.market.list <item> <price>`).
fn render_market_action(config: &SiteConfig, viewer: &PageViewer, item: &InventoryItem) -> String {
    let id = item.item_id;
    match (item.state, item.listing) {
        (ItemState::Owned, _) if item.tradable => format!(
            "<form class=\"list-form\" method=\"post\" action=\"{action}\" data-command=\"{MARKET_LIST_COMMAND_ID}\" data-command-args=\"{id}\">\
             {csrf}<label class=\"list-form__label\" for=\"price-{id}\">Price in test {currency}</label>\
             <div class=\"list-form__row\"><input class=\"form__input list-form__price\" id=\"price-{id}\" name=\"price\" type=\"number\" min=\"1\" max=\"{PRICE_MAX}\" step=\"1\" required>\
             <button class=\"button button--primary\" type=\"submit\" data-item-action=\"list\">List for sale</button></div></form>",
            action = list_item_path(id),
            csrf = csrf_hidden_field(viewer),
            currency = escape_html(&config.currency_name),
        ),
        (ItemState::Listed, Some(listing)) => format!(
            "<div class=\"list-form\" data-listing-id=\"{listing_id}\">\
             <p class=\"list-form__listed\">Listed for <span class=\"list-form__amount\" data-listing-price=\"{price_units}\">{price}</span></p>\
             <form method=\"post\" action=\"{action}\" data-command=\"{MARKET_CANCEL_COMMAND_ID}\" data-command-args=\"{listing_id}\">\
             {csrf}<button class=\"button\" type=\"submit\" data-item-action=\"cancel\">Cancel listing</button></form></div>",
            listing_id = listing.listing_id,
            price_units = listing.price,
            price = escape_html(&format_amount(listing.price, &config.currency_name)),
            action = cancel_listing_path(listing.listing_id),
            csrf = csrf_hidden_field(viewer),
        ),
        _ => String::new(),
    }
}

fn render_item_card(config: &SiteConfig, viewer: &PageViewer, item: &InventoryItem) -> String {
    let state = item.state;
    let tradable = if item.tradable {
        "<li class=\"item-chip\" data-item-tradable=\"true\">Tradable</li>"
    } else {
        "<li class=\"item-chip\" data-item-tradable=\"false\">Not tradable</li>"
    };
    format!(
        "<li class=\"item-card\" data-item-id=\"{id}\" data-item-state=\"{state_key}\">\
         <p class=\"item-card__name\">{name}</p>\
         <ul class=\"item-chips\" aria-label=\"State\">\
         <li class=\"item-chip item-chip--{state_key}\">{state_label}</li>{tradable}</ul>{attributes}{market}</li>",
        id = item.item_id,
        state_key = state.as_str(),
        state_label = state.label(),
        name = escape_html(&item.type_name),
        attributes = render_attributes(&item.attributes),
        market = render_market_action(config, viewer, item),
    )
}

fn render_game_group(config: &SiteConfig, viewer: &PageViewer, game: &InventoryGame) -> String {
    let title = escape_html(&game.title);
    let heading = if game.published {
        format!(
            "<a class=\"inventory-game__link\" href=\"{path}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">{title}</a>",
            path = escape_html(&game_page_path(&game.slug)),
            slug = escape_html(&game.slug),
        )
    } else {
        title
    };
    let count = game.items.len();
    let cards: String = game
        .items
        .iter()
        .map(|item| render_item_card(config, viewer, item))
        .collect();
    format!(
        "<section class=\"inventory-game\" data-inventory-game=\"{slug}\">\
         <h2 class=\"section-title inventory-game__title\">{heading}\
         <span class=\"inventory-game__count\">{count} {items}</span></h2>\
         <ul class=\"item-grid\">{cards}</ul></section>",
        slug = escape_html(&game.slug),
        items = if count == 1 { "item" } else { "items" },
    )
}

/// The inventory page of the signed-in account. `error` is a refused list or cancel to show above the items.
pub fn render_inventory_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    view: &InventoryView,
    error: Option<&CommandError>,
) -> String {
    let content = if view.games.is_empty() {
        format!(
            "<p class=\"page-lead\" data-inventory-empty>No items yet. Items you get while playing appear here. \
             <a href=\"{CATALOG_PATH}\" data-command=\"{CATALOG_COMMAND_ID}\">Find a game</a>.</p>"
        )
    } else {
        view.games
            .iter()
            .map(|game| render_game_group(config, viewer, game))
            .collect()
    };
    let body = format!(
        "<div class=\"wallet-heading\"><h1 class=\"page-title\">Inventory</h1>{label}</div>\n\
         <p class=\"page-lead\">Items you got in games, grouped by game. The platform keeps the record of who owns \
         each item; an item works in its own game. List a tradable item for sale at a price in test {currency}; \
         while listed it cannot be used in its game.</p>\n{error}{content}",
        label = render_test_balance_label(),
        currency = escape_html(&config.currency_name),
        error = error.map(render_form_error).unwrap_or_default(),
    );
    render_page(config, viewer, "Inventory", &body)
}

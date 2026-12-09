//! Pages of build step 3: the catalog, a game's page and the Play page. Pure functions from data to HTML,
//! token-styled classes only. Links and forms carry `data-command` (and `data-command-args` when the
//! command takes arguments), and their href or action comes from the command registry's paths.
//!
//! The game page shows the game's tradable item types (build step 5) and its open listings (build step 6)
//! when it has any. Left out on purpose (build step 7, no placeholder): rankings.

use crate::catalog_rules::{CatalogEntry, CatalogFilter, CatalogSort};
use crate::commands::{
    CATALOG_COMMAND_ID, CATALOG_FILTER_COMMAND_ID, CATALOG_PATH, GAME_OPEN_COMMAND_ID,
    GAME_PLAY_COMMAND_ID, LOGIN_PAGE_COMMAND_ID, MARKET_FILTER_COMMAND_ID, MARKET_PATH,
    game_page_path, game_play_path, page_path_of,
};
use crate::config::SiteConfig;
use crate::game_rules::MediaKind;
use crate::games::PublishedGame;
use crate::html::{
    PageViewer, csrf_hidden_field, escape_html, render_page, render_test_balance_label,
};
use crate::items::TradableItemType;
use crate::market::MarketListing;
use crate::market_pages::render_listing_card;
use crate::market_rules::MarketFilter;
use crate::play_tokens::PLAY_TOKEN_LIFETIME_SECS;

/// What the catalog page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogView {
    pub filter: CatalogFilter,
    /// The games the filter shows, in its order.
    pub shown: Vec<CatalogEntry>,
    /// Every tag of every published game (the tag list does not shrink with the filter).
    pub tags: Vec<String>,
}

/// A link that dispatches `site.catalog.filter` with `filter`.
fn catalog_link(filter: &CatalogFilter, class: &str, text: &str, current: bool) -> String {
    let query = filter.to_query_string();
    let href = if query.is_empty() {
        CATALOG_PATH.to_string()
    } else {
        format!("{CATALOG_PATH}?{query}")
    };
    let (command, args) = if query.is_empty() {
        (CATALOG_COMMAND_ID, String::new())
    } else {
        (
            CATALOG_FILTER_COMMAND_ID,
            format!(" data-command-args=\"{}\"", escape_html(&query)),
        )
    };
    let current = if current {
        " aria-current=\"page\""
    } else {
        ""
    };
    format!(
        "<a class=\"{class}\" href=\"{}\" data-command=\"{command}\"{args}{current}>{}</a>",
        escape_html(&href),
        escape_html(text)
    )
}

/// Tags of a game as small chips (not links).
fn render_tag_chips(tags: &[String]) -> String {
    if tags.is_empty() {
        return String::new();
    }
    let chips: String = tags
        .iter()
        .map(|tag| format!("<li class=\"tag\">{}</li>", escape_html(tag)))
        .collect();
    format!("<ul class=\"tag-list\" aria-label=\"Tags\">{chips}</ul>")
}

/// The first paragraph of a description: the catalog card's text.
fn first_paragraph(description: &str) -> &str {
    description.split("\n\n").next().unwrap_or("").trim()
}

fn render_game_card(entry: &CatalogEntry) -> String {
    let path = game_page_path(&entry.slug);
    let picture = match &entry.thumbnail {
        Some((url, alt)) => format!(
            "<img class=\"game-card__image\" src=\"{}\" alt=\"{}\">",
            escape_html(url),
            escape_html(alt)
        ),
        None => {
            "<div class=\"game-card__image game-card__image--empty\" aria-hidden=\"true\"></div>"
                .to_string()
        }
    };
    format!(
        "<li class=\"game-card\" data-game-slug=\"{slug}\">\
         <a class=\"game-card__link\" href=\"{path}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">\
         {picture}<span class=\"game-card__title\">{title}</span></a>\
         <p class=\"game-card__text\">{text}</p>{tags}</li>",
        slug = escape_html(&entry.slug),
        path = escape_html(&path),
        title = escape_html(&entry.title),
        text = escape_html(first_paragraph(&entry.description)),
        tags = render_tag_chips(&entry.tags),
    )
}

/// The catalog page: search and sort form, tag list, the game grid (or a "nothing matches" note).
pub fn render_catalog_page(config: &SiteConfig, viewer: &PageViewer, view: &CatalogView) -> String {
    let filter = &view.filter;
    let sort_options: String = CatalogSort::ALL
        .into_iter()
        .map(|sort| {
            let selected = if sort == filter.sort { " selected" } else { "" };
            format!(
                "<option value=\"{}\"{selected}>{}</option>",
                sort.as_str(),
                sort.label()
            )
        })
        .collect();
    let tag_field = match &filter.tag {
        Some(tag) => format!(
            "<input type=\"hidden\" name=\"tag\" value=\"{}\">",
            escape_html(tag)
        ),
        None => String::new(),
    };
    let mut tag_links = vec![catalog_link(
        &CatalogFilter {
            tag: None,
            ..filter.clone()
        },
        "tag-filter",
        "All",
        filter.tag.is_none(),
    )];
    for tag in &view.tags {
        tag_links.push(catalog_link(
            &CatalogFilter {
                tag: Some(tag.clone()),
                ..filter.clone()
            },
            "tag-filter",
            tag,
            filter.tag.as_deref() == Some(tag.as_str()),
        ));
    }
    let results = if view.shown.is_empty() {
        "<p class=\"page-lead\" data-catalog-empty>No games match. Clear the search or pick another tag.</p>"
            .to_string()
    } else {
        let cards: String = view.shown.iter().map(render_game_card).collect();
        format!("<ul class=\"game-grid\">{cards}</ul>")
    };
    let count = view.shown.len();
    let body = format!(
        "<h1 class=\"page-title\">Games</h1>\n\
         <form class=\"catalog-controls\" method=\"get\" action=\"{CATALOG_PATH}\" data-command=\"{CATALOG_FILTER_COMMAND_ID}\" role=\"search\">\
         <label class=\"catalog-controls__label\" for=\"catalog-search\">Search</label>\
         <input class=\"form__input catalog-controls__search\" id=\"catalog-search\" name=\"q\" type=\"search\" value=\"{search}\" placeholder=\"Search games\">\
         <label class=\"catalog-controls__label\" for=\"catalog-sort\">Sort</label>\
         <select class=\"form__input catalog-controls__sort\" id=\"catalog-sort\" name=\"sort\">{sort_options}</select>\
         {tag_field}<button class=\"button button--primary\" type=\"submit\">Apply</button></form>\n\
         <nav class=\"tag-filters\" aria-label=\"Tags\">{tag_links}</nav>\n\
         <p class=\"catalog-count\" data-catalog-count=\"{count}\">{count} {games}</p>\n{results}",
        search = escape_html(&filter.search),
        tag_links = tag_links.join(""),
        games = if count == 1 { "game" } else { "games" },
    );
    render_page(config, viewer, "Games", &body)
}

fn render_media(game: &PublishedGame) -> String {
    if game.media.is_empty() {
        return String::new();
    }
    let items: String = game
        .media
        .iter()
        .map(|media| {
            let url = escape_html(&media.url);
            let alt = escape_html(&media.alt_text);
            match MediaKind::parse(&media.kind) {
                Some(MediaKind::Video) => format!(
                    "<li class=\"game-media__item\"><video class=\"game-media__video\" src=\"{url}\" controls preload=\"metadata\" aria-label=\"{alt}\"></video></li>"
                ),
                _ => format!(
                    "<li class=\"game-media__item\"><img class=\"game-media__image\" src=\"{url}\" alt=\"{alt}\"></li>"
                ),
            }
        })
        .collect();
    format!("<ul class=\"game-media\" aria-label=\"Screenshots and videos\">{items}</ul>")
}

fn render_description(description: &str) -> String {
    description
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .map(|paragraph| {
            format!(
                "<p class=\"game-description__text\">{}</p>",
                escape_html(paragraph)
            )
        })
        .collect()
}

/// The Play area of a game page: a Play button (a CSRF form) when signed in, a sign-in link otherwise.
fn render_play_panel(viewer: &PageViewer, game: &PublishedGame) -> String {
    let slug = escape_html(&game.slug);
    let action = match &viewer.account {
        Some(_) => format!(
            "<form class=\"play-panel__form\" method=\"post\" action=\"{action}\" data-command=\"{GAME_PLAY_COMMAND_ID}\" data-command-args=\"{slug}\">\
             {csrf}<button class=\"button button--primary play-panel__button\" type=\"submit\">Play</button></form>",
            action = escape_html(&game_play_path(&game.slug)),
            csrf = csrf_hidden_field(viewer),
        ),
        None => format!(
            "<a class=\"button button--primary play-panel__button\" href=\"{login}\" data-command=\"{LOGIN_PAGE_COMMAND_ID}\">Sign in to play</a>",
            login = page_path_of(LOGIN_PAGE_COMMAND_ID),
        ),
    };
    format!(
        "<aside class=\"play-panel\" aria-label=\"Play\">\
         <p class=\"play-panel__title\">Play in your browser</p>\
         <p class=\"play-panel__text\">No download. One account for every game.</p>{action}</aside>"
    )
}

/// The game's tradable item types (spec section 4); nothing when it has none (no empty section).
fn render_item_types(item_types: &[TradableItemType]) -> String {
    if item_types.is_empty() {
        return String::new();
    }
    let entries: String = item_types
        .iter()
        .map(|item_type| {
            format!(
                "<li class=\"item-type-list__entry\" data-item-type=\"{}\">{}</li>",
                escape_html(&item_type.type_key),
                escape_html(&item_type.name)
            )
        })
        .collect();
    format!(
        "<section class=\"game-item-types\" aria-label=\"Tradable items\">         <h2 class=\"section-title\">Tradable items</h2>         <p class=\"game-item-types__text\">Items of this game that players can trade.</p>         <ul class=\"item-type-list\">{entries}</ul></section>"
    )
}

/// What the game page shows of the marketplace: the game's newest open listings
/// (at most `market_rules::GAME_PAGE_LISTING_LIMIT`) and who is looking (own listings get Cancel).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameListings {
    pub listings: Vec<MarketListing>,
    pub viewer_account: Option<i64>,
}

/// The game's open listings (spec section 4); nothing when it has none (no empty section).
fn render_open_listings(
    config: &SiteConfig,
    viewer: &PageViewer,
    game: &PublishedGame,
    listings: &GameListings,
) -> String {
    if listings.listings.is_empty() {
        return String::new();
    }
    let cards: String = listings
        .listings
        .iter()
        .map(|listing| render_listing_card(config, viewer, listings.viewer_account, listing))
        .collect();
    let query = MarketFilter {
        game: Some(game.slug.clone()),
        ..MarketFilter::default()
    }
    .to_query_string();
    format!(
        "<section class=\"game-listings\" aria-label=\"Open listings\">         <h2 class=\"section-title game-listings__title\">Open listings {label}</h2>         <p class=\"game-item-types__text\">Items of this game for sale by players, priced in test {currency}.          <a href=\"{market}\" data-command=\"{MARKET_FILTER_COMMAND_ID}\" data-command-args=\"{args}\">See all in the marketplace</a></p>         <ul class=\"item-grid\">{cards}</ul></section>",
        label = render_test_balance_label(),
        currency = escape_html(&config.currency_name),
        market = escape_html(&format!("{MARKET_PATH}?{query}")),
        args = escape_html(&query),
    )
}

/// A published game's page: title, tags, media, description, tradable item types, open listings and Play.
pub fn render_game_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    game: &PublishedGame,
    item_types: &[TradableItemType],
    listings: &GameListings,
) -> String {
    let body = format!(
        "<p class=\"breadcrumb\"><a href=\"{CATALOG_PATH}\" data-command=\"{CATALOG_COMMAND_ID}\">Games</a></p>\n\
         <h1 class=\"page-title\" data-game-slug=\"{slug}\">{title}</h1>\n{tags}\n\
         <div class=\"game-layout\"><div class=\"game-layout__main\">{media}\
         <section class=\"game-description\" aria-label=\"About\">{description}</section>{item_types}{listings}</div>\
         {play}</div>",
        slug = escape_html(&game.slug),
        title = escape_html(&game.title),
        tags = render_tag_chips(&game.tags),
        media = render_media(game),
        description = render_description(&game.description),
        item_types = render_item_types(item_types),
        listings = render_open_listings(config, viewer, game, listings),
        play = render_play_panel(viewer, game),
    );
    render_page(config, viewer, &game.title, &body)
}

/// The URL that loads a game build with its play token attached as the URL fragment
/// (`#play_token=<token>`): a fragment is never sent to a server and never part of a Referer header.
/// Game build URLs never contain `#` (`game_rules::is_valid_build_url`).
pub fn build_url_with_token(build_url: &str, token: &str) -> String {
    format!("{build_url}#play_token={token}")
}

/// The Play page: the game build in a frame, with the play token attached.
pub fn render_play_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    game: &PublishedGame,
    token: &str,
) -> String {
    let minutes = PLAY_TOKEN_LIFETIME_SECS / 60;
    let body = format!(
        "<p class=\"breadcrumb\"><a href=\"{page}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">{title}</a></p>\n\
         <h1 class=\"page-title\">Playing {title}</h1>\n\
         <iframe class=\"play-frame\" src=\"{src}\" title=\"{title}\" referrerpolicy=\"no-referrer\" allow=\"fullscreen\" allowfullscreen data-play-frame></iframe>\n\
         <p class=\"play-note\">This session's play token works once and only for the next {minutes} minutes. \
         If the game cannot connect, press Play on the game's page again.</p>",
        page = escape_html(&game_page_path(&game.slug)),
        slug = escape_html(&game.slug),
        title = escape_html(&game.title),
        src = escape_html(&build_url_with_token(&game.build_url, token)),
    );
    render_page(config, viewer, &format!("Playing {}", game.title), &body)
}

//! The page shell every server-rendered page uses: document head, the stylesheets (tokens first) and the
//! site header with the one logo slot. Pages add only their body; they never embed the logo or styles.

use crate::accounts::AccountSummary;
use crate::commands::{
    CATALOG_COMMAND_ID, HOME_COMMAND_ID, INVENTORY_COMMAND_ID, LOGIN_PAGE_COMMAND_ID,
    LOGOUT_COMMAND_ID, MARKET_COMMAND_ID, SIGNUP_PAGE_COMMAND_ID, TRADES_COMMAND_ID,
    WALLET_COMMAND_ID, form_path_of, page_path_of,
};
use crate::config::SiteConfig;
use crate::session_tokens::CSRF_FORM_FIELD;

/// Who is looking at a page: the CSRF token every form of the page carries, and the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageViewer {
    pub csrf_token: String,
    pub account: Option<AccountSummary>,
}

impl PageViewer {
    /// A signed-out visitor (tests and pages rendered without a request).
    pub fn signed_out(csrf_token: &str) -> Self {
        Self {
            csrf_token: csrf_token.to_string(),
            account: None,
        }
    }
}

/// The hidden CSRF field every state-changing form must contain (`csrf.rs` checks it).
pub fn csrf_hidden_field(viewer: &PageViewer) -> String {
    format!(
        "<input type=\"hidden\" name=\"{CSRF_FORM_FIELD}\" value=\"{}\">",
        escape_html(&viewer.csrf_token)
    )
}

/// Where the token and layout stylesheets are served (`app::router`).
pub const TOKENS_CSS_PATH: &str = "/assets/tokens.css";
pub const SITE_CSS_PATH: &str = "/assets/site.css";
/// Where the Play page's script (`assets/play.js`: loading screen and fullscreen toggle) is served.
pub const PLAY_JS_PATH: &str = "/assets/play.js";

/// Escapes text for HTML element content and double-quoted attribute values.
pub fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// A whole HTML document: `page_title` (plain text, escaped here) and `body_html` (already-safe HTML).
pub fn render_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    page_title: &str,
    body_html: &str,
) -> String {
    let platform = escape_html(&config.platform_name);
    let title = escape_html(page_title);
    let header = render_site_header(config, viewer);
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title} - {platform}</title>\n\
         <link rel=\"stylesheet\" href=\"{TOKENS_CSS_PATH}\">\n\
         <link rel=\"stylesheet\" href=\"{SITE_CSS_PATH}\">\n</head>\n<body>\n{header}\n\
         <main class=\"site-main\">\n{body_html}\n</main>\n</body>\n</html>\n"
    )
}

/// The site header. Its `.site-logo` link is THE logo slot: the wordmark comes from the
/// `--logo-wordmark` token, and the link dispatches `site.home.open` (its href is that command's page).
/// Its navigation lists "Games" for everyone and "Wallet" and "Inventory" when signed in (`render_site_nav`).
/// Its account area shows "Sign in" and "Sign up" when signed out, and the display name with a sign-out
/// button when signed in.
pub fn render_site_header(config: &SiteConfig, viewer: &PageViewer) -> String {
    let platform = escape_html(&config.platform_name);
    let home_path = page_path_of(HOME_COMMAND_ID);
    let nav = render_site_nav(viewer);
    let account_area = render_header_account_area(viewer);
    format!(
        "<header class=\"site-header\"><div class=\"site-header__inner\">\
         <a class=\"site-logo\" href=\"{home_path}\" data-command=\"{HOME_COMMAND_ID}\" aria-label=\"{platform} home\"></a>\
         {nav}{account_area}</div></header>"
    )
}

/// The header's links: `(command id, text)` pairs from the registry; the wallet, the inventory and the
/// trade history only when signed in (they need an account). The list is the one source; the nav re-flows
/// with it.
pub fn site_nav_links(viewer: &PageViewer) -> Vec<(&'static str, &'static str)> {
    let mut links = vec![(CATALOG_COMMAND_ID, "Games"), (MARKET_COMMAND_ID, "Market")];
    if viewer.account.is_some() {
        links.push((WALLET_COMMAND_ID, "Wallet"));
        links.push((INVENTORY_COMMAND_ID, "Inventory"));
        links.push((TRADES_COMMAND_ID, "Trades"));
    }
    links
}

/// The permanent test-balance label (spec sections 4a and 7): on every page that shows a balance or a price.
pub fn render_test_balance_label() -> &'static str {
    "<span class=\"test-balance-label\" data-test-balance-label>Test balance</span>"
}

fn render_site_nav(viewer: &PageViewer) -> String {
    let links: String = site_nav_links(viewer)
        .into_iter()
        .map(|(command, text)| {
            format!(
                "<a class=\"site-nav__link\" href=\"{path}\" data-command=\"{command}\">{text}</a>",
                path = page_path_of(command)
            )
        })
        .collect();
    format!("<nav class=\"site-nav\" aria-label=\"Site\">{links}</nav>")
}

fn render_header_account_area(viewer: &PageViewer) -> String {
    match &viewer.account {
        None => {
            let login_path = page_path_of(LOGIN_PAGE_COMMAND_ID);
            let signup_path = page_path_of(SIGNUP_PAGE_COMMAND_ID);
            format!(
                "<nav class=\"site-account\" aria-label=\"Account\">\
                 <a class=\"site-account__link\" href=\"{login_path}\" data-command=\"{LOGIN_PAGE_COMMAND_ID}\">Sign in</a>\
                 <a class=\"button button--primary\" href=\"{signup_path}\" data-command=\"{SIGNUP_PAGE_COMMAND_ID}\">Sign up</a>\
                 </nav>"
            )
        }
        Some(account) => {
            let logout_path = form_path_of(LOGOUT_COMMAND_ID);
            let csrf = csrf_hidden_field(viewer);
            format!(
                "<nav class=\"site-account\" aria-label=\"Account\">\
                 <span class=\"site-account__name\" data-account-display-name>{}</span>\
                 <form class=\"site-account__form\" method=\"post\" action=\"{logout_path}\" data-command=\"{LOGOUT_COMMAND_ID}\">\
                 {csrf}<button class=\"button\" type=\"submit\">Sign out</button></form>\
                 </nav>",
                escape_html(&account.display_name)
            )
        }
    }
}

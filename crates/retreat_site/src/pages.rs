//! Page bodies. Each page is a pure function from data to HTML and uses only token-styled classes
//! (no inline styles, no raw colors or sizes).

use crate::commands::{
    CATALOG_COMMAND_ID, CommandError, LOGIN_COMMAND_ID, LOGIN_PAGE_COMMAND_ID, SIGNUP_COMMAND_ID,
    SIGNUP_PAGE_COMMAND_ID, form_path_of, page_path_of,
};
use crate::config::SiteConfig;
use crate::html::{PageViewer, csrf_hidden_field, escape_html, render_page};

/// The home page: a welcome and the way into the catalog (`site.catalog.open`). It needs no database, so
/// it renders even when PostgreSQL is down.
pub fn render_home_page(config: &SiteConfig, viewer: &PageViewer) -> String {
    let platform = escape_html(&config.platform_name);
    let catalog_path = page_path_of(CATALOG_COMMAND_ID);
    let lead = match &viewer.account {
        Some(account) => format!(
            "Signed in as {}. One account for every game.",
            escape_html(&account.display_name)
        ),
        None => "Play games in your browser, with one account for every game.".to_string(),
    };
    let body = format!(
        "<h1 class=\"page-title\">Welcome to {platform}</h1>\n\
         <p class=\"page-lead\">{lead}</p>\n\
         <a class=\"button button--primary home-browse\" href=\"{catalog_path}\" data-command=\"{CATALOG_COMMAND_ID}\">Browse games</a>"
    );
    render_page(config, viewer, "Home", &body)
}

/// The page for a path no route serves.
pub fn render_not_found_page(config: &SiteConfig, viewer: &PageViewer, path: &str) -> String {
    let body = format!(
        "<h1 class=\"page-title\">Page not found</h1>\n<p class=\"page-lead\">Nothing is served at {}.</p>",
        escape_html(path)
    );
    render_page(config, viewer, "Not found", &body)
}

/// A page that could not be built because a service it needs failed (e.g. the database).
pub fn render_error_page(config: &SiteConfig, viewer: &PageViewer, error: &CommandError) -> String {
    let body = format!(
        "<h1 class=\"page-title\">Something failed</h1>\n{}",
        render_form_error(error)
    );
    render_page(config, viewer, "Error", &body)
}

/// What the sign-up form shows again after a refusal (never the password).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignUpFormState {
    pub email: String,
    pub display_name: String,
    pub error: Option<CommandError>,
}

/// What the sign-in form shows again after a refusal (never the password).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogInFormState {
    pub email: String,
    pub error: Option<CommandError>,
}

/// The sign-up page: display name, email, password. Posts to the `site.account.signup` form path.
pub fn render_signup_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    state: &SignUpFormState,
) -> String {
    let action = form_path_of(SIGNUP_COMMAND_ID);
    let login_path = page_path_of(LOGIN_PAGE_COMMAND_ID);
    let error = state
        .error
        .as_ref()
        .map(render_form_error)
        .unwrap_or_default();
    let csrf = csrf_hidden_field(viewer);
    let body = format!(
        "<section class=\"form-card\">\n<h1 class=\"page-title\">Create your account</h1>\n\
         <p class=\"page-lead\">One account for every game on {platform}.</p>\n{error}\
         <form class=\"form\" method=\"post\" action=\"{action}\" data-command=\"{SIGNUP_COMMAND_ID}\">\n{csrf}\n\
         <label class=\"form__label\" for=\"display_name\">Display name</label>\n\
         <input class=\"form__input\" id=\"display_name\" name=\"display_name\" type=\"text\" autocomplete=\"nickname\" required value=\"{display_name}\">\n\
         <label class=\"form__label\" for=\"email\">Email</label>\n\
         <input class=\"form__input\" id=\"email\" name=\"email\" type=\"email\" autocomplete=\"email\" required value=\"{email}\">\n\
         <label class=\"form__label\" for=\"password\">Password</label>\n\
         <input class=\"form__input\" id=\"password\" name=\"password\" type=\"password\" autocomplete=\"new-password\" required>\n\
         <p class=\"form__hint\">At least 10 characters.</p>\n\
         <button class=\"button button--primary form__submit\" type=\"submit\">Sign up</button>\n</form>\n\
         <p class=\"form__switch\">Already have an account? <a href=\"{login_path}\" data-command=\"{LOGIN_PAGE_COMMAND_ID}\">Sign in</a></p>\n\
         </section>",
        platform = escape_html(&config.platform_name),
        display_name = escape_html(&state.display_name),
        email = escape_html(&state.email),
    );
    render_page(config, viewer, "Sign up", &body)
}

/// The sign-in page: email, password. Posts to the `site.account.login` form path.
pub fn render_login_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    state: &LogInFormState,
) -> String {
    let action = form_path_of(LOGIN_COMMAND_ID);
    let signup_path = page_path_of(SIGNUP_PAGE_COMMAND_ID);
    let error = state
        .error
        .as_ref()
        .map(render_form_error)
        .unwrap_or_default();
    let csrf = csrf_hidden_field(viewer);
    let body = format!(
        "<section class=\"form-card\">\n<h1 class=\"page-title\">Sign in</h1>\n\
         <p class=\"page-lead\">Welcome back to {platform}.</p>\n{error}\
         <form class=\"form\" method=\"post\" action=\"{action}\" data-command=\"{LOGIN_COMMAND_ID}\">\n{csrf}\n\
         <label class=\"form__label\" for=\"email\">Email</label>\n\
         <input class=\"form__input\" id=\"email\" name=\"email\" type=\"email\" autocomplete=\"email\" required value=\"{email}\">\n\
         <label class=\"form__label\" for=\"password\">Password</label>\n\
         <input class=\"form__input\" id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required>\n\
         <button class=\"button button--primary form__submit\" type=\"submit\">Sign in</button>\n</form>\n\
         <p class=\"form__switch\">No account yet? <a href=\"{signup_path}\" data-command=\"{SIGNUP_PAGE_COMMAND_ID}\">Sign up</a></p>\n\
         </section>",
        platform = escape_html(&config.platform_name),
        email = escape_html(&state.email),
    );
    render_page(config, viewer, "Sign in", &body)
}

/// A refusal as shown on a page: the stable code and the message (what was wrong, what to do).
pub fn render_form_error(error: &CommandError) -> String {
    format!(
        "<div class=\"form-error\" role=\"alert\" data-error-code=\"{code}\">\
         <span class=\"form-error__code\">{code}</span>\
         <p class=\"form-error__message\">{message}</p></div>\n",
        code = escape_html(error.code),
        message = escape_html(&error.message),
    )
}

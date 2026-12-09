//! THE command registry of the website (root CLAUDE.md "Everything is a command"; ids from
//! WEBSITE_SPEC.md section 4). Every user-visible behavior has an id here; the UI links, the HTTP
//! endpoint `POST /api/v1/commands` and `.cmds` scripts all dispatch by these ids.
//!
//! This module is pure: it parses a command line and says what the command does. `app::execute_command`
//! performs it. Commands of later build steps are registered now as `NotImplemented` so scripts and
//! agents get a clear error naming the step that brings them.

use serde::Serialize;

/// The build step this repository is at (WEBSITE_SPEC.md section 12). Raised by the step that implements more.
pub const CURRENT_BUILD_STEP: u8 = 2;

/// The id of the home page command; the header logo dispatches it.
pub const HOME_COMMAND_ID: &str = "site.home.open";
/// Account command ids (build step 2); the header and the account forms dispatch them.
pub const SIGNUP_PAGE_COMMAND_ID: &str = "site.signup_page.open";
pub const LOGIN_PAGE_COMMAND_ID: &str = "site.login_page.open";
pub const SIGNUP_COMMAND_ID: &str = "site.account.signup";
pub const LOGIN_COMMAND_ID: &str = "site.account.login";
pub const LOGOUT_COMMAND_ID: &str = "site.account.logout";
pub const WHOAMI_COMMAND_ID: &str = "site.account.whoami";

/// Where the account pages live. `GET` shows the form, `POST` submits it (the same path), so a form's
/// `action` and its command's page are one value.
pub const SIGNUP_PATH: &str = "/signup";
pub const LOGIN_PATH: &str = "/login";
/// `POST` only: the sign-out form of the header.
pub const LOGOUT_PATH: &str = "/logout";

/// What a command does when executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    /// Opens a server-rendered page at this path.
    OpenPage { path: &'static str },
    /// Reports the service and database health (same data as `GET /health`).
    CheckHealth,
    /// Creates an account and signs it in (`accounts::sign_up`); its HTML form posts to `form_path`.
    SignUp { form_path: &'static str },
    /// Signs in (`accounts::log_in`); its HTML form posts to `form_path`.
    LogIn { form_path: &'static str },
    /// Signs out (`accounts::log_out`); its HTML form posts to `form_path`.
    LogOut { form_path: &'static str },
    /// Reports the signed-in account, or fails with `not_signed_in`.
    WhoAmI,
    /// Registered for a later build step; executing it fails with `not_implemented`.
    NotImplemented { build_step: u8 },
}

impl CommandAction {
    /// True for commands that change state. They need the CSRF token (`csrf.rs`): the `x-retreat-csrf`
    /// header through the command API, the `csrf_token` field in a form.
    pub fn changes_state(self) -> bool {
        match self {
            CommandAction::SignUp { .. }
            | CommandAction::LogIn { .. }
            | CommandAction::LogOut { .. } => true,
            CommandAction::OpenPage { .. }
            | CommandAction::CheckHealth
            | CommandAction::WhoAmI
            | CommandAction::NotImplemented { .. } => false,
        }
    }
}

/// One registered command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteCommand {
    /// Stable id, e.g. `site.catalog.open`.
    pub id: &'static str,
    /// Names of the positional arguments, in order (e.g. `["slug"]`).
    pub arguments: &'static [&'static str],
    /// One line saying what the command does.
    pub summary: &'static str,
    pub action: CommandAction,
}

/// Every command of the site, in the order of WEBSITE_SPEC.md section 4.
pub const SITE_COMMANDS: &[SiteCommand] = &[
    SiteCommand {
        id: HOME_COMMAND_ID,
        arguments: &[],
        summary: "Open the home page",
        action: CommandAction::OpenPage { path: "/" },
    },
    SiteCommand {
        id: "site.health.check",
        arguments: &[],
        summary: "Report service and database health",
        action: CommandAction::CheckHealth,
    },
    SiteCommand {
        id: "site.catalog.open",
        arguments: &[],
        summary: "Open the catalog of published games",
        action: CommandAction::NotImplemented { build_step: 3 },
    },
    SiteCommand {
        id: "site.game.open",
        arguments: &["slug"],
        summary: "Open a game's page",
        action: CommandAction::NotImplemented { build_step: 3 },
    },
    SiteCommand {
        id: "site.game.play",
        arguments: &["slug"],
        summary: "Play a game in the browser",
        action: CommandAction::NotImplemented { build_step: 3 },
    },
    SiteCommand {
        id: SIGNUP_PAGE_COMMAND_ID,
        arguments: &[],
        summary: "Open the sign-up page",
        action: CommandAction::OpenPage { path: SIGNUP_PATH },
    },
    SiteCommand {
        id: LOGIN_PAGE_COMMAND_ID,
        arguments: &[],
        summary: "Open the sign-in page",
        action: CommandAction::OpenPage { path: LOGIN_PATH },
    },
    // Command arguments are split on whitespace, so a display name given here has no spaces; the
    // sign-up form accepts spaces.
    SiteCommand {
        id: SIGNUP_COMMAND_ID,
        arguments: &["email", "display_name", "password"],
        summary: "Create an account and sign in (then opens the home page)",
        action: CommandAction::SignUp {
            form_path: SIGNUP_PATH,
        },
    },
    SiteCommand {
        id: LOGIN_COMMAND_ID,
        arguments: &["email", "password"],
        summary: "Sign in with email and password (then opens the home page)",
        action: CommandAction::LogIn {
            form_path: LOGIN_PATH,
        },
    },
    SiteCommand {
        id: LOGOUT_COMMAND_ID,
        arguments: &[],
        summary: "Sign out (then opens the home page)",
        action: CommandAction::LogOut {
            form_path: LOGOUT_PATH,
        },
    },
    SiteCommand {
        id: WHOAMI_COMMAND_ID,
        arguments: &[],
        summary: "Report the signed-in account",
        action: CommandAction::WhoAmI,
    },
    SiteCommand {
        id: "site.wallet.open",
        arguments: &[],
        summary: "Open the wallet (test balance)",
        action: CommandAction::NotImplemented { build_step: 4 },
    },
    SiteCommand {
        id: "site.wallet.faucet",
        arguments: &[],
        summary: "Claim the test faucet",
        action: CommandAction::NotImplemented { build_step: 4 },
    },
    SiteCommand {
        id: "site.inventory.open",
        arguments: &[],
        summary: "Open the inventory",
        action: CommandAction::NotImplemented { build_step: 5 },
    },
    SiteCommand {
        id: "site.market.open",
        arguments: &[],
        summary: "Open the marketplace",
        action: CommandAction::NotImplemented { build_step: 6 },
    },
    SiteCommand {
        id: "site.market.buy",
        arguments: &["listing"],
        summary: "Buy a marketplace listing",
        action: CommandAction::NotImplemented { build_step: 6 },
    },
    SiteCommand {
        id: "site.trades.open",
        arguments: &[],
        summary: "Open the trade history",
        action: CommandAction::NotImplemented { build_step: 6 },
    },
];

/// A parsed command line: a registered command and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandCall {
    pub command: SiteCommand,
    pub arguments: Vec<String>,
}

/// Why a command could not run. `code` is stable (scripts match it with `expect_error <code>`);
/// `message` says what went wrong and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
}

pub const ERROR_EMPTY_LINE: &str = "empty_line";
pub const ERROR_UNKNOWN_COMMAND: &str = "unknown_command";
pub const ERROR_WRONG_ARGUMENTS: &str = "wrong_arguments";
pub const ERROR_NOT_IMPLEMENTED: &str = "not_implemented";
pub const ERROR_HEALTH_FAILED: &str = "health_failed";

/// Finds a registered command by id.
pub fn find_command(id: &str) -> Option<&'static SiteCommand> {
    SITE_COMMANDS.iter().find(|command| command.id == id)
}

/// The page path of an `OpenPage` command. Panics if `id` is not an `OpenPage` command: that is a bug
/// in the caller's constant, not a runtime condition.
pub fn page_path_of(id: &str) -> &'static str {
    match find_command(id).map(|command| command.action) {
        Some(CommandAction::OpenPage { path }) => path,
        other => {
            panic!("page_path_of({id}): not an OpenPage command in SITE_COMMANDS (found {other:?})")
        }
    }
}

/// The form path of a `SignUp`, `LogIn` or `LogOut` command. Panics on any other id: a bug in the
/// caller's constant, not a runtime condition.
pub fn form_path_of(id: &str) -> &'static str {
    match find_command(id).map(|command| command.action) {
        Some(
            CommandAction::SignUp { form_path }
            | CommandAction::LogIn { form_path }
            | CommandAction::LogOut { form_path },
        ) => form_path,
        other => {
            panic!("form_path_of({id}): not a form command in SITE_COMMANDS (found {other:?})")
        }
    }
}

/// Parses `<id> [arguments...]` (whitespace-separated) and checks the id and the argument count.
pub fn parse_command_line(line: &str) -> Result<CommandCall, CommandError> {
    let mut words = line.split_whitespace();
    let Some(id) = words.next() else {
        return Err(CommandError {
            code: ERROR_EMPTY_LINE,
            message: "the command line is empty; send a command id such as `site.home.open`"
                .to_string(),
        });
    };
    let Some(command) = find_command(id) else {
        let known: Vec<&str> = SITE_COMMANDS.iter().map(|command| command.id).collect();
        return Err(CommandError {
            code: ERROR_UNKNOWN_COMMAND,
            message: format!(
                "unknown command `{id}`; known commands: {}",
                known.join(", ")
            ),
        });
    };
    let arguments: Vec<String> = words.map(str::to_string).collect();
    if arguments.len() != command.arguments.len() {
        return Err(CommandError {
            code: ERROR_WRONG_ARGUMENTS,
            message: format!(
                "`{id}` takes {} argument(s) ({}), got {}: usage `{}`",
                command.arguments.len(),
                command.arguments.join(", "),
                arguments.len(),
                usage_of(command)
            ),
        });
    }
    Ok(CommandCall {
        command: *command,
        arguments,
    })
}

/// `site.game.open <slug>`: the id followed by its argument names.
pub fn usage_of(command: &SiteCommand) -> String {
    let mut usage = command.id.to_string();
    for argument in command.arguments {
        usage.push_str(&format!(" <{argument}>"));
    }
    usage
}

/// The error for a command registered for a later build step.
pub fn not_implemented_error(command: &SiteCommand, build_step: u8) -> CommandError {
    CommandError {
        code: ERROR_NOT_IMPLEMENTED,
        message: format!(
            "`{}` is not implemented in build step {CURRENT_BUILD_STEP}; it arrives in build step {build_step} \
             (WEBSITE_SPEC.md section 12)",
            command.id
        ),
    }
}

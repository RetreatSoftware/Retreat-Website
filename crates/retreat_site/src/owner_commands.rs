//! The owner's commands (decision D6: only the owner registers games and manages their server keys; build
//! step 4 adds the ledger integrity check). They
//! are in the one registry (`commands.rs`, `CommandAction::is_owner_only`) but never reachable over HTTP:
//! they run from the `retreat_site owner <command line>` CLI against `RETREAT_DATABASE_URL`, and from
//! `.cmds` scripts, which run on the owner's machine against a throwaway database.

use crate::app::{AppState, CommandOutcome};
use crate::commands::{CommandAction, CommandError, parse_command_line};
use crate::game_access::{create_server_key, revoke_server_keys};
use crate::game_rules::ERROR_OPERATOR_ONLY;
use crate::games::{load_games_file, seed_games};
use crate::wallet::run_ledger_check;

/// Runs one owner command line. Any other command is refused: those go through the site
/// (`POST /api/v1/commands`).
pub async fn execute_owner_command(
    state: &AppState,
    line: &str,
) -> Result<CommandOutcome, CommandError> {
    let call = parse_command_line(line)?;
    let pool = &state.pool;
    let arguments = &call.arguments;
    match call.command.action {
        CommandAction::SeedGames => Ok(CommandOutcome::GamesLoaded {
            loaded: seed_games(pool).await?,
        }),
        CommandAction::LoadGames => Ok(CommandOutcome::GamesLoaded {
            loaded: load_games_file(pool, &arguments[0]).await?,
        }),
        CommandAction::CreateServerKey => Ok(CommandOutcome::ServerKeyCreated {
            created: create_server_key(pool, &arguments[0]).await?,
        }),
        CommandAction::RevokeServerKey => Ok(CommandOutcome::ServerKeysRevoked {
            revoked: revoke_server_keys(pool, &arguments[0]).await?,
        }),
        CommandAction::CheckLedger => Ok(CommandOutcome::LedgerChecked {
            report: run_ledger_check(pool).await?,
        }),
        CommandAction::OpenPage { .. }
        | CommandAction::OpenWallet { .. }
        | CommandAction::ClaimFaucet { .. }
        | CommandAction::CheckHealth
        | CommandAction::SignUp { .. }
        | CommandAction::LogIn { .. }
        | CommandAction::LogOut { .. }
        | CommandAction::WhoAmI
        | CommandAction::FilterCatalog
        | CommandAction::OpenGame
        | CommandAction::PlayGame
        | CommandAction::VerifyPlayToken
        | CommandAction::OpenInventory { .. }
        | CommandAction::DeclareItemTypes
        | CommandAction::GrantItem
        | CommandAction::ConsumeItem
        | CommandAction::ListPlayerItems
        | CommandAction::FilterMarket
        | CommandAction::ListItem
        | CommandAction::CancelListing
        | CommandAction::BuyListing
        | CommandAction::OpenTrades { .. }
        | CommandAction::DeclareBoards
        | CommandAction::ReportScore
        | CommandAction::ShowRankings
        | CommandAction::NotImplemented { .. } => Err(CommandError {
            code: ERROR_OPERATOR_ONLY,
            message: format!(
                "`{}` is not an owner command; owner commands are the `site.owner.*` ids. Run site commands \
                 through the site (`POST /api/v1/commands`)",
                call.command.id
            ),
        }),
    }
}

/// The refusal of the command API for an owner command.
pub fn owner_only_error(id: &str) -> CommandError {
    CommandError {
        code: ERROR_OPERATOR_ONLY,
        message: format!(
            "`{id}` is an owner command and cannot run over HTTP; run `retreat_site owner {id} ...` on the server \
             (RETREAT_DATABASE_URL set) or put it in a .cmds script"
        ),
    }
}

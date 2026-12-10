//! Rankings against PostgreSQL (build step 7, WEBSITE_SPEC.md sections 3 `score`, 5.2 `POST /game/scores`,
//! 8): the game server declares its boards and reports scores; the game page reads the top N of each board.
//! Pure rules: `ranking_rules`. Schema and the invariants the database enforces: migration
//! `20261209000007_rankings.sql`.
//!
//! Every game call authenticates the game's server key (`game_access::authenticate_server_key`), so a game
//! reports only to its own boards, and only for players whose play token it verified
//! (`game_access::account_of_player`). Scores are not economic: nothing here touches the ledger.
//!
//! Best value: one `score` row per (game, board, period, account). A report first inserts that row
//! (`ON CONFLICT DO NOTHING`, so of two first reports at once one inserts and the other waits); otherwise it
//! locks the row and replaces the value only when `SortOrder::is_better` says the new one is strictly
//! better. Idempotency: the report's `score_report` row is inserted in the same transaction with
//! `ON CONFLICT DO NOTHING`; a retry finds the key taken, rolls its own change back and answers the first
//! result (`replayed: true`), also after the week has changed; the same key for another report is refused
//! (`idempotency_key_reused`).

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::account_rules::{database_error, too_many_attempts_error};
use crate::commands::CommandError;
use crate::game_access::{account_of_player, authenticate_server_key};
use crate::item_rules::{
    idempotency_key_reused_error, validate_idempotency_key, validate_player_id,
};
use crate::ranking_rules::{
    BoardChange, BoardScope, DeclaredBoard, IsoWeek, RANKING_TOP_N, RankedEntry, ScoreRow,
    SortOrder, StoredBoard, board_not_declared_error, check_score_value, invalid_board_request,
    parse_board_scope, parse_sort_order, plan_board_declaration, rank_top,
    validate_board_declaration, validate_board_key,
};
use crate::rate_limit::{GameRateLimits, lock};

/// One board in `POST /api/v1/game/boards`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardEntry {
    pub board_key: String,
    pub name: String,
    /// `higher_is_better` or `lower_is_better`.
    pub order: String,
    /// `all_time` or `weekly`.
    pub scope: String,
    /// Inclusive bounds of a reported value.
    pub min_value: i64,
    pub max_value: i64,
}

/// Body of `POST /api/v1/game/boards`: the boards at this schema version. Boards left out stay as they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclareBoardsRequest {
    pub schema_version: i64,
    pub boards: Vec<BoardEntry>,
}

/// Answer of a board declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardsDeclared {
    pub schema_version: i64,
    pub inserted: u64,
    pub updated: u64,
    pub unchanged: u64,
}

/// Body of `POST /api/v1/game/scores`: "player P reached value V on board B".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportScoreRequest {
    pub player_id: String,
    pub board_key: String,
    pub value: i64,
    pub idempotency_key: String,
}

/// Answer of a report: the player's best value on the board in `period` after it, and whether this report
/// became that best value. `replayed` is true for a retry of an earlier report with the same key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedScore {
    pub board_key: String,
    pub player_id: String,
    pub value: i64,
    /// `all`, or the ISO week in UTC (`2026-W50`) of a weekly board.
    pub period: String,
    pub best_value: i64,
    pub improved: bool,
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

/// The database clock in unix seconds: the one clock that decides a weekly board's period.
async fn database_now_secs(executor: &mut sqlx::PgConnection) -> Result<i64, CommandError> {
    sqlx::query_scalar("SELECT floor(extract(epoch FROM now()))::bigint")
        .fetch_one(executor)
        .await
        .map_err(|error| database_error("reading the clock", error))
}

fn stored_board_of_row(row: &sqlx::postgres::PgRow) -> Result<StoredBoard, CommandError> {
    let order: String = row.get("sort_order");
    let scope: String = row.get("scope");
    Ok(StoredBoard {
        name: row.get("name"),
        order: parse_sort_order(&order)?,
        scope: parse_board_scope(&scope)?,
        min_value: row.get("min_value"),
        max_value: row.get("max_value"),
        schema_version: row.get("schema_version"),
    })
}

/// Declares or updates the calling game's boards (rule: `ranking_rules::plan_board_declaration`). All or
/// nothing; declarations of one game run one at a time (the game row is locked).
pub async fn declare_boards(
    pool: &PgPool,
    server_key: Option<&str>,
    request: &DeclareBoardsRequest,
) -> Result<BoardsDeclared, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    let declared = request
        .boards
        .iter()
        .map(|entry| {
            Ok(DeclaredBoard {
                board_key: entry.board_key.clone(),
                name: entry.name.clone(),
                order: parse_sort_order(&entry.order)?,
                scope: parse_board_scope(&entry.scope)?,
                min_value: entry.min_value,
                max_value: entry.max_value,
            })
        })
        .collect::<Result<Vec<_>, CommandError>>()?;
    let boards = validate_board_declaration(request.schema_version, &declared)?;
    let mut transaction = begin(pool, "the board declaration").await?;
    sqlx::query("SELECT id FROM game WHERE id = $1 FOR UPDATE")
        .bind(game_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("locking the game", error))?;
    let mut answer = BoardsDeclared {
        schema_version: request.schema_version,
        inserted: 0,
        updated: 0,
        unchanged: 0,
    };
    for board in &boards {
        let stored = sqlx::query(
            "SELECT name, sort_order, scope, min_value, max_value, schema_version FROM board \
             WHERE game_id = $1 AND board_key = $2",
        )
        .bind(game_id)
        .bind(&board.board_key)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| database_error("reading the board", error))?
        .map(|row| stored_board_of_row(&row))
        .transpose()?;
        match plan_board_declaration(stored.as_ref(), request.schema_version, board)? {
            BoardChange::Insert => {
                sqlx::query(
                    "INSERT INTO board (game_id, board_key, name, sort_order, scope, min_value, max_value, \
                     schema_version) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(game_id)
                .bind(&board.board_key)
                .bind(&board.name)
                .bind(board.order.as_str())
                .bind(board.scope.as_str())
                .bind(board.min_value)
                .bind(board.max_value)
                .bind(request.schema_version)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("storing the board", error))?;
                answer.inserted += 1;
            }
            BoardChange::Update => {
                sqlx::query(
                    "UPDATE board SET name = $3, min_value = $4, max_value = $5, schema_version = $6, \
                     updated_at = now() WHERE game_id = $1 AND board_key = $2",
                )
                .bind(game_id)
                .bind(&board.board_key)
                .bind(&board.name)
                .bind(board.min_value)
                .bind(board.max_value)
                .bind(request.schema_version)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("updating the board", error))?;
                answer.updated += 1;
            }
            BoardChange::Unchanged => answer.unchanged += 1,
        }
    }
    commit(transaction, "the board declaration").await?;
    Ok(answer)
}

/// The answer of an earlier report with this key, if it was the same report; `idempotency_key_reused` if
/// the key named another report; `None` if the key is new.
async fn earlier_report(
    executor: &mut sqlx::PgConnection,
    game_id: i64,
    account_id: i64,
    request: &ReportScoreRequest,
) -> Result<Option<ReportedScore>, CommandError> {
    let Some(row) = sqlx::query(
        "SELECT board_key, account_id, value, period, best_value, improved FROM score_report \
         WHERE game_id = $1 AND idempotency_key = $2",
    )
    .bind(game_id)
    .bind(&request.idempotency_key)
    .fetch_optional(executor)
    .await
    .map_err(|error| database_error("reading the earlier report", error))?
    else {
        return Ok(None);
    };
    let board_key: String = row.get(0);
    let earlier_account: i64 = row.get(1);
    let value: i64 = row.get(2);
    if board_key != request.board_key || earlier_account != account_id || value != request.value {
        return Err(idempotency_key_reused_error(
            &request.idempotency_key,
            "score report",
        ));
    }
    Ok(Some(ReportedScore {
        board_key,
        player_id: request.player_id.clone(),
        value,
        period: row.get(3),
        best_value: row.get(4),
        improved: row.get(5),
        replayed: true,
    }))
}

/// Reports a player's score on a board the calling game declared. Rate-limited per game; idempotent by
/// `idempotency_key`; keeps the best value per account, board and period.
pub async fn report_score(
    pool: &PgPool,
    limits: &GameRateLimits,
    server_key: Option<&str>,
    request: &ReportScoreRequest,
) -> Result<ReportedScore, CommandError> {
    let game_id = authenticate_server_key(pool, server_key).await?;
    validate_player_id(&request.player_id).map_err(|error| invalid_board_request(error.message))?;
    validate_board_key(&request.board_key)?;
    validate_idempotency_key(&request.idempotency_key)
        .map_err(|error| invalid_board_request(error.message))?;
    lock(&limits.score_per_game)
        .check_and_record(&game_id.to_string(), limits.now_secs())
        .map_err(|retry| too_many_attempts_error("score report", retry))?;
    let account_id = account_of_player(pool, game_id, &request.player_id).await?;

    let mut transaction = begin(pool, "the score report").await?;
    let board = sqlx::query(
        "SELECT name, sort_order, scope, min_value, max_value, schema_version FROM board \
         WHERE game_id = $1 AND board_key = $2 FOR SHARE",
    )
    .bind(game_id)
    .bind(&request.board_key)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the board", error))?
    .map(|row| stored_board_of_row(&row))
    .transpose()?
    .ok_or_else(|| board_not_declared_error(&request.board_key))?;
    // A retry answers as the first report did, even if the bounds or the week changed since.
    if let Some(earlier) = earlier_report(&mut transaction, game_id, account_id, request).await? {
        return Ok(earlier);
    }
    check_score_value(
        &request.board_key,
        request.value,
        board.min_value,
        board.max_value,
    )?;
    let period = board
        .scope
        .period_at(database_now_secs(&mut transaction).await?);

    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO score (game_id, board_key, period, account_id, value) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (game_id, board_key, period, account_id) DO NOTHING RETURNING value",
    )
    .bind(game_id)
    .bind(&request.board_key)
    .bind(&period)
    .bind(account_id)
    .bind(request.value)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("storing the score", error))?;
    let (best_value, improved) = match inserted {
        Some(value) => (value, true),
        None => {
            let best: i64 = sqlx::query_scalar(
                "SELECT value FROM score WHERE game_id = $1 AND board_key = $2 AND period = $3 \
                 AND account_id = $4 FOR UPDATE",
            )
            .bind(game_id)
            .bind(&request.board_key)
            .bind(&period)
            .bind(account_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| database_error("reading the best score", error))?;
            if board.order.is_better(request.value, best) {
                sqlx::query(
                    "UPDATE score SET value = $5, reported_at = now() WHERE game_id = $1 AND board_key = $2 \
                     AND period = $3 AND account_id = $4",
                )
                .bind(game_id)
                .bind(&request.board_key)
                .bind(&period)
                .bind(account_id)
                .bind(request.value)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("storing the better score", error))?;
                (request.value, true)
            } else {
                (best, false)
            }
        }
    };
    let recorded: Option<i64> = sqlx::query_scalar(
        "INSERT INTO score_report (game_id, board_key, period, account_id, value, best_value, improved, \
         idempotency_key) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT ON CONSTRAINT score_report_idempotency_unique DO NOTHING RETURNING id",
    )
    .bind(game_id)
    .bind(&request.board_key)
    .bind(&period)
    .bind(account_id)
    .bind(request.value)
    .bind(best_value)
    .bind(improved)
    .bind(&request.idempotency_key)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("recording the report", error))?;
    if recorded.is_some() {
        commit(transaction, "the score report").await?;
        return Ok(ReportedScore {
            board_key: request.board_key.clone(),
            player_id: request.player_id.clone(),
            value: request.value,
            period,
            best_value,
            improved,
            replayed: false,
        });
    }
    // The same key was reported at the same time: undo this change and answer the first report.
    transaction
        .rollback()
        .await
        .map_err(|error| database_error("undoing the repeated report", error))?;
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| database_error("reading the earlier report", error))?;
    earlier_report(&mut connection, game_id, account_id, request)
        .await?
        .ok_or_else(|| {
            database_error(
                "reading the earlier report",
                "the idempotency key was taken but its report is missing",
            )
        })
}

/// One board as the game page and `site.game.rankings` show it: the top `RANKING_TOP_N` of the current
/// period (all-time, or this ISO week in UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardRanking {
    pub board_key: String,
    pub name: String,
    /// `higher_is_better` or `lower_is_better`.
    pub order: String,
    /// `all_time` or `weekly`.
    pub scope: String,
    pub period: String,
    /// `Mon 7 Dec 2026` for a weekly board: the first day of the shown week (UTC).
    pub week_start: Option<String>,
    pub entries: Vec<RankedEntry>,
}

/// The top N of one board in its current period.
async fn rank_board(
    pool: &PgPool,
    game_id: i64,
    board_key: &str,
    name: String,
    order: SortOrder,
    scope: BoardScope,
    now_secs: i64,
) -> Result<BoardRanking, CommandError> {
    let period = scope.period_at(now_secs);
    // The same order as `rank_top`, so the database's first N are the true top N.
    let sql = match order {
        SortOrder::HigherIsBetter => {
            "SELECT a.display_name, s.value, (extract(epoch FROM s.reported_at) * 1000000)::bigint, s.account_id \
             FROM score s JOIN account a ON a.id = s.account_id \
             WHERE s.game_id = $1 AND s.board_key = $2 AND s.period = $3 \
             ORDER BY s.value DESC, s.reported_at, s.account_id LIMIT $4"
        }
        SortOrder::LowerIsBetter => {
            "SELECT a.display_name, s.value, (extract(epoch FROM s.reported_at) * 1000000)::bigint, s.account_id \
             FROM score s JOIN account a ON a.id = s.account_id \
             WHERE s.game_id = $1 AND s.board_key = $2 AND s.period = $3 \
             ORDER BY s.value ASC, s.reported_at, s.account_id LIMIT $4"
        }
    };
    let rows = sqlx::query(sql)
        .bind(game_id)
        .bind(board_key)
        .bind(&period)
        .bind(RANKING_TOP_N as i64)
        .fetch_all(pool)
        .await
        .map_err(|error| database_error("reading the board's scores", error))?;
    let rows: Vec<ScoreRow> = rows
        .into_iter()
        .map(|row| ScoreRow {
            display_name: row.get(0),
            value: row.get(1),
            reported_at: row.get(2),
            account_id: row.get(3),
        })
        .collect();
    Ok(BoardRanking {
        board_key: board_key.to_string(),
        name,
        order: order.as_str().to_string(),
        scope: scope.as_str().to_string(),
        week_start: (scope == BoardScope::Weekly)
            .then(|| IsoWeek::of_unix_secs(now_secs).monday_label()),
        period,
        entries: rank_top(&rows, order, RANKING_TOP_N),
    })
}

/// Every board of a game (by name, then key) with its current top N; empty boards included.
pub async fn load_game_rankings(
    pool: &PgPool,
    game_id: i64,
) -> Result<Vec<BoardRanking>, CommandError> {
    let boards = sqlx::query(
        "SELECT board_key, name, sort_order, scope, min_value, max_value, schema_version FROM board \
         WHERE game_id = $1 ORDER BY name, board_key",
    )
    .bind(game_id)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the game's boards", error))?;
    if boards.is_empty() {
        return Ok(Vec::new());
    }
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| database_error("reading the clock", error))?;
    let now_secs = database_now_secs(&mut connection).await?;
    drop(connection);
    let mut rankings = Vec::with_capacity(boards.len());
    for row in &boards {
        let board_key: String = row.get("board_key");
        let stored = stored_board_of_row(row)?;
        rankings.push(
            rank_board(
                pool,
                game_id,
                &board_key,
                stored.name,
                stored.order,
                stored.scope,
                now_secs,
            )
            .await?,
        );
    }
    Ok(rankings)
}

/// One board of a game with its current top N (`site.game.rankings <slug> <board_key>`).
pub async fn load_board_ranking(
    pool: &PgPool,
    game_id: i64,
    board_key: &str,
) -> Result<BoardRanking, CommandError> {
    validate_board_key(board_key)?;
    load_game_rankings(pool, game_id)
        .await?
        .into_iter()
        .find(|ranking| ranking.board_key == board_key)
        .ok_or_else(|| board_not_declared_error(board_key))
}

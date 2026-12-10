//! Pure rules for rankings (build step 7, WEBSITE_SPEC.md sections 3 `score`, 5.2 `POST /game/scores`, 8):
//! the board declaration shape and its schema-version rule, value bounds, which value is better on a board,
//! the period a score counts for (all-time, or the ISO 8601 week in UTC), top-N ordering with ties, and
//! every refusal code of the rankings API. `rankings.rs` applies them against PostgreSQL;
//! `app::status_of_error` maps the codes to HTTP statuses.
//!
//! The platform bounds values but does not judge cheating: the game server is authoritative (spec section 8).

use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::commands::CommandError;
use crate::item_rules::{ERROR_SCHEMA_VERSION_NOT_INCREASED, validate_type_key};

pub const ERROR_INVALID_BOARD_REQUEST: &str = "invalid_board_request";
pub const ERROR_BOARD_NOT_DECLARED: &str = "board_not_declared";
pub const ERROR_BOARD_DEFINITION_FIXED: &str = "board_definition_fixed";
pub const ERROR_SCORE_OUT_OF_BOUNDS: &str = "score_out_of_bounds";

pub const BOARD_KEY_MAX_CHARS: usize = 40;
pub const BOARD_NAME_MAX_CHARS: usize = 60;
/// At most this many boards in one declaration call.
pub const BOARDS_PER_DECLARATION_MAX: usize = 50;
/// Every bound and value is within +-10^15: exact in JSON numbers (doubles hold integers up to 2^53).
pub const SCORE_VALUE_LIMIT: i64 = 1_000_000_000_000_000;
/// How many entries a board shows on the game page (and `site.game.rankings` answers).
pub const RANKING_TOP_N: usize = 10;
/// The `score.period` of an all-time board.
pub const ALL_TIME_PERIOD: &str = "all";

fn ranking_error(code: &'static str, message: impl Into<String>) -> CommandError {
    CommandError {
        code,
        message: message.into(),
    }
}

pub fn invalid_board_request(message: impl Into<String>) -> CommandError {
    ranking_error(ERROR_INVALID_BOARD_REQUEST, message)
}

/// Which values win on a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Points, kills: the highest value ranks first.
    HigherIsBetter,
    /// Times, moves: the lowest value ranks first.
    LowerIsBetter,
}

impl SortOrder {
    pub const ALL: [SortOrder; 2] = [SortOrder::HigherIsBetter, SortOrder::LowerIsBetter];

    pub fn as_str(self) -> &'static str {
        match self {
            SortOrder::HigherIsBetter => "higher_is_better",
            SortOrder::LowerIsBetter => "lower_is_better",
        }
    }

    pub fn parse(text: &str) -> Option<SortOrder> {
        SortOrder::ALL
            .into_iter()
            .find(|order| order.as_str() == text)
    }

    /// `Ordering::Less` when `a` ranks before `b` on this board.
    pub fn compare(self, a: i64, b: i64) -> Ordering {
        match self {
            SortOrder::HigherIsBetter => b.cmp(&a),
            SortOrder::LowerIsBetter => a.cmp(&b),
        }
    }

    /// True when `candidate` is strictly better than `best`. An equal value is not better: the earlier
    /// report keeps its place (and its time, which breaks ties).
    pub fn is_better(self, candidate: i64, best: i64) -> bool {
        self.compare(candidate, best) == Ordering::Less
    }
}

/// Which scores a board ranks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardScope {
    /// One best value per account, forever.
    AllTime,
    /// One best value per account per ISO week (UTC, Monday 00:00 to Monday 00:00); the page shows the
    /// current week.
    Weekly,
}

impl BoardScope {
    pub const ALL: [BoardScope; 2] = [BoardScope::AllTime, BoardScope::Weekly];

    pub fn as_str(self) -> &'static str {
        match self {
            BoardScope::AllTime => "all_time",
            BoardScope::Weekly => "weekly",
        }
    }

    pub fn parse(text: &str) -> Option<BoardScope> {
        BoardScope::ALL
            .into_iter()
            .find(|scope| scope.as_str() == text)
    }

    /// The `score.period` a score reported at `now_unix_secs` counts for.
    pub fn period_at(self, now_unix_secs: i64) -> String {
        match self {
            BoardScope::AllTime => ALL_TIME_PERIOD.to_string(),
            BoardScope::Weekly => IsoWeek::of_unix_secs(now_unix_secs).period(),
        }
    }
}

/// An ISO 8601 week in UTC: weeks start on Monday; week 1 is the week with the year's first Thursday, so
/// the first days of January can belong to the last week of the year before (and the last days of
/// December to week 1 of the next year).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoWeek {
    pub year: i32,
    pub week: u32,
    /// The Monday that starts the week, as (year, month, day).
    pub monday: (i32, u32, u32),
}

const SECS_PER_DAY: i64 = 86_400;

/// (year, month 1-12, day 1-31) of a day counted from 1970-01-01 (Howard Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
    (year, month, day)
}

/// Days from 1970-01-01 to (year, month, day) (Howard Hinnant's `days_from_civil`).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

impl IsoWeek {
    /// The ISO week (UTC) that contains the instant `unix_secs`.
    pub fn of_unix_secs(unix_secs: i64) -> IsoWeek {
        let days = unix_secs.div_euclid(SECS_PER_DAY);
        // 1970-01-01 was a Thursday; Monday = 0.
        let weekday = (days + 3).rem_euclid(7);
        let monday = days - weekday;
        let thursday = monday + 3;
        let (year, _, _) = civil_from_days(thursday);
        let week = ((thursday - days_from_civil(year, 1, 1)) / 7 + 1) as u32;
        IsoWeek {
            year,
            week,
            monday: civil_from_days(monday),
        }
    }

    /// `2026-W50`: the stored `score.period` of a weekly board.
    pub fn period(self) -> String {
        format!("{:04}-W{:02}", self.year, self.week)
    }

    /// `Mon 7 Dec 2026`: the week's first day as the game page shows it.
    pub fn monday_label(self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let (year, month, day) = self.monday;
        format!("Mon {day} {} {year}", MONTHS[(month - 1) as usize])
    }
}

/// True for a `score.period` this code can write: `all` or `YYYY-Www`.
pub fn is_valid_period(period: &str) -> bool {
    if period == ALL_TIME_PERIOD {
        return true;
    }
    let bytes = period.as_bytes();
    bytes.len() == 8
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && &bytes[4..6] == b"-W"
        && bytes[6..].iter().all(u8::is_ascii_digit)
}

/// One board of a declaration call, as the game sends it (`order` and `scope` already parsed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredBoard {
    pub board_key: String,
    pub name: String,
    pub order: SortOrder,
    pub scope: BoardScope,
    pub min_value: i64,
    pub max_value: i64,
}

/// What the platform has stored for a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBoard {
    pub name: String,
    pub order: SortOrder,
    pub scope: BoardScope,
    pub min_value: i64,
    pub max_value: i64,
    pub schema_version: i64,
}

/// What a declaration does to one board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardChange {
    Insert,
    /// Known board, higher schema version: name and bounds are replaced.
    Update,
    /// The same version with the same content: a retried declaration.
    Unchanged,
}

/// A board key: the shape of an item type key (`^[a-z][a-z0-9_]*$`, at most 40 characters).
pub fn validate_board_key(board_key: &str) -> Result<(), CommandError> {
    validate_type_key(board_key).map_err(|_| {
        invalid_board_request(format!(
            "board_key `{board_key}` must start with a lowercase letter and use only lowercase letters, digits and _ \
             (at most {BOARD_KEY_MAX_CHARS} characters), e.g. `best_time`"
        ))
    })
}

fn validate_board_name(name: &str) -> Result<String, CommandError> {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if (1..=BOARD_NAME_MAX_CHARS).contains(&count) && !trimmed.chars().any(char::is_control) {
        Ok(trimmed.to_string())
    } else {
        Err(invalid_board_request(format!(
            "board name `{name}` must have 1-{BOARD_NAME_MAX_CHARS} characters and no control characters"
        )))
    }
}

/// Parses `order` (`higher_is_better` | `lower_is_better`).
pub fn parse_sort_order(text: &str) -> Result<SortOrder, CommandError> {
    SortOrder::parse(text).ok_or_else(|| {
        invalid_board_request(format!(
            "order `{text}` is not known; send `higher_is_better` (points) or `lower_is_better` (times)"
        ))
    })
}

/// Parses `scope` (`all_time` | `weekly`).
pub fn parse_board_scope(text: &str) -> Result<BoardScope, CommandError> {
    BoardScope::parse(text).ok_or_else(|| {
        invalid_board_request(format!(
            "scope `{text}` is not known; send `all_time` or `weekly` (ISO weeks in UTC)"
        ))
    })
}

/// Bounds: `min_value <= max_value`, both within +-`SCORE_VALUE_LIMIT`.
pub fn validate_bounds(
    board_key: &str,
    min_value: i64,
    max_value: i64,
) -> Result<(), CommandError> {
    let in_limit = |value: i64| (-SCORE_VALUE_LIMIT..=SCORE_VALUE_LIMIT).contains(&value);
    if in_limit(min_value) && in_limit(max_value) && min_value <= max_value {
        Ok(())
    } else {
        Err(invalid_board_request(format!(
            "board `{board_key}` has bounds {min_value}..={max_value}; min_value must be at most max_value and \
             both within -{SCORE_VALUE_LIMIT}..={SCORE_VALUE_LIMIT}"
        )))
    }
}

/// Checks the whole declaration (version, count, keys, names, bounds, no duplicate keys) and returns the
/// boards with trimmed names.
pub fn validate_board_declaration(
    schema_version: i64,
    boards: &[DeclaredBoard],
) -> Result<Vec<DeclaredBoard>, CommandError> {
    if schema_version < 1 {
        return Err(invalid_board_request(format!(
            "schema_version must be 1 or more, got {schema_version}"
        )));
    }
    if boards.is_empty() || boards.len() > BOARDS_PER_DECLARATION_MAX {
        return Err(invalid_board_request(format!(
            "boards must list 1-{BOARDS_PER_DECLARATION_MAX} boards, got {}",
            boards.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut checked = Vec::with_capacity(boards.len());
    for board in boards {
        validate_board_key(&board.board_key)?;
        if !seen.insert(board.board_key.as_str()) {
            return Err(invalid_board_request(format!(
                "board_key `{}` appears twice in one declaration; list each board once",
                board.board_key
            )));
        }
        validate_bounds(&board.board_key, board.min_value, board.max_value)?;
        checked.push(DeclaredBoard {
            name: validate_board_name(&board.name)?,
            ..board.clone()
        });
    }
    Ok(checked)
}

/// The schema-version rule for one board (the item-type rule of step 5, plus one more): a new board is
/// inserted; a known board changes only with a higher version, and even then only its name and bounds:
/// its `order` and `scope` are fixed, because the stored best values were chosen by them (declare a new
/// board_key instead); the same version with the same content is a retry; anything else is refused.
pub fn plan_board_declaration(
    stored: Option<&StoredBoard>,
    schema_version: i64,
    declared: &DeclaredBoard,
) -> Result<BoardChange, CommandError> {
    let Some(stored) = stored else {
        return Ok(BoardChange::Insert);
    };
    if stored.order != declared.order || stored.scope != declared.scope {
        return Err(ranking_error(
            ERROR_BOARD_DEFINITION_FIXED,
            format!(
                "board `{}` is {} and {}; order and scope never change, because its stored best values were \
                 chosen by them. Declare a new board_key for the other order or scope",
                declared.board_key,
                stored.order.as_str(),
                stored.scope.as_str()
            ),
        ));
    }
    let same_content = stored.name == declared.name
        && stored.min_value == declared.min_value
        && stored.max_value == declared.max_value;
    if schema_version > stored.schema_version {
        return Ok(BoardChange::Update);
    }
    if schema_version == stored.schema_version && same_content {
        return Ok(BoardChange::Unchanged);
    }
    Err(ranking_error(
        ERROR_SCHEMA_VERSION_NOT_INCREASED,
        format!(
            "board `{}` is at schema_version {}; a change needs a higher schema_version (got {schema_version}). \
             Resend the declaration with schema_version {} or more",
            declared.board_key,
            stored.schema_version,
            stored.schema_version + 1
        ),
    ))
}

/// The bounds rule of a report: `min_value <= value <= max_value` of the board, as stored now.
pub fn check_score_value(
    board_key: &str,
    value: i64,
    min_value: i64,
    max_value: i64,
) -> Result<(), CommandError> {
    if (min_value..=max_value).contains(&value) {
        Ok(())
    } else {
        Err(ranking_error(
            ERROR_SCORE_OUT_OF_BOUNDS,
            format!(
                "value {value} is outside board `{board_key}`'s bounds {min_value}..={max_value}; report a value \
                 the game can produce, or declare wider bounds with a higher schema_version"
            ),
        ))
    }
}

pub fn board_not_declared_error(board_key: &str) -> CommandError {
    ranking_error(
        ERROR_BOARD_NOT_DECLARED,
        format!(
            "board `{board_key}` is not declared by this game; declare it first with `POST /api/v1/game/boards`"
        ),
    )
}

/// One stored best value, as the top-N query reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreRow {
    pub display_name: String,
    pub value: i64,
    /// When this best value was reported (unix microseconds): the earlier report wins a tie.
    pub reported_at: i64,
    /// Last tie-break only, so the order is total; never shown.
    pub account_id: i64,
}

/// One shown entry of a board: a display name, never an account id or email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankedEntry {
    /// Standard competition ranking ("1224"): equal values share a rank.
    pub rank: u32,
    pub display_name: String,
    pub value: i64,
}

/// The top `limit` of `rows` on a board of `order`: better value first, then the earlier report, then the
/// account id. Equal values share a rank; the next different value takes its position (1, 2, 2, 4).
pub fn rank_top(rows: &[ScoreRow], order: SortOrder, limit: usize) -> Vec<RankedEntry> {
    let mut sorted: Vec<&ScoreRow> = rows.iter().collect();
    sorted.sort_by(|a, b| {
        order
            .compare(a.value, b.value)
            .then(a.reported_at.cmp(&b.reported_at))
            .then(a.account_id.cmp(&b.account_id))
    });
    let mut entries: Vec<RankedEntry> = Vec::with_capacity(limit.min(sorted.len()));
    for (position, row) in sorted.into_iter().take(limit).enumerate() {
        let rank = match entries.last() {
            Some(previous) if previous.value == row.value => previous.rank,
            _ => position as u32 + 1,
        };
        entries.push(RankedEntry {
            rank,
            display_name: row.display_name.clone(),
            value: row.value,
        });
    }
    entries
}

/// `12,500` / `-3`: a score with thousands separators (a plain integer; units are the game's).
pub fn format_score(value: i64) -> String {
    crate::ledger_rules::group_thousands(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(key: &str, order: SortOrder, scope: BoardScope, min: i64, max: i64) -> DeclaredBoard {
        DeclaredBoard {
            board_key: key.to_string(),
            name: "Best".to_string(),
            order,
            scope,
            min_value: min,
            max_value: max,
        }
    }

    fn stored_of(declared: &DeclaredBoard, version: i64) -> StoredBoard {
        StoredBoard {
            name: declared.name.clone(),
            order: declared.order,
            scope: declared.scope,
            min_value: declared.min_value,
            max_value: declared.max_value,
            schema_version: version,
        }
    }

    fn unix(year: i32, month: u32, day: u32, hour: i64) -> i64 {
        days_from_civil(year, month, day) * SECS_PER_DAY + hour * 3600
    }

    #[test]
    fn the_better_value_depends_on_the_sort_order_and_ties_keep_the_old_one() {
        assert!(SortOrder::HigherIsBetter.is_better(10, 9));
        assert!(!SortOrder::HigherIsBetter.is_better(9, 10));
        assert!(!SortOrder::HigherIsBetter.is_better(10, 10));
        assert!(SortOrder::LowerIsBetter.is_better(9, 10));
        assert!(!SortOrder::LowerIsBetter.is_better(10, 9));
        assert!(!SortOrder::LowerIsBetter.is_better(10, 10));
        assert!(SortOrder::HigherIsBetter.is_better(-1, -5));
        for order in SortOrder::ALL {
            assert_eq!(SortOrder::parse(order.as_str()), Some(order));
        }
        for scope in BoardScope::ALL {
            assert_eq!(BoardScope::parse(scope.as_str()), Some(scope));
        }
        assert!(parse_sort_order("descending").is_err());
        assert!(parse_board_scope("daily").is_err());
    }

    #[test]
    fn values_must_be_within_the_board_bounds() {
        assert!(check_score_value("kills", 0, 0, 100).is_ok());
        assert!(check_score_value("kills", 100, 0, 100).is_ok());
        assert_eq!(
            check_score_value("kills", 101, 0, 100).unwrap_err().code,
            ERROR_SCORE_OUT_OF_BOUNDS
        );
        assert_eq!(
            check_score_value("kills", -1, 0, 100).unwrap_err().code,
            ERROR_SCORE_OUT_OF_BOUNDS
        );
        assert!(validate_bounds("b", 5, 5).is_ok());
        assert!(validate_bounds("b", 6, 5).is_err());
        assert!(validate_bounds("b", -SCORE_VALUE_LIMIT, SCORE_VALUE_LIMIT).is_ok());
        assert!(validate_bounds("b", 0, SCORE_VALUE_LIMIT + 1).is_err());
        assert!(validate_bounds("b", -SCORE_VALUE_LIMIT - 1, 0).is_err());
    }

    #[test]
    fn iso_weeks_start_on_monday_utc_and_cross_years() {
        // Wednesday 9 Dec 2026 is in 2026-W50, which starts Monday 7 Dec.
        let week = IsoWeek::of_unix_secs(unix(2026, 12, 9, 12));
        assert_eq!(week.period(), "2026-W50");
        assert_eq!(week.monday, (2026, 12, 7));
        assert_eq!(week.monday_label(), "Mon 7 Dec 2026");
        // The boundary: Sunday 23:59:59 is the old week, Monday 00:00:00 the new one.
        let monday = unix(2026, 12, 14, 0);
        assert_eq!(IsoWeek::of_unix_secs(monday - 1).period(), "2026-W50");
        assert_eq!(IsoWeek::of_unix_secs(monday).period(), "2026-W51");
        // 2026 has 53 weeks (it starts on a Thursday); 1-3 Jan 2027 still belong to 2026-W53.
        assert_eq!(
            IsoWeek::of_unix_secs(unix(2026, 12, 31, 0)).period(),
            "2026-W53"
        );
        assert_eq!(
            IsoWeek::of_unix_secs(unix(2027, 1, 3, 23)).period(),
            "2026-W53"
        );
        assert_eq!(
            IsoWeek::of_unix_secs(unix(2027, 1, 4, 0)).period(),
            "2027-W01"
        );
        // 29 Dec 2025 (Monday) is already 2026-W01.
        assert_eq!(
            IsoWeek::of_unix_secs(unix(2025, 12, 29, 0)).period(),
            "2026-W01"
        );
        assert_eq!(
            IsoWeek::of_unix_secs(unix(2025, 12, 28, 23)).period(),
            "2025-W52"
        );
        // The epoch (a Thursday) is 1970-W01, whose Monday is 29 Dec 1969.
        let epoch = IsoWeek::of_unix_secs(0);
        assert_eq!(epoch.period(), "1970-W01");
        assert_eq!(epoch.monday, (1969, 12, 29));
        // Civil conversions round-trip.
        for days in [-1000, -1, 0, 1, 20_000, 20_796] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(BoardScope::AllTime.period_at(unix(2026, 12, 9, 0)), "all");
        assert_eq!(
            BoardScope::Weekly.period_at(unix(2026, 12, 9, 0)),
            "2026-W50"
        );
        assert!(is_valid_period("all") && is_valid_period("2026-W50"));
        assert!(!is_valid_period("2026-50") && !is_valid_period("weekly"));
    }

    #[test]
    fn top_n_orders_by_value_then_earlier_report_and_shares_ranks_on_ties() {
        let row = |name: &str, value: i64, at: i64, id: i64| ScoreRow {
            display_name: name.to_string(),
            value,
            reported_at: at,
            account_id: id,
        };
        let rows = vec![
            row("Cy", 50, 30, 3),
            row("Ada", 90, 20, 1),
            row("Bo", 50, 10, 2),
            row("Di", 10, 5, 4),
            row("Ed", 90, 40, 5),
        ];
        let top = rank_top(&rows, SortOrder::HigherIsBetter, 10);
        let shown: Vec<(u32, &str, i64)> = top
            .iter()
            .map(|entry| (entry.rank, entry.display_name.as_str(), entry.value))
            .collect();
        assert_eq!(
            shown,
            vec![
                (1, "Ada", 90),
                (1, "Ed", 90),
                (3, "Bo", 50),
                (3, "Cy", 50),
                (5, "Di", 10)
            ]
        );
        let lowest = rank_top(&rows, SortOrder::LowerIsBetter, 3);
        let shown: Vec<(u32, &str)> = lowest
            .iter()
            .map(|entry| (entry.rank, entry.display_name.as_str()))
            .collect();
        assert_eq!(shown, vec![(1, "Di"), (2, "Bo"), (2, "Cy")]);
        assert!(rank_top(&[], SortOrder::HigherIsBetter, 10).is_empty());
        // The limit cuts after the ordering.
        assert_eq!(
            rank_top(&rows, SortOrder::HigherIsBetter, 1)[0].display_name,
            "Ada"
        );
    }

    #[test]
    fn declarations_follow_the_schema_version_rule_and_fix_order_and_scope() {
        let kills = board(
            "kills",
            SortOrder::HigherIsBetter,
            BoardScope::AllTime,
            0,
            100,
        );
        assert_eq!(
            plan_board_declaration(None, 1, &kills),
            Ok(BoardChange::Insert)
        );
        let at_one = stored_of(&kills, 1);
        assert_eq!(
            plan_board_declaration(Some(&at_one), 1, &kills),
            Ok(BoardChange::Unchanged)
        );
        let wider = DeclaredBoard {
            max_value: 1000,
            ..kills.clone()
        };
        assert_eq!(
            plan_board_declaration(Some(&at_one), 1, &wider)
                .unwrap_err()
                .code,
            ERROR_SCHEMA_VERSION_NOT_INCREASED
        );
        assert_eq!(
            plan_board_declaration(Some(&at_one), 2, &wider),
            Ok(BoardChange::Update)
        );
        let reversed = DeclaredBoard {
            order: SortOrder::LowerIsBetter,
            ..kills.clone()
        };
        assert_eq!(
            plan_board_declaration(Some(&at_one), 2, &reversed)
                .unwrap_err()
                .code,
            ERROR_BOARD_DEFINITION_FIXED
        );
        let weekly = DeclaredBoard {
            scope: BoardScope::Weekly,
            ..kills.clone()
        };
        assert_eq!(
            plan_board_declaration(Some(&at_one), 2, &weekly)
                .unwrap_err()
                .code,
            ERROR_BOARD_DEFINITION_FIXED
        );
        let at_three = stored_of(&kills, 3);
        assert_eq!(
            plan_board_declaration(Some(&at_three), 2, &wider)
                .unwrap_err()
                .code,
            ERROR_SCHEMA_VERSION_NOT_INCREASED
        );
    }

    #[test]
    fn declarations_check_version_count_keys_names_bounds_and_duplicates() {
        let kills = board(
            "kills",
            SortOrder::HigherIsBetter,
            BoardScope::AllTime,
            0,
            100,
        );
        let padded = DeclaredBoard {
            name: "  Most kills ".to_string(),
            ..kills.clone()
        };
        assert_eq!(
            validate_board_declaration(1, &[padded]).unwrap()[0].name,
            "Most kills"
        );
        assert!(validate_board_declaration(0, std::slice::from_ref(&kills)).is_err());
        assert!(validate_board_declaration(1, &[]).is_err());
        let too_many: Vec<DeclaredBoard> = (0..=BOARDS_PER_DECLARATION_MAX)
            .map(|n| {
                board(
                    &format!("b{n}"),
                    SortOrder::HigherIsBetter,
                    BoardScope::AllTime,
                    0,
                    1,
                )
            })
            .collect();
        assert!(validate_board_declaration(1, &too_many).is_err());
        assert!(
            validate_board_declaration(1, &[kills.clone(), kills.clone()])
                .unwrap_err()
                .message
                .contains("twice")
        );
        let inverted = board(
            "kills",
            SortOrder::HigherIsBetter,
            BoardScope::AllTime,
            5,
            1,
        );
        assert!(validate_board_declaration(1, &[inverted]).is_err());
        for bad_key in ["", "Kills", "1kills", "best-time", &"k".repeat(41)] {
            assert_eq!(
                validate_board_key(bad_key).unwrap_err().code,
                ERROR_INVALID_BOARD_REQUEST,
                "{bad_key}"
            );
        }
        let unnamed = DeclaredBoard {
            name: "  ".to_string(),
            ..kills
        };
        assert!(validate_board_declaration(1, &[unnamed]).is_err());
    }

    #[test]
    fn scores_are_shown_with_thousands_separators() {
        assert_eq!(format_score(0), "0");
        assert_eq!(format_score(12_500), "12,500");
        assert_eq!(format_score(-1_234_567), "-1,234,567");
    }
}

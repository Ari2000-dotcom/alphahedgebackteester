//! Backtests described by a settings file.

mod backtest;
mod job;
mod plan;
mod report;
mod settings;
mod sweep;

pub use backtest::{count_days, list_days, run_backtest, run_day, Backtest, DayReport, Summary, TradeReport};
pub use job::{Job, Outcome, Progress};
pub use report::{rupees, DayRow, Rows, Totals, TradeRow};
pub use settings::Settings;
pub use sweep::{Rank, Row, Sweep, SweepResult};

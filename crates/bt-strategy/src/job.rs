//! What the server and the program on a user's PC send each other.

use crate::Rows;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One backtest to run. It holds no prices: each day is asked for separately.
#[derive(Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    /// Proves that this PC was given the job. A new one is made if the job has to be given out again.
    pub lease: String,
    pub settings: Value,
    /// Every expiry date of the index, also after the user's period, because DTE is counted to them.
    pub expiries: Vec<NaiveDate>,
    pub last_day: Option<NaiveDate>,
    /// The two files of the calendar folder.
    pub trading_days: String,
    pub expiry_dates: String,
    /// Changes when the server's data may have changed.
    pub data: String,
}

#[derive(Serialize, Deserialize)]
pub struct Progress {
    pub id: u64,
    pub lease: String,
    pub done: usize,
    pub all: usize,
}

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub id: u64,
    pub lease: String,
    pub seconds: f64,
    pub result: Result<Rows, String>,
}

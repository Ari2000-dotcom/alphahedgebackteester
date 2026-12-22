//! The engine inside a visitor's browser. web/src/worker.ts loads one copy for each processor core.
//!
//! Bytes go in through `take(len)`, which gives an address to write to. Answers are JSON, at `answer` with `answer_len`.
//! Nothing here can reach the network or a disk: a day that is missing is asked for, and the page fetches it.

use anyhow::{Context, Result};
use bt_data::{decode_day, Calendar, Day, DayKey, Source};
use bt_strategy::{list_days, run_day, Backtest, Job, Rows, Settings};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

/// One backtest. Several can be open, and their days may come in any order.
struct Open {
    job: Job,
    settings: Settings,
    calendar: Calendar,
    days: Vec<(NaiveDate, NaiveDate, u32)>,
    prices: Prices,
}

/// The prices handed over so far, and what else is needed.
#[derive(Default)]
struct Prices {
    have: HashMap<String, Vec<u8>>,
    need: RefCell<Vec<String>>,
}

#[derive(Default)]
struct State {
    input: Vec<u8>,
    answer: String,
    open: HashMap<u32, Open>,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

fn name(k: &DayKey) -> String {
    format!("{}/{}/{}", k.kind.folder(), k.date, k.expiry.map_or("-".into(), |e| e.to_string()))
}

struct Days<'a>(&'a Job, &'a Prices);

// The strategy crate wants to be able to use many threads; here there is only one.
unsafe impl Sync for Days<'_> {}

impl Source for Days<'_> {
    fn expiries(&self, _index: &str) -> Vec<NaiveDate> {
        self.0.expiries.clone()
    }

    fn last_day(&self, _index: &str) -> Option<NaiveDate> {
        self.0.last_day
    }

    /// A day that is not here yet counts as empty, so that one try finds out everything that is needed.
    fn load(&self, key: &DayKey) -> Result<Option<Day>> {
        let name = name(key);
        match self.1.have.get(&name) {
            Some(b) if b.is_empty() => Ok(None),
            Some(b) => decode_day(b).map(Some).context("a day arrived damaged"),
            None => {
                self.1.need.borrow_mut().push(name);
                Ok(None)
            }
        }
    }
}

fn answer(f: impl FnOnce(&mut State) -> Result<Value>) {
    STATE.with_borrow_mut(|s| {
        s.answer = match f(s) {
            Ok(v) => v.to_string(),
            Err(e) => json!({"error": format!("{e:#}")}).to_string(),
        }
    });
}

#[no_mangle]
pub extern "C" fn take(len: usize) -> *mut u8 {
    STATE.with_borrow_mut(|s| {
        s.input = vec![0; len];
        s.input.as_mut_ptr()
    })
}

#[no_mangle]
pub extern "C" fn answer_at() -> *const u8 {
    STATE.with_borrow(|s| s.answer.as_ptr())
}

#[no_mangle]
pub extern "C" fn answer_len() -> usize {
    STATE.with_borrow(|s| s.answer.len())
}

/// The input is the job, which is called `id` from now on. Answers with the dates to replay.
#[no_mangle]
pub extern "C" fn open(id: u32) {
    answer(|s| {
        let job: Job = serde_json::from_slice(&s.input).context("the website and its engine have different versions; reload the page")?;
        let settings = Settings::parse(&job.settings.to_string())?;
        let calendar = Calendar::parse(&job.trading_days, &job.expiry_dates)?;
        let days = list_days(&Days(&job, &Prices::default()), &calendar, &settings)?;
        let dates: Vec<NaiveDate> = days.iter().map(|d| d.0).collect();
        s.open.insert(id, Open { job, settings, calendar, days, prices: Prices::default() });
        Ok(json!({"days": dates}))
    });
}

/// The input is a name asked for by `day`, a line end, and the bytes from the server (none if there are no prices).
#[no_mangle]
pub extern "C" fn put(id: u32) {
    answer(|s| {
        let at = s.input.iter().position(|b| *b == b'\n').context("no name")?;
        let bytes = s.input.split_off(at + 1);
        s.input.pop();
        let name = String::from_utf8(std::mem::take(&mut s.input))?;
        s.open.get_mut(&id).context("no job")?.prices.have.insert(name, bytes);
        Ok(json!({}))
    });
}

/// Replays one day. Answers with its rows, or with the names of the prices it still needs.
#[no_mangle]
pub extern "C" fn day(id: u32, i: usize) {
    answer(|s| {
        let o = s.open.get_mut(&id).context("no job")?;
        let day = *o.days.get(i).context("no such day")?;
        let report = run_day(&Days(&o.job, &o.prices), &o.calendar, &o.settings, day)?;
        let need = o.prices.need.take();
        if !need.is_empty() {
            return Ok(json!({"need": need}));
        }
        let date = format!("/{}/", day.0);
        o.prices.have.retain(|name, _| !name.contains(&date));
        Ok(serde_json::to_value(Rows::of(&Backtest { days: vec![report] }))?)
    });
}

/// Forgets a job that is finished or stopped.
#[no_mangle]
pub extern "C" fn close(id: u32) {
    STATE.with_borrow_mut(|s| s.open.remove(&id));
}

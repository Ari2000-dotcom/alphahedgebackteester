//! Reads MarketDB (never writes to it) and keeps each trading day in a packed, memory-mapped cache.

#[cfg(feature = "local")]
mod cache;
mod calendar;
#[cfg(feature = "local")]
mod catalog;
mod day;
mod key;
mod small;
#[cfg(feature = "local")]
mod source;
#[cfg(feature = "local")]
mod store;

#[cfg(feature = "local")]
pub use cache::{Cache, Loaded};
pub use calendar::Calendar;
#[cfg(feature = "local")]
pub use catalog::Catalog;
pub use key::{DayKey, Kind};
pub use day::{Contract, Day, Side, BLOCK};
pub use small::decode as decode_day;
#[cfg(feature = "local")]
pub use source::read_day;
#[cfg(feature = "local")]
pub use store::{pack, Store};

use anyhow::Result;
use chrono::NaiveDate;

/// Where a backtest gets its days from.
pub trait Source: Sync {
    /// Every option expiry of an index, by its actual date.
    fn expiries(&self, index: &str) -> Vec<NaiveDate>;
    /// Last day with option prices that may be used.
    fn last_day(&self, index: &str) -> Option<NaiveDate>;
    /// None if there are no prices.
    fn load(&self, key: &DayKey) -> Result<Option<Day>>;
}

#[cfg(feature = "local")]
/// MarketDB on this computer, through the cache.
pub struct Local<'a> {
    pub catalog: &'a Catalog,
    pub cache: &'a Cache,
}

#[cfg(feature = "local")]
impl Source for Local<'_> {
    fn expiries(&self, index: &str) -> Vec<NaiveDate> {
        self.catalog.expiries(index)
    }

    fn last_day(&self, index: &str) -> Option<NaiveDate> {
        self.catalog.last_day(index)
    }

    fn load(&self, key: &DayKey) -> Result<Option<Day>> {
        if !self.catalog.contains(key) { Ok(None) } else { Ok(self.cache.load(self.catalog, key)?.map(|x| x.day)) }
    }
}

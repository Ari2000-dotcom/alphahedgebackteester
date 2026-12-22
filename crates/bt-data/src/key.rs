//! What one day of prices is called.

use chrono::NaiveDate;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Options,
    Futures,
    Spot,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Options, Kind::Futures, Kind::Spot];

    pub fn folder(self) -> &'static str {
        match self {
            Kind::Options => "options",
            Kind::Futures => "futures",
            Kind::Spot => "spot",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DayKey {
    pub underlying: String,
    pub kind: Kind,
    pub date: NaiveDate,
    /// None for spot.
    pub expiry: Option<NaiveDate>,
}

impl fmt::Display for DayKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {} {}", self.underlying, self.kind.folder(), self.date)?;
        self.expiry.map_or(Ok(()), |e| write!(f, " expiry {e}"))
    }
}

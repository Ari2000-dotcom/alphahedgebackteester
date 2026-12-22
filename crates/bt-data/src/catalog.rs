//! Which days exist, and where each one is stored. Built from file names and Parquet footers only.

use crate::calendar::Calendar;
use crate::key::{DayKey, Kind};
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

pub(crate) struct SourceFile {
    pub path: PathBuf,
    pub len: u64,
    pub modified_ns: u128,
}

#[derive(Clone)]
pub(crate) struct Place {
    pub file: Arc<SourceFile>,
    /// Row groups that may hold this day. A group can also hold other days, so rows are filtered on reading.
    pub groups: Vec<usize>,
}

pub struct Catalog {
    days: BTreeMap<DayKey, Vec<Place>>,
}

impl Catalog {
    /// `root` is the folder that holds NIFTY, SENSEX and so on. Folders starting with `_` are ignored.
    /// Option expiries are translated to actual expiry dates by `calendar`, and files of the same contract are joined.
    pub fn open(root: &Path, calendar: &Calendar) -> Result<Self> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(root).with_context(|| format!("cannot read {}", root.display()))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('_') || !entry.file_type()?.is_dir() {
                continue;
            }
            for kind in Kind::ALL {
                let dir = entry.path().join(kind.folder());
                if !dir.is_dir() {
                    continue;
                }
                for f in std::fs::read_dir(&dir)? {
                    let path = f?.path();
                    if path.extension().is_some_and(|e| e == "parquet") {
                        files.push((name.clone(), kind, path));
                    }
                }
            }
        }
        anyhow::ensure!(!files.is_empty(), "no Parquet files under {}", root.display());
        files.sort_by(|a, b| a.2.cmp(&b.2));
        let found = files
            .into_par_iter()
            .map(|(u, k, p)| scan(u, k, &p).with_context(|| format!("cannot index {}", p.display())))
            .collect::<Result<Vec<_>>>()?;
        let mut days: BTreeMap<DayKey, Vec<Place>> = BTreeMap::new();
        for (mut key, place) in found.into_iter().flatten() {
            if key.kind == Kind::Options {
                key.expiry = key.expiry.map(|e| calendar.actual_expiry(&key.underlying, e));
            }
            days.entry(key).or_default().push(place);
        }
        Ok(Self { days })
    }

    /// Dates come from row-group ranges: a date strictly inside a multi-day group may turn out to be empty.
    pub fn keys(&self) -> impl Iterator<Item = &DayKey> {
        self.days.keys()
    }

    pub fn contains(&self, key: &DayKey) -> bool {
        self.days.contains_key(key)
    }

    pub(crate) fn places(&self, key: &DayKey) -> Option<&[Place]> {
        self.days.get(key).map(Vec::as_slice)
    }

    /// Every option expiry of an index, by its actual date.
    pub fn expiries(&self, underlying: &str) -> Vec<NaiveDate> {
        let found: BTreeSet<_> = self.options(underlying).filter_map(|k| k.expiry).collect();
        found.into_iter().collect()
    }

    /// Last day with option prices for an index.
    pub fn last_day(&self, underlying: &str) -> Option<NaiveDate> {
        self.options(underlying).map(|k| k.date).max()
    }

    fn options<'a>(&'a self, underlying: &'a str) -> impl Iterator<Item = &'a DayKey> {
        self.days.keys().filter(move |k| k.kind == Kind::Options && k.underlying == underlying)
    }
}

fn scan(underlying: String, kind: Kind, path: &Path) -> Result<Vec<(DayKey, Place)>> {
    let expiry = match kind {
        Kind::Spot => None,
        _ => {
            let stem = path.file_stem().and_then(|s| s.to_str()).context("odd file name")?;
            let date = stem.rsplit('_').next().unwrap_or_default();
            Some(date.parse::<NaiveDate>().with_context(|| format!("no expiry date in the name {stem}"))?)
        }
    };
    let file = File::open(path)?;
    let info = file.metadata()?;
    let source = Arc::new(SourceFile {
        path: path.to_path_buf(),
        len: info.len(),
        modified_ns: info.modified()?.duration_since(UNIX_EPOCH)?.as_nanos(),
    });
    let reader = SerializedFileReader::new(file)?;
    let meta = reader.metadata();
    let ts = (0..meta.file_metadata().schema_descr().num_columns())
        .find(|&i| meta.file_metadata().schema_descr().column(i).name() == "ts")
        .context("no ts column")?;
    let mut groups: BTreeMap<NaiveDate, BTreeSet<usize>> = BTreeMap::new();
    for g in 0..meta.num_row_groups() {
        let Some(Statistics::Int64(s)) = meta.row_group(g).column(ts).statistics() else {
            anyhow::bail!("row group {g} has no time range");
        };
        let day = |ms: Option<&i64>| -> Result<NaiveDate> {
            let ms = *ms.context("row group has no time range")?;
            Ok(DateTime::from_timestamp_millis(ms).context("time out of range")?.date_naive())
        };
        let (first, last) = (day(s.min_opt())?, day(s.max_opt())?);
        for d in first.iter_days().take_while(|d| *d <= last) {
            groups.entry(d).or_default().insert(g);
        }
    }
    Ok(groups
        .into_iter()
        .map(|(date, g)| {
            let key = DayKey { underlying: underlying.clone(), kind, date, expiry };
            (key, Place { file: source.clone(), groups: g.into_iter().collect() })
        })
        .collect())
}

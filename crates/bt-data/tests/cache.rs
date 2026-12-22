//! End-to-end checks on a small MarketDB made in a temporary folder.

use arrow_array::{ArrayRef, Decimal128Array, Int32Array, RecordBatch, StringArray, TimestampMillisecondArray};
use bt_data::{read_day, Cache, Calendar, Catalog, DayKey, Kind, Side};
use chrono::NaiveDate;
use parquet::arrow::ArrowWriter;
use rayon::prelude::*;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("bt-data-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("db/NIFTY/options")).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn date(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, 1, d).unwrap()
}

/// Two days share one row group, as in some real files. Rows: (day, sec, strike, type, paise)
fn write(root: &Path, rows: &[(u32, i64, i32, &str, i128)]) {
    let day0 = date(1).and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis();
    let ts: Vec<i64> = rows.iter().map(|r| day0 + (r.0 as i64 - 1) * 86_400_000 + r.1 * 1000).collect();
    let price = Decimal128Array::from_iter_values(rows.iter().map(|r| r.4)).with_precision_and_scale(11, 2).unwrap();
    let batch = RecordBatch::try_from_iter([
        ("ts", Arc::new(TimestampMillisecondArray::from(ts)) as ArrayRef),
        ("strike", Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.2)))),
        ("type", Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.3)))),
        ("price", Arc::new(price)),
    ])
    .unwrap();
    let file = File::create(root.join("db/NIFTY/options/NIFTY_2025-01-09.parquet")).unwrap();
    let mut w = ArrowWriter::try_new(file, batch.schema(), None).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
}

const ROWS: &[(u32, i64, i32, &str, i128)] = &[
    (6, 33_300, 100, "CE", 500),
    (6, 33_301, 100, "CE", 510),
    (6, 33_300, 100, "PE", 700),
    (8, 33_300, 100, "CE", 900),
];

fn key(d: u32) -> DayKey {
    DayKey { underlying: "NIFTY".into(), kind: Kind::Options, date: date(d), expiry: Some(date(9)) }
}

fn day_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir.join("cache/NIFTY/options")).unwrap().map(|e| e.unwrap().path()).collect()
}

#[test]
fn days_sharing_a_row_group_are_separated() {
    let t = Temp::new("split");
    write(&t.0, ROWS);
    let c = Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap();
    let six = read_day(&c, &key(6)).unwrap().unwrap();
    assert_eq!(six.ticks(), 3);
    assert_eq!(six.contract(100, Side::Call).unwrap().paise, &[500, 510]);
    assert!(read_day(&c, &key(7)).unwrap().is_none(), "the day between has no ticks");
    assert_eq!(read_day(&c, &key(8)).unwrap().unwrap().contract(100, Side::Call).unwrap().paise, &[900]);
}

#[test]
fn second_load_hits_and_damage_is_repaired() {
    let t = Temp::new("damage");
    write(&t.0, ROWS);
    let c = Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap();
    let cache = Cache::new(t.0.join("cache"));
    assert!(!cache.load(&c, &key(6)).unwrap().unwrap().hit);
    assert!(cache.load(&c, &key(6)).unwrap().unwrap().hit);

    let file = &day_files(&t.0)[0];
    let mut bytes = fs::read(file).unwrap();
    bytes[200] ^= 1;
    fs::write(file, bytes).unwrap();
    let again = cache.load(&c, &key(6)).unwrap().unwrap();
    assert!(!again.hit);
    assert_eq!(again.day.contract(100, Side::Call).unwrap().paise, &[500, 510]);
    assert!(cache.load(&c, &key(6)).unwrap().unwrap().hit);
}

#[test]
fn changed_source_is_not_served_from_the_old_copy() {
    let t = Temp::new("stale");
    write(&t.0, ROWS);
    let cache = Cache::new(t.0.join("cache"));
    cache.load(&Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap(), &key(6)).unwrap();
    write(&t.0, &[(6, 33_300, 100, "CE", 555), (6, 33_301, 100, "CE", 556)]);
    let new = cache.load(&Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap(), &key(6)).unwrap().unwrap();
    assert!(!new.hit);
    assert_eq!(new.day.contract(100, Side::Call).unwrap().paise, &[555, 556]);
}

#[test]
fn many_workers_can_load_the_same_new_day() {
    let t = Temp::new("race");
    write(&t.0, ROWS);
    let c = Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap();
    let cache = Cache::new(t.0.join("cache"));
    (0..200).into_par_iter().for_each(|_| assert_eq!(cache.load(&c, &key(6)).unwrap().unwrap().day.ticks(), 3));
    assert_eq!(day_files(&t.0).len(), 1, "no temporary files are left");
}

#[test]
fn trim_keeps_the_cache_within_its_limit() {
    let t = Temp::new("trim");
    write(&t.0, ROWS);
    let c = Catalog::open(&t.0.join("db"), &Calendar::default()).unwrap();
    let cache = Cache::new(t.0.join("cache"));
    drop(cache.load(&c, &key(6)).unwrap());
    drop(cache.load(&c, &key(8)).unwrap());
    let one = fs::metadata(&day_files(&t.0)[0]).unwrap().len();
    assert_eq!(cache.trim(u64::MAX).unwrap().0, 0);
    assert_eq!(cache.trim(one).unwrap().0, 1);
    assert_eq!(day_files(&t.0).len(), 1);
}

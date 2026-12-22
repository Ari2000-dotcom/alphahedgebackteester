//! Reads one day out of the original Parquet files.

use crate::catalog::{Catalog, Place};
use crate::day::{Day, Side, Ticks};
use crate::key::{DayKey, Kind};
use anyhow::{ensure, Context, Result};
use arrow_array::cast::AsArray;
use arrow_array::types::{Decimal128Type, Int32Type, TimestampMillisecondType};
use arrow_array::{Array, RecordBatch};
use chrono::NaiveDate;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use std::fs::File;

const DAY_MS: i64 = 86_400_000;

/// Reads a day directly from MarketDB, without the cache. None if the day has no ticks.
pub fn read_day(catalog: &Catalog, key: &DayKey) -> Result<Option<Day>> {
    let places = catalog.places(key).with_context(|| format!("{key} is not in MarketDB"))?;
    pack(key, places)?.map(Day::from_vec).transpose()
}

pub(crate) fn pack(key: &DayKey, places: &[Place]) -> Result<Option<Vec<u8>>> {
    let mut ticks = Ticks::default();
    for place in places {
        read(key, place, &mut ticks).with_context(|| format!("cannot read {key} from {}", place.file.path.display()))?;
    }
    if ticks.sec.is_empty() {
        return Ok(None);
    }
    ticks.pack(key.date, key.expiry).with_context(|| format!("cannot pack {key}")).map(Some)
}

fn read(key: &DayKey, place: &Place, out: &mut Ticks) -> Result<()> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("valid date");
    let start = (key.date - epoch).num_days() * DAY_MS;
    let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(&place.file.path)?)?
        .with_row_groups(place.groups.clone())
        .with_batch_size(65_536)
        .build()?;
    for batch in reader {
        append(key.kind, &batch?, start, out)?;
    }
    Ok(())
}

fn append(kind: Kind, batch: &RecordBatch, start: i64, out: &mut Ticks) -> Result<()> {
    let column = |name: &str| {
        let c = batch.column_by_name(name).with_context(|| format!("no {name} column"))?;
        ensure!(c.null_count() == 0, "{name} has empty values");
        Ok(c)
    };
    let ts = column("ts")?.as_primitive_opt::<TimestampMillisecondType>().context("ts is not in milliseconds")?.values();
    let price = column("price")?.as_primitive_opt::<Decimal128Type>().context("price is not a decimal")?;
    ensure!(price.scale() == 2, "price does not have two decimals");
    let price = price.values();
    let contract = match kind {
        Kind::Options => Some((
            column("strike")?.as_primitive_opt::<Int32Type>().context("strike is not a whole number")?.values(),
            column("type")?.as_string_opt::<i32>().context("type is not text")?,
        )),
        _ => None,
    };
    for i in 0..batch.num_rows() {
        let ms = ts[i] - start;
        if !(0..DAY_MS).contains(&ms) {
            continue; // another day in the same row group
        }
        let (strike, side) = match &contract {
            None => (0, Side::Underlying),
            Some((strike, side)) => match side.value(i) {
                "CE" => (strike[i], Side::Call),
                "PE" => (strike[i], Side::Put),
                other => anyhow::bail!("unknown option type {other:?}"),
            },
        };
        out.strike.push(strike);
        out.side.push(side);
        out.sec.push((ms / 1000) as u32);
        out.paise.push(i32::try_from(price[i]).context("price is too large")?);
    }
    Ok(())
}

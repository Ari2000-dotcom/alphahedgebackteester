//! All days in their smallest form, one file per index and year. The server needs nothing else of MarketDB.
//!
//! File: magic | days one after another | table | place of the table (u64), number of days (u64), checksum of the table

use crate::catalog::Catalog;
use crate::day::Day;
use crate::key::{DayKey, Kind};
use crate::{small, source, Source};
use anyhow::{ensure, Context, Result};
use bytemuck::{Pod, Zeroable};
use chrono::{Datelike, NaiveDate};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::fs::FileExt;
use std::path::Path;

const MAGIC: [u8; 8] = *b"BTSTORE1";
const FOOT: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq)]
struct Entry {
    at: u64,
    len: u32,
    ticks: u32,
    date: i32,
    /// 0 for spot.
    expiry: i32,
    /// Changes when the source files change.
    source: [u8; 16],
}

struct Place {
    file: usize,
    at: u64,
    len: u32,
    ticks: u32,
}

pub struct Store {
    files: Vec<File>,
    days: BTreeMap<DayKey, Place>,
    id: String,
}

fn read_table(path: &Path) -> Result<(File, Vec<Entry>, [u8; 32])> {
    let f = File::open(path)?;
    let size = f.metadata()?.len();
    ensure!(size >= (8 + FOOT) as u64, "the file is too short");
    let (mut magic, mut foot) = ([0; 8], [0; FOOT]);
    f.seek_read_exact(&mut magic, 0)?;
    f.seek_read_exact(&mut foot, size - FOOT as u64)?;
    let [at, n]: [u64; 2] = bytemuck::pod_read_unaligned(&foot[..16]);
    let bytes = size.checked_sub(FOOT as u64).and_then(|e| e.checked_sub(at));
    ensure!(magic == MAGIC && bytes == n.checked_mul(size_of::<Entry>() as u64) && bytes.is_some(), "not a complete store file");
    let mut table = vec![Entry::zeroed(); n as usize];
    f.seek_read_exact(bytemuck::cast_slice_mut(&mut table), at)?;
    let hash = *blake3::hash(bytemuck::cast_slice(&table)).as_bytes();
    ensure!(hash == foot[16..], "the table is damaged");
    ensure!(table.iter().all(|e| e.at.checked_add(e.len as u64).is_some_and(|end| end <= at)), "the table is damaged");
    Ok((f, table, hash))
}

trait ReadAt {
    fn seek_read_exact(&self, buf: &mut [u8], at: u64) -> std::io::Result<()>;
}

impl ReadAt for File {
    /// Many threads can read one file at the same time this way.
    fn seek_read_exact(&self, mut buf: &mut [u8], mut at: u64) -> std::io::Result<()> {
        while !buf.is_empty() {
            let n = self.seek_read(buf, at)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            at += n as u64;
        }
        Ok(())
    }
}

fn date(days: i32) -> Result<NaiveDate> {
    NaiveDate::from_num_days_from_ce_opt(days).context("the table is damaged")
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let mut s = Self { files: Vec::new(), days: BTreeMap::new(), id: String::new() };
        let mut all = blake3::Hasher::new();
        let mut paths = Vec::new();
        for e in fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let path = e?.path();
            if path.extension().is_some_and(|e| e == "days") {
                paths.push(path);
            }
        }
        paths.sort();
        ensure!(!paths.is_empty(), "no prices (.days files) in {}; copy them there, or make them with `bt pack`", dir.display());
        for path in paths {
            let (file, table, hash) = read_table(&path).with_context(|| format!("cannot use {}", path.display()))?;
            all.update(&hash);
            let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or_default();
            let index = name.split('_').next().unwrap_or_default();
            for e in table {
                let (kind, expiry) = if e.expiry == 0 { (Kind::Spot, None) } else { (Kind::Options, Some(date(e.expiry)?)) };
                let key = DayKey { underlying: index.into(), kind, date: date(e.date)?, expiry };
                s.days.insert(key, Place { file: s.files.len(), at: e.at, len: e.len, ticks: e.ticks });
            }
            s.files.push(file);
        }
        s.id = all.finalize().to_hex().to_string();
        Ok(s)
    }

    /// Different whenever any price is.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn keys(&self) -> impl Iterator<Item = &DayKey> {
        self.days.keys()
    }

    pub fn ticks(&self) -> u64 {
        self.days.values().map(|p| p.ticks as u64).sum()
    }

    /// Size of a day as stored. None if there are no prices.
    pub fn size(&self, key: &DayKey) -> Option<u32> {
        self.days.get(key).map(|p| p.len)
    }

    /// Part of a day as stored, so that sending it to a slow visitor does not hold all of it in RAM.
    pub fn read_part(&self, key: &DayKey, from: u32, max: u32) -> Result<Vec<u8>> {
        let p = self.days.get(key).context("no prices")?;
        let mut out = vec![0; p.len.saturating_sub(from).min(max) as usize];
        self.files[p.file].seek_read_exact(&mut out, p.at + from as u64).with_context(|| format!("cannot read {key}"))?;
        Ok(out)
    }

    /// The day as stored, for `decode_day`. None if there are no prices.
    pub fn read(&self, key: &DayKey) -> Result<Option<Vec<u8>>> {
        let Some(p) = self.days.get(key) else { return Ok(None) };
        let mut out = vec![0; p.len as usize];
        self.files[p.file].seek_read_exact(&mut out, p.at).with_context(|| format!("cannot read {key}"))?;
        Ok(Some(out))
    }

    fn options<'a>(&'a self, index: &'a str) -> impl Iterator<Item = &'a DayKey> {
        self.days.keys().filter(move |k| k.kind == Kind::Options && k.underlying == index)
    }
}

impl Source for Store {
    fn expiries(&self, index: &str) -> Vec<NaiveDate> {
        self.options(index).filter_map(|k| k.expiry).collect::<BTreeSet<_>>().into_iter().collect()
    }

    fn last_day(&self, index: &str) -> Option<NaiveDate> {
        self.options(index).map(|k| k.date).max()
    }

    fn load(&self, key: &DayKey) -> Result<Option<Day>> {
        self.read(key)?.map(|b| small::decode(&b).with_context(|| format!("{key} is damaged"))).transpose()
    }
}

/// Packs one index and year of options and spot prices. Days that did not change are copied from the file that is there.
/// Every new day is unpacked again and compared with MarketDB. Returns (days packed now, days in the file, bytes).
pub fn pack(catalog: &Catalog, dir: &Path, index: &str, year: i32) -> Result<(usize, usize, u64)> {
    let path = dir.join(format!("{index}_{year}.days"));
    let old = if path.exists() { read_table(&path).ok() } else { None };
    let known: HashMap<(i32, i32, [u8; 16]), Entry> = old.iter().flat_map(|o| &o.1).map(|e| ((e.date, e.expiry, e.source), *e)).collect();
    let keys: Vec<&DayKey> = catalog.keys().filter(|k| k.underlying == index && k.date.year() == year && k.kind != Kind::Futures).collect();
    let mut days: Vec<(Entry, Vec<u8>, bool)> = keys
        .par_iter()
        .map(|key| {
            let places = catalog.places(key).context("not in MarketDB")?;
            let mut h = blake3::Hasher::new();
            for p in places {
                h.update(p.file.path.file_name().unwrap_or_default().as_encoded_bytes());
                h.update(&p.file.len.to_le_bytes());
                h.update(&p.file.modified_ns.to_le_bytes());
            }
            let source: [u8; 16] = h.finalize().as_bytes()[..16].try_into()?;
            let (date, expiry) = (key.date.num_days_from_ce(), key.expiry.map_or(0, |e| e.num_days_from_ce()));
            if let (Some(e), Some((f, ..))) = (known.get(&(date, expiry, source)), &old) {
                let mut bytes = vec![0; e.len as usize];
                f.seek_read_exact(&mut bytes, e.at)?;
                return Ok(Some((*e, bytes, false)));
            }
            let Some(bytes) = source::pack(key, places)? else { return Ok(None) };
            let day = Day::from_vec(bytes.clone())?;
            let packed = small::encode(&day)?;
            ensure!(small::decode(&packed)?.bytes() == bytes, "{key}: unpacking does not give back the same prices");
            Ok(Some((Entry { at: 0, len: u32::try_from(packed.len())?, ticks: day.ticks() as u32, date, expiry, source }, packed, true)))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    let new = days.iter().filter(|d| d.2).count();
    let same = new == 0 && old.as_ref().is_some_and(|o| o.1.len() == days.len());
    if days.is_empty() || same {
        return Ok((0, days.len(), fs::metadata(&path).map_or(0, |m| m.len())));
    }
    drop(old);
    fs::create_dir_all(dir)?;
    let tmp = path.with_extension("tmp");
    let mut f = std::io::BufWriter::new(File::create(&tmp)?);
    f.write_all(&MAGIC)?;
    let mut at = 8;
    for (e, bytes, _) in &mut days {
        e.at = at;
        at += bytes.len() as u64;
        f.write_all(bytes)?;
    }
    let table: Vec<Entry> = days.iter().map(|d| d.0).collect();
    let table: &[u8] = bytemuck::cast_slice(&table);
    f.write_all(table)?;
    f.write_all(bytemuck::bytes_of(&[at, days.len() as u64]))?;
    f.write_all(blake3::hash(table).as_bytes())?;
    f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    fs::rename(&tmp, &path)?;
    Ok((new, days.len(), at + (table.len() + FOOT) as u64))
}

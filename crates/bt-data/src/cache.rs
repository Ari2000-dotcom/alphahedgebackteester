//! Packed days on disk. The operating system keeps recently used ones in RAM, because they are memory-mapped.

use crate::catalog::{Catalog, Place};
use crate::key::DayKey;
use crate::day::{Day, VERSION};
use crate::source;
use anyhow::{Context, Result};
use memmap2::Mmap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

pub struct Cache {
    dir: PathBuf,
    check_hash: bool,
}

pub struct Loaded {
    pub day: Day,
    /// False when the day had to be built from MarketDB.
    pub hit: bool,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), check_hash: true }
    }

    /// Skips the checksum on loading. Sizes and tables are still checked.
    pub fn without_checksum(mut self) -> Self {
        self.check_hash = false;
        self
    }

    /// None if MarketDB has no ticks for this day.
    pub fn load(&self, catalog: &Catalog, key: &DayKey) -> Result<Option<Loaded>> {
        let places = catalog.places(key).with_context(|| format!("{key} is not in MarketDB"))?;
        let path = self.path(key, places);
        match self.open(&path) {
            Ok(Some(day)) => return Ok(Some(Loaded { day, hit: true })),
            Ok(None) => {}
            // Damaged: remove and rebuild. If it cannot be removed, the rebuilt copy is used from memory.
            Err(_) => drop(fs::remove_file(&path)),
        }
        let Some(bytes) = source::pack(key, places)? else { return Ok(None) };
        store(&path, &bytes).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(Some(Loaded { day: Day::from_vec(bytes)?, hit: false }))
    }

    /// The name changes when the source file or the format changes, so an old copy is never read.
    fn path(&self, key: &DayKey, places: &[Place]) -> PathBuf {
        let mut h = blake3::Hasher::new();
        h.update(&VERSION.to_le_bytes());
        for p in places {
            h.update(p.file.path.to_string_lossy().as_bytes());
            h.update(&p.file.len.to_le_bytes());
            h.update(&p.file.modified_ns.to_le_bytes());
        }
        let id = &h.finalize().to_hex()[..16];
        let expiry = key.expiry.map_or(String::new(), |e| format!("_{e}"));
        self.dir.join(&key.underlying).join(key.kind.folder()).join(format!("{}{expiry}.{id}.day", key.date))
    }

    fn open(&self, path: &Path) -> Result<Option<Day>> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        // SAFETY: finished cache files are never modified, only replaced by a new name or deleted, and Windows
        // refuses to truncate a mapped file.
        let day = Day::from_map(unsafe { Mmap::map(&file)? }, self.check_hash)?;
        touch(path, &file);
        Ok(Some(day))
    }

    /// Deletes the least recently used files until the cache fits. Returns (files, bytes) removed.
    pub fn trim(&self, max_bytes: u64) -> Result<(usize, u64)> {
        let mut files = Vec::new();
        list(&self.dir, &mut files)?;
        let now = SystemTime::now();
        let mut total = 0;
        files.retain(|(path, len, used)| {
            let leftover = path.extension().is_some_and(|e| e == "tmp")
                && now.duration_since(*used).is_ok_and(|age| age > Duration::from_secs(3600));
            if leftover && fs::remove_file(path).is_ok() {
                return false;
            }
            total += len;
            path.extension().is_some_and(|e| e == "day" || e == "zst")
        });
        files.sort_by_key(|f| f.2);
        let (mut count, mut freed) = (0, 0);
        for (path, len, _) in files {
            if total - freed <= max_bytes {
                break;
            }
            // A file in use cannot be deleted on Windows; the next one is tried instead.
            if fs::remove_file(&path).is_ok() {
                count += 1;
                freed += len;
            }
        }
        Ok((count, freed))
    }
}

/// Marks the file as used, at most once an hour. Failing only affects which file is removed first.
fn touch(path: &Path, file: &File) {
    let old = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if old.is_some_and(|age| age > Duration::from_secs(3600)) {
        if let Ok(f) = File::options().write(true).open(path) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

/// Writes under a temporary name and renames, so a half-written file is never visible.
fn store(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(path.parent().context("no folder")?)?;
    let tmp = path.with_extension(format!("{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let written = File::create(&tmp).and_then(|mut f| f.write_all(bytes)).and_then(|()| fs::rename(&tmp, path));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        // Another worker may have stored the same day first and be using it.
        if !path.exists() {
            return Err(e.into());
        }
    }
    Ok(())
}

fn list(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            list(&entry.path(), out)?;
        } else {
            let m = entry.metadata()?;
            out.push((entry.path(), m.len(), m.modified()?));
        }
    }
    Ok(())
}

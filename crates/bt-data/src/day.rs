//! One trading day of one expiry, laid out so it can be used straight from a memory-mapped file.
//!
//! File: header (128 bytes) | contracts | prices i32 | seconds u16 | block low i32 | block high i32
//! Every section starts on a 64-byte boundary. Numbers are little-endian.

use anyhow::{ensure, Context, Result};
use bytemuck::{Pod, Zeroable};
use chrono::{Datelike, NaiveDate};
#[cfg(feature = "local")]
use memmap2::Mmap;
use std::ops::Range;

/// Ticks per block. Each block stores its low and high, so a price search can skip whole blocks.
pub const BLOCK: usize = 256;
const MAGIC: [u8; 8] = *b"BTDAY\0\0\0";
pub(crate) const VERSION: u32 = 1;

#[cfg(target_endian = "big")]
compile_error!("the packed format is little-endian");

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    Call = 0,
    Put = 1,
    /// Spot or futures: a single price series with strike 0.
    Underlying = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Header {
    magic: [u8; 8],
    version: u32,
    contracts: u32,
    ticks: u32,
    blocks: u32,
    base_sec: u32,
    date: i32,
    expiry: i32,
    block_size: u32,
    reserved: [u8; 24],
    hash: [u8; 32],
    reserved2: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct RawContract {
    pub strike: i32,
    pub side: u32,
    pub start: u32,
    pub len: u32,
    pub block: u32,
    pub pad: u32,
}

const HEADER: usize = size_of::<Header>();
const _: () = assert!(HEADER == 128 && size_of::<RawContract>() == 24);

fn align(n: usize) -> usize {
    n.next_multiple_of(64)
}

struct Layout {
    contracts: Range<usize>,
    prices: Range<usize>,
    secs: Range<usize>,
    low: Range<usize>,
    high: Range<usize>,
}

impl Layout {
    fn new(contracts: usize, ticks: usize, blocks: usize) -> Self {
        let next = |after: usize, bytes: usize| align(after)..align(after) + bytes;
        let contracts = next(HEADER, contracts * size_of::<RawContract>());
        let prices = next(contracts.end, ticks * 4);
        let secs = next(prices.end, ticks * 2);
        let low = next(secs.end, blocks * 4);
        let high = next(low.end, blocks * 4);
        Self { contracts, prices, secs, low, high }
    }
}

/// Ticks collected from the source, before packing.
#[derive(Default)]
pub(crate) struct Ticks {
    pub strike: Vec<i32>,
    pub side: Vec<Side>,
    /// Seconds since midnight, India time.
    pub sec: Vec<u32>,
    pub paise: Vec<i32>,
}

impl Ticks {
    fn key(&self, i: usize) -> (i32, Side, u32) {
        (self.strike[i], self.side[i], self.sec[i])
    }

    /// Orders by contract, then time. Ticks in the same second keep their recorded order.
    fn sort(&mut self) {
        if (1..self.sec.len()).all(|i| self.key(i - 1) <= self.key(i)) {
            return;
        }
        let mut order: Vec<usize> = (0..self.sec.len()).collect();
        order.sort_by_key(|&i| self.key(i));
        self.strike = order.iter().map(|&i| self.strike[i]).collect();
        self.side = order.iter().map(|&i| self.side[i]).collect();
        self.paise = order.iter().map(|&i| self.paise[i]).collect();
        self.sec = order.iter().map(|&i| self.sec[i]).collect();
    }

    pub fn pack(mut self, date: NaiveDate, expiry: Option<NaiveDate>) -> Result<Vec<u8>> {
        let n = self.sec.len();
        ensure!(n > 0, "no ticks to pack");
        ensure!(self.strike.len() == n && self.side.len() == n && self.paise.len() == n, "columns differ in length");
        self.sort();

        let base = *self.sec.iter().min().expect("not empty");
        let secs = self
            .sec
            .iter()
            .map(|&s| u16::try_from(s - base).ok().context("day covers more than 18 hours"))
            .collect::<Result<Vec<u16>>>()?;

        let (mut contracts, mut low, mut high) = (Vec::new(), Vec::new(), Vec::new());
        let mut start = 0;
        while start < n {
            let id = (self.strike[start], self.side[start]);
            let len = (start..n).take_while(|&i| (self.strike[i], self.side[i]) == id).count();
            contracts.push(RawContract {
                strike: id.0,
                side: id.1 as u32,
                start: u32::try_from(start)?,
                len: u32::try_from(len)?,
                block: u32::try_from(low.len())?,
                pad: 0,
            });
            for block in self.paise[start..start + len].chunks(BLOCK) {
                low.push(*block.iter().min().expect("chunks are not empty"));
                high.push(*block.iter().max().expect("chunks are not empty"));
            }
            start += len;
        }

        let at = Layout::new(contracts.len(), n, low.len());
        let mut out = vec![0u8; at.high.end];
        out[at.contracts].copy_from_slice(bytemuck::cast_slice(&contracts));
        out[at.prices].copy_from_slice(bytemuck::cast_slice(&self.paise));
        out[at.secs].copy_from_slice(bytemuck::cast_slice(&secs));
        out[at.low].copy_from_slice(bytemuck::cast_slice(&low));
        out[at.high].copy_from_slice(bytemuck::cast_slice(&high));
        let mut header = Header {
            magic: MAGIC,
            version: VERSION,
            contracts: u32::try_from(contracts.len())?,
            ticks: u32::try_from(n)?,
            blocks: u32::try_from(low.len())?,
            base_sec: base,
            date: date.num_days_from_ce(),
            expiry: expiry.map_or(0, |e| e.num_days_from_ce()),
            block_size: BLOCK as u32,
            reserved: [0; 24],
            hash: [0; 32],
            reserved2: [0; 32],
        };
        header.hash = checksum(&header, &out[HEADER..]);
        out[..HEADER].copy_from_slice(bytemuck::bytes_of(&header));
        Ok(out)
    }
}

/// Covers the header too (with the hash field blank), so any changed byte is noticed.
fn checksum(header: &Header, body: &[u8]) -> [u8; 32] {
    let blank = Header { hash: [0; 32], ..*header };
    let mut h = blake3::Hasher::new();
    h.update(bytemuck::bytes_of(&blank));
    h.update(body);
    *h.finalize().as_bytes()
}

enum Bytes {
    #[cfg(feature = "local")]
    Mapped(Mmap),
    /// u64 storage keeps the buffer aligned for the i32 columns.
    Owned(Vec<u64>, usize),
}

impl Bytes {
    fn get(&self) -> &[u8] {
        match self {
            #[cfg(feature = "local")]
            Bytes::Mapped(m) => m,
            Bytes::Owned(v, len) => &bytemuck::cast_slice(v)[..*len],
        }
    }
}

pub struct Day {
    bytes: Bytes,
    header: Header,
    at: Layout,
}

impl Day {
    /// Builds a day from (strike, side, seconds since midnight, paise). Meant for tests and small samples.
    pub fn from_ticks(date: NaiveDate, expiry: Option<NaiveDate>, ticks: &[(i32, Side, u32, i32)]) -> Result<Self> {
        let mut t = Ticks::default();
        for &(strike, side, sec, paise) in ticks {
            t.strike.push(strike);
            t.side.push(side);
            t.sec.push(sec);
            t.paise.push(paise);
        }
        Self::from_vec(t.pack(date, expiry)?)
    }

    pub fn from_vec(v: Vec<u8>) -> Result<Self> {
        let mut words = vec![0u64; v.len().div_ceil(8)];
        bytemuck::cast_slice_mut(&mut words)[..v.len()].copy_from_slice(&v);
        Self::open(Bytes::Owned(words, v.len()), false)
    }

    /// Makes a day in place from its header. `fill` gets the number of contracts and ticks, then the columns: contracts,
    /// prices, seconds, block lows, block highs. The checksum in the header proves that the result is right.
    #[allow(clippy::type_complexity)]
    pub(crate) fn rebuild(
        header: &[u8],
        fill: impl FnOnce(usize, usize, &mut [RawContract], &mut [i32], &mut [u16], &mut [i32], &mut [i32]) -> Result<()>,
    ) -> Result<Self> {
        let h: Header = bytemuck::pod_read_unaligned(header);
        ensure!(h.magic == MAGIC && h.ticks < 1 << 28 && h.contracts <= h.ticks && h.blocks <= h.ticks, "not a packed day");
        let (contracts, ticks) = (h.contracts as usize, h.ticks as usize);
        let at = Layout::new(contracts, ticks, h.blocks as usize);
        let len = at.high.end;
        let mut words = vec![0u64; len.div_ceil(8)];
        let all: &mut [u8] = bytemuck::cast_slice_mut(&mut words);
        all[..HEADER].copy_from_slice(header);
        let (table, rest) = all.split_at_mut(at.prices.start);
        let (prices, rest) = rest.split_at_mut(at.secs.start - at.prices.start);
        let (secs, rest) = rest.split_at_mut(at.low.start - at.secs.start);
        let (low, high) = rest.split_at_mut(at.high.start - at.low.start);
        fill(
            contracts,
            ticks,
            bytemuck::cast_slice_mut(&mut table[at.contracts.clone()]),
            bytemuck::cast_slice_mut(&mut prices[..at.prices.len()]),
            bytemuck::cast_slice_mut(&mut secs[..at.secs.len()]),
            bytemuck::cast_slice_mut(&mut low[..at.low.len()]),
            bytemuck::cast_slice_mut(&mut high[..at.high.len()]),
        )?;
        Self::open(Bytes::Owned(words, len), true)
    }

    #[cfg(feature = "local")]
    pub(crate) fn bytes(&self) -> &[u8] {
        self.bytes.get()
    }

    #[cfg(feature = "local")]
    pub(crate) fn header_bytes(&self) -> &[u8] {
        &self.bytes.get()[..HEADER]
    }

    #[cfg(feature = "local")]
    pub(crate) fn from_map(m: Mmap, check_hash: bool) -> Result<Self> {
        Self::open(Bytes::Mapped(m), check_hash)
    }

    fn open(bytes: Bytes, check_hash: bool) -> Result<Self> {
        let all = bytes.get();
        ensure!(all.len() >= HEADER, "file is too short");
        let header: Header = bytemuck::pod_read_unaligned(&all[..HEADER]);
        ensure!(header.magic == MAGIC, "not a packed day");
        ensure!(header.version == VERSION && header.block_size == BLOCK as u32, "different format version");
        let at = Layout::new(header.contracts as usize, header.ticks as usize, header.blocks as usize);
        ensure!(all.len() == at.high.end, "file length does not match its header");
        if check_hash {
            ensure!(checksum(&header, &all[HEADER..]) == header.hash, "checksum does not match");
        }
        let day = Self { bytes, header, at };
        // Every range is checked once here, so the accessors below cannot go out of bounds later.
        let (mut tick, mut block) = (0u64, 0u64);
        for c in day.raw() {
            ensure!(c.start as u64 == tick && c.block as u64 == block && c.len > 0 && c.side <= 2, "bad contract table");
            tick += c.len as u64;
            block += (c.len as u64).div_ceil(BLOCK as u64);
        }
        ensure!(tick == header.ticks as u64 && block == header.blocks as u64, "bad contract table");
        ensure!(day.raw().windows(2).all(|w| (w[0].strike, w[0].side) < (w[1].strike, w[1].side)), "contracts out of order");
        Ok(day)
    }

    fn raw(&self) -> &[RawContract] {
        self.column(&self.at.contracts)
    }

    fn column<T: Pod>(&self, r: &Range<usize>) -> &[T] {
        bytemuck::cast_slice(&self.bytes.get()[r.clone()])
    }

    pub fn date(&self) -> NaiveDate {
        NaiveDate::from_num_days_from_ce_opt(self.header.date).unwrap_or_default()
    }

    pub fn expiry(&self) -> Option<NaiveDate> {
        (self.header.expiry != 0).then(|| NaiveDate::from_num_days_from_ce_opt(self.header.expiry)).flatten()
    }

    pub fn ticks(&self) -> usize {
        self.header.ticks as usize
    }

    pub fn byte_len(&self) -> usize {
        self.bytes.get().len()
    }

    pub fn contracts(&self) -> impl ExactSizeIterator<Item = Contract<'_>> + '_ {
        self.raw().iter().map(|c| self.view(c))
    }

    pub fn contract(&self, strike: i32, side: Side) -> Option<Contract<'_>> {
        let raw = self.raw();
        let i = raw.binary_search_by_key(&(strike, side as u32), |c| (c.strike, c.side)).ok()?;
        Some(self.view(&raw[i]))
    }

    /// The only series of a spot or futures day.
    pub fn underlying(&self) -> Option<Contract<'_>> {
        self.contract(0, Side::Underlying)
    }

    fn view(&self, c: &RawContract) -> Contract<'_> {
        let ticks = c.start as usize..(c.start + c.len) as usize;
        let blocks = c.block as usize..c.block as usize + (c.len as usize).div_ceil(BLOCK);
        Contract {
            strike: c.strike,
            side: [Side::Call, Side::Put, Side::Underlying][c.side as usize],
            base: self.header.base_sec,
            paise: &self.column(&self.at.prices)[ticks.clone()],
            secs: &self.column(&self.at.secs)[ticks],
            low: &self.column(&self.at.low)[blocks.clone()],
            high: &self.column(&self.at.high)[blocks],
        }
    }
}

/// Every tick of one contract on one day, in time order.
#[derive(Clone, Copy)]
pub struct Contract<'a> {
    pub strike: i32,
    pub side: Side,
    /// Prices in paise.
    pub paise: &'a [i32],
    base: u32,
    pub(crate) secs: &'a [u16],
    low: &'a [i32],
    high: &'a [i32],
}

impl Contract<'_> {
    pub fn len(&self) -> usize {
        self.paise.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paise.is_empty()
    }

    /// Seconds since midnight, India time.
    pub fn sec(&self, i: usize) -> u32 {
        self.base + self.secs[i] as u32
    }

    /// Index of the first tick at or after `sec`; `len()` if there is none.
    pub fn at_or_after(&self, sec: u32) -> usize {
        self.secs.partition_point(|&s| self.base + (s as u32) < sec)
    }

    /// Index of the last tick at or before `sec`.
    pub fn last_at(&self, sec: u32) -> Option<usize> {
        self.secs.partition_point(|&s| self.base + s as u32 <= sec).checked_sub(1)
    }

    /// First tick in `range` priced at or below `lower`, or at or above `upper`.
    pub fn first_outside(&self, range: Range<usize>, lower: i32, upper: i32) -> Option<usize> {
        let end = range.end.min(self.len());
        let mut i = range.start;
        while i < end {
            let b = i / BLOCK;
            let stop = ((b + 1) * BLOCK).min(end);
            if self.low[b] <= lower || self.high[b] >= upper {
                if let Some(k) = self.paise[i..stop].iter().position(|&p| p <= lower || p >= upper) {
                    return Some(i + k);
                }
            }
            i = stop;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, 1, day).unwrap()
    }

    fn sample(n: usize) -> Ticks {
        let mut t = Ticks::default();
        for side in [Side::Call, Side::Put] {
            let mut x = 12345u64;
            for i in 0..n {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                t.strike.push(22000);
                t.side.push(side);
                t.sec.push(33300 + (i / 3) as u32);
                t.paise.push(10_000 + ((x >> 40) % 5_000) as i32);
            }
        }
        t
    }

    #[test]
    fn unsorted_input_is_sorted_and_same_second_order_is_kept() {
        let t = Ticks {
            strike: vec![200, 100, 100, 100],
            side: vec![Side::Call, Side::Put, Side::Call, Side::Call],
            sec: vec![50, 60, 70, 70],
            paise: vec![1, 2, 9, 3],
        };
        let day = Day::from_vec(t.pack(d(1), Some(d(2))).unwrap()).unwrap();
        assert_eq!((day.date(), day.expiry(), day.ticks()), (d(1), Some(d(2)), 4));
        let c = day.contract(100, Side::Call).unwrap();
        assert_eq!((c.paise, c.sec(0)), (&[9, 3][..], 70));
        assert_eq!(day.contract(200, Side::Call).unwrap().sec(0), 50);
        assert!(day.contract(200, Side::Put).is_none());
    }

    #[test]
    fn evening_session_fits() {
        let t = Ticks { strike: vec![0; 2], side: vec![Side::Underlying; 2], sec: vec![65_700, 69_300], paise: vec![5, 6] };
        let day = Day::from_vec(t.pack(d(1), None).unwrap()).unwrap();
        assert_eq!(day.underlying().unwrap().sec(1), 69_300);
        assert_eq!(day.expiry(), None);
    }

    #[test]
    fn block_search_equals_plain_search() {
        let day = Day::from_vec(sample(2_000).pack(d(1), None).unwrap()).unwrap();
        for c in day.contracts() {
            for (lower, upper) in [(0, 99_999), (10_002, 99_999), (0, 14_997), (10_010, 14_990), (12_000, 12_001)] {
                for start in [0, 1, 255, 256, 257, 1_000, 1_999, 2_000, 5_000] {
                    for end in [0, 256, 1_001, 2_000, 9_999] {
                        let plain = (start..end.min(c.len())).find(|&i| c.paise[i] <= lower || c.paise[i] >= upper);
                        assert_eq!(c.first_outside(start..end, lower, upper), plain);
                    }
                }
            }
        }
    }

    #[test]
    fn time_lookup() {
        let day = Day::from_vec(sample(9).pack(d(1), None).unwrap()).unwrap();
        let c = day.contract(22000, Side::Put).unwrap();
        assert_eq!((c.at_or_after(33301), c.last_at(33301)), (3, Some(5)));
        assert_eq!((c.at_or_after(40000), c.last_at(33299)), (9, None));
    }

    #[test]
    fn any_changed_byte_is_noticed() {
        let good = sample(300).pack(d(1), None).unwrap();
        for at in (0..good.len()).step_by(97) {
            let mut bad = good.clone();
            bad[at] ^= 1;
            let mut words = vec![0u64; bad.len().div_ceil(8)];
            bytemuck::cast_slice_mut(&mut words)[..bad.len()].copy_from_slice(&bad);
            assert!(Day::open(Bytes::Owned(words, bad.len()), true).is_err(), "byte {at}");
        }
        assert!(Day::from_vec(good[..good.len() - 1].to_vec()).is_err());
    }
}

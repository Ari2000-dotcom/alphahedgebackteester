//! A day made as small as possible, for storing on the server and sending to users. Nothing is lost: unpacking gives
//! back exactly the bytes that were packed, which the day's own checksum proves every time.
//!
//! Prices and times are stored as the change from the tick before. Most changes fit in one byte; 255 marks one that
//! does not, and its value follows in a separate list. All of it is then compressed with zstd.

use crate::day::{Day, RawContract, BLOCK};
use anyhow::{ensure, Context, Result};

const MAGIC: u32 = 0x3144_5442; // "BTD1"
const HEAD: usize = 16;
/// Slow to pack (about a second a day), but as fast to unpack as any other level.
#[cfg(feature = "local")]
const LEVEL: i32 = 19;
/// No real day comes near this. It stops a damaged file from asking for all memory.
const MAX: u64 = 1 << 30;

#[cfg(feature = "local")]
fn zigzag(x: i32) -> u32 {
    ((x << 1) ^ (x >> 31)) as u32
}

fn unzigzag(x: u32) -> i32 {
    (x >> 1) as i32 ^ -((x & 1) as i32)
}

#[cfg(feature = "local")]
fn split(values: impl Iterator<Item = u32>, small: &mut Vec<u8>, large: &mut Vec<u32>) {
    for v in values {
        small.push(v.min(255) as u8);
        if v >= 255 {
            large.push(v);
        }
    }
}

#[cfg(feature = "local")]
pub fn encode(day: &Day) -> Result<Vec<u8>> {
    // Option prices move in steps of 5 paise, so counting in steps gives smaller numbers.
    let unit = if day.contracts().all(|c| c.paise.iter().all(|p| p % 5 == 0)) { 5 } else { 1 };
    let (mut prices, mut secs, mut large) = (Vec::new(), Vec::new(), Vec::new());
    for c in day.contracts() {
        let mut last = 0;
        split(c.paise.iter().map(|&p| zigzag(p / unit - std::mem::replace(&mut last, p / unit))), &mut prices, &mut large);
    }
    let large_prices = large.len();
    for c in day.contracts() {
        let mut last = 0;
        split(c.secs.iter().map(|&s| (s - std::mem::replace(&mut last, s)) as u32), &mut secs, &mut large);
    }
    let table: Vec<[i32; 3]> = day.contracts().map(|c| (c.strike, c.side as i32, c.paise.len() as i32)).map(|(a, b, c)| [a, b, c]).collect();
    let mut out = Vec::with_capacity(HEAD + 128 + day.ticks() * 2 + large.len() * 4 + table.len() * 12);
    for n in [MAGIC, unit as u32, large_prices as u32, large.len() as u32] {
        out.extend(n.to_le_bytes());
    }
    out.extend(day.header_bytes());
    out.extend(bytemuck::cast_slice::<_, u8>(&table));
    out.extend(&prices);
    out.extend(&secs);
    out.extend(bytemuck::cast_slice::<_, u8>(&large));
    Ok(zstd::bulk::compress(&out, LEVEL)?)
}

#[cfg(feature = "local")]
fn unzip(packed: &[u8]) -> Result<Vec<u8>> {
    let size = zstd::zstd_safe::get_frame_content_size(packed).ok().flatten().context("not a stored day")?;
    ensure!(size < MAX, "not a stored day");
    Ok(zstd::bulk::decompress(packed, size as usize)?)
}

/// In a browser, where the C library is not available.
#[cfg(not(feature = "local"))]
fn unzip(packed: &[u8]) -> Result<Vec<u8>> {
    let mut d = ruzstd::decoding::FrameDecoder::new();
    let mut rest = packed;
    d.init(&mut rest).map_err(|_| anyhow::anyhow!("not a stored day"))?;
    let size = d.content_size();
    ensure!(size > 0 && size < MAX, "not a stored day");
    let mut out = vec![0; size as usize];
    let n = d.decode_all(packed, &mut out).map_err(|_| anyhow::anyhow!("not a stored day"))?;
    ensure!(n == out.len(), "not a stored day");
    Ok(out)
}

pub fn decode(packed: &[u8]) -> Result<Day> {
    let all = unzip(packed)?;
    let mut rest = &all[..];
    let mut take = |n: usize| -> Result<&[u8]> {
        let (a, b) = rest.split_at_checked(n).context("a stored day is too short")?;
        rest = b;
        Ok(a)
    };
    let head: [u32; 4] = bytemuck::pod_read_unaligned(take(HEAD)?);
    ensure!(head[0] == MAGIC, "different version of stored days");
    let unit = head[1] as i32;
    Day::rebuild(take(128)?, |contracts, ticks, table, prices, secs, low, high| {
        let lens: Vec<[i32; 3]> = take(contracts * 12)?.chunks_exact(12).map(bytemuck::pod_read_unaligned).collect();
        let (price_steps, sec_steps) = (take(ticks)?, take(ticks)?);
        let large: Vec<u32> = take(head[3] as usize * 4)?.chunks_exact(4).map(bytemuck::pod_read_unaligned).collect();
        let (large_prices, large_secs) = large.split_at_checked(head[2] as usize).context("bad stored day")?;
        let (mut large_prices, mut large_secs) = (large_prices.iter(), large_secs.iter());
        let (mut start, mut block) = (0, 0);
        for (raw, [strike, side, len]) in table.iter_mut().zip(lens) {
            let end = start + usize::try_from(len)?;
            ensure!(end <= ticks && end > start, "bad stored day");
            *raw = RawContract { strike, side: side as u32, start: start as u32, len: len as u32, block: block as u32, pad: 0 };
            let (mut price, mut sec) = (0i32, 0u32);
            for (from, to) in price_steps[start..end].chunks(BLOCK).zip(prices[start..end].chunks_mut(BLOCK)) {
                let (mut lo, mut hi) = (i32::MAX, i32::MIN);
                for (s, p) in from.iter().zip(to) {
                    let step = if *s < 255 { *s as u32 } else { *large_prices.next().context("bad stored day")? };
                    price = price.wrapping_add(unzigzag(step));
                    *p = price.wrapping_mul(unit);
                    (lo, hi) = (lo.min(*p), hi.max(*p));
                }
                *low.get_mut(block).context("bad stored day")? = lo;
                *high.get_mut(block).context("bad stored day")? = hi;
                block += 1;
            }
            for (s, t) in sec_steps[start..end].iter().zip(&mut secs[start..end]) {
                sec = sec.wrapping_add(if *s < 255 { *s as u32 } else { *large_secs.next().context("bad stored day")? });
                *t = sec as u16;
            }
            start = end;
        }
        Ok(())
    })
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::*;
    use crate::day::Side;

    #[test]
    fn exact_and_damage_is_noticed() {
        let date = "2024-03-05".parse().unwrap();
        for odd in [0, 1] {
            // Jumps in price and time that do not fit in a byte, several blocks, and prices that are not steps of 5.
            let mut ticks = Vec::new();
            for (strike, side) in [(22000, Side::Call), (22000, Side::Put), (22100, Side::Call)] {
                for i in 0..700u32 {
                    ticks.push((strike, side, 33300 + i * 7 + if i > 300 { 9000 } else { 0 }, 5 * ((i as i32 * 7919) % 90001 + 1) + odd));
                }
            }
            let day = Day::from_ticks(date, Some(date), &ticks).unwrap();
            let small = encode(&day).unwrap();
            assert!(decode(&small).unwrap().bytes() == day.bytes());
            for at in (0..small.len()).step_by(37) {
                let mut bad = small.clone();
                bad[at] ^= 4;
                assert!(decode(&bad).map_or(true, |d| d.bytes() == day.bytes()));
            }
            assert!(decode(&small[..small.len() / 2]).is_err() && decode(&[]).is_err());
        }
    }
}

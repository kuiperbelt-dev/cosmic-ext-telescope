//! Reads one value out of a binary property list from the network.
//!
//! A list may name the same object any number of times, so building all of it could take memory
//! without end from a few hundred bytes. Only the outermost dictionary is looked at here.

use super::wire::Cursor;

const TRAILER: usize = 32;
/// Entries looked at; the Mac's answer has a handful.
const MOST_ENTRIES: usize = 256;

fn number(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let value = bytes.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
    usize::try_from(value).ok()
}

struct List<'a> {
    objects: &'a [u8],
    /// Where each object is, `offset_size` bytes each.
    table: &'a [u8],
    offset_size: usize,
    ref_size: usize,
}

impl<'a> List<'a> {
    /// The kind of object `i` (its marker's high half), its count, and what follows.
    fn object(&self, i: usize) -> Option<(u8, usize, Cursor<'a>)> {
        let mut table = Cursor::at(self.table, i.checked_mul(self.offset_size)?);
        let mut c = Cursor::at(self.objects, number(table.take(self.offset_size)?)?);
        let marker = c.u8()?;
        let mut count = usize::from(marker & 0x0f);
        if count == 0x0f {
            // An integer object holds a longer count.
            let size = c.u8()?;
            if !(0x10..=0x13).contains(&size) {
                return None;
            }
            count = number(c.take(1 << (size & 3))?)?;
        }
        Some((marker >> 4, count, c))
    }
}

/// The data under `key` in the outermost dictionary of `plist`, which ends with its trailer.
pub fn data<'a>(plist: &'a [u8], key: &str) -> Option<&'a [u8]> {
    const DATA: u8 = 4;
    const ASCII: u8 = 5;
    const DICTIONARY: u8 = 13;

    let (body, trailer) = plist.split_at_checked(plist.len().checked_sub(TRAILER)?)?;
    let (offset_size, ref_size) = (usize::from(trailer[6]), usize::from(trailer[7]));
    let top = number(&trailer[16..24])?;
    let (objects, table) = body.split_at_checked(number(&trailer[24..32])?)?;
    let list = List {
        objects,
        table,
        offset_size,
        ref_size,
    };
    let (DICTIONARY, count, mut c) = list.object(top)? else {
        return None;
    };
    let refs = count.checked_mul(list.ref_size)?;
    let (mut keys, mut values) = (Cursor::new(c.take(refs)?), Cursor::new(c.take(refs)?));
    for _ in 0..count.min(MOST_ENTRIES) {
        let name = number(keys.take(list.ref_size)?)?;
        let value = number(values.take(list.ref_size)?)?;
        let Some((ASCII, length, mut c)) = list.object(name) else {
            continue;
        };
        if c.take(length) == Some(key.as_bytes()) {
            let (DATA, length, mut c) = list.object(value)? else {
                return None;
            };
            return c.take(length);
        }
    }
    None
}

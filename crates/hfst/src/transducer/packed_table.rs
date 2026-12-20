//! Tables that stay in the bytes they were read from.
//!
//! An optimized-lookup archive is almost all table, already laid out as the
//! lookup reads it. Decoding each table into a vector of entries makes a second
//! copy as large as the archive, and growing that vector without trusting the
//! header's count holds up to twice that while it grows. A [`PackedTable`]
//! keeps the archive's bytes instead and decodes an entry each time one is read.

use std::io::{BufRead, Read};
use std::marker::PhantomData;
use std::sync::Arc;

use super::TableEntry;

/// A table of `T` entries laid out as on disk, in bytes it may share with the
/// archive it was read from.
// [spec:hfst:req:table-residency.archive-tables]
pub(crate) struct PackedTable<T> {
    bytes: Arc<Vec<u8>>,
    start: usize,
    len: usize,
    entry: PhantomData<fn() -> T>,
}

impl<T: TableEntry> PackedTable<T> {
    /// `entries`, packed into bytes of their own.
    pub(crate) fn from_entries(entries: impl ExactSizeIterator<Item = T>) -> Self {
        let len = entries.len();
        let mut bytes = Vec::with_capacity(len * T::SIZE);
        for entry in entries {
            entry.pack(&mut bytes);
        }
        debug_assert_eq!(bytes.len(), len * T::SIZE);
        PackedTable {
            bytes: Arc::new(bytes),
            start: 0,
            len,
            entry: PhantomData,
        }
    }

    /// The entry at `i`, or `None` past the end of the table.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<T> {
        if i >= self.len {
            return None;
        }
        let at = self.start + i * T::SIZE;
        self.bytes.get(at..at + T::SIZE).map(T::from_bytes)
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The entries in order, each decoded as it is reached.
    pub(crate) fn iter(&self) -> impl Iterator<Item = T> + '_ {
        (0..self.len).map(|i| self.get(i).expect("every index below len is in the bytes"))
    }

    /// Whether the table sits in the buffer that starts at `buffer`.
    #[cfg(test)]
    pub(crate) fn is_in(&self, buffer: *const u8) -> bool {
        std::ptr::eq(self.bytes.as_ptr(), buffer)
    }
}

/// A reader over an archive's bytes that hands its tables out as
/// [`PackedTable`]s in those bytes, and reads everything else as any reader
/// does.
pub(crate) struct SharedBytesReader {
    bytes: Arc<Vec<u8>>,
    position: usize,
}

impl SharedBytesReader {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        SharedBytesReader {
            bytes: Arc::new(bytes),
            position: 0,
        }
    }

    /// The next `count` entries, as a table in the archive's bytes, or `None`
    /// when the bytes end first. Nothing is allocated, so a count a corrupt
    /// header inflates costs nothing before the length check turns it down.
    // [spec:hfst:req:table-residency.untrusted-size-fields]
    pub(crate) fn table<T: TableEntry>(&mut self, count: usize) -> Option<PackedTable<T>> {
        let end = count
            .checked_mul(T::SIZE)?
            .checked_add(self.position)
            .filter(|end| *end <= self.bytes.len())?;
        let table = PackedTable {
            bytes: Arc::clone(&self.bytes),
            start: self.position,
            len: count,
            entry: PhantomData,
        };
        self.position = end;
        Some(table)
    }

    fn rest(&self) -> &[u8] {
        self.bytes.get(self.position..).unwrap_or_default()
    }
}

impl Read for SharedBytesReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.rest().read(buf)?;
        self.position += n;
        Ok(n)
    }
}

impl BufRead for SharedBytesReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        Ok(self.rest())
    }

    fn consume(&mut self, amount: usize) {
        self.position = (self.position + amount).min(self.bytes.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transducer::TransitionW;

    fn entries() -> Vec<TransitionW> {
        vec![
            TransitionW::new_values(1, 2, 3, 0.5),
            TransitionW::new_values(4, 5, 6, -1.25),
        ]
    }

    fn written(entries: &[TransitionW]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for entry in entries {
            entry.write(&mut bytes, true);
        }
        bytes
    }

    fn fields(t: &TransitionW) -> (u16, u16, u32, f32) {
        (
            t.get_input_symbol(),
            t.get_output_symbol(),
            t.get_target(),
            t.get_weight(),
        )
    }

    // [spec:hfst:req:table-residency.archive-tables/test]
    #[test]
    fn tables_read_from_shared_bytes_stay_in_them() {
        let mut bytes = b"head".to_vec();
        bytes.extend(written(&entries()));
        bytes.extend(b"tail");
        let mut reader = SharedBytesReader::new(bytes);
        let mut head = [0u8; 4];
        reader.read_exact(&mut head).expect("four bytes");
        let table = reader.table::<TransitionW>(2).expect("two entries");
        assert!(Arc::ptr_eq(&table.bytes, &reader.bytes));
        let read: Vec<_> = table.iter().map(|t| fields(&t)).collect();
        let expected: Vec<_> = entries().iter().map(fields).collect();
        assert_eq!(read, expected);
        assert!(table.get(2).is_none());
        assert_eq!(reader.fill_buf().expect("the tail"), b"tail");
    }

    // [spec:hfst:req:table-residency.untrusted-size-fields/test]
    #[test]
    fn a_count_past_the_bytes_reads_no_table() {
        let mut reader = SharedBytesReader::new(written(&entries()));
        assert!(reader.table::<TransitionW>(3).is_none());
        assert!(reader.table::<TransitionW>(usize::MAX).is_none());
        assert!(reader.table::<TransitionW>(2).is_some());
    }

    // [spec:hfst:req:table-residency.archive-tables/test]
    #[test]
    fn packed_entries_are_laid_out_as_written() {
        let table = PackedTable::from_entries(entries().into_iter());
        assert_eq!(table.bytes.as_slice(), written(&entries()).as_slice());
        assert_eq!(table.len(), 2);
    }
}

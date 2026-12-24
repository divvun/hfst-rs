//! The bytes of a pmatch archive, and the tables read out of them in place.

use std::io::BufRead;
use std::marker::PhantomData;

use bytes::Bytes;

use crate::transducer::{TableEntry, TransitionTableIndex};

/// A transducer table as an archive holds it, each entry decoded as it is read.
///
/// The bytes are a window onto the archive, shared with whatever else reads it,
/// or a table's own. An entry has no alignment, on disk or here, so a table can
/// lie anywhere in a memory map.
// [spec:hfst:req:table-residency.in-place]
pub(crate) struct EntryTable<T> {
    bytes: Bytes,
    entry: PhantomData<T>,
}

impl<T: TableEntry> EntryTable<T> {
    fn new(bytes: Bytes) -> Self {
        EntryTable {
            bytes,
            entry: PhantomData,
        }
    }

    /// The table holding `entries`, encoded.
    pub(crate) fn of(entries: &[T], write: impl Fn(&T, &mut Vec<u8>)) -> Self {
        let mut bytes = Vec::with_capacity(entries.len() * T::SIZE);
        for entry in entries {
            write(entry, &mut bytes);
        }
        Self::new(bytes.into())
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len() / T::SIZE
    }

    #[inline]
    pub(crate) fn get(&self, i: TransitionTableIndex) -> Option<T> {
        let start = (i as usize).checked_mul(T::SIZE)?;
        let entry = self.bytes.get(start..start.checked_add(T::SIZE)?)?;
        Some(T::from_bytes(entry))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = T> {
        self.bytes.chunks_exact(T::SIZE).map(T::from_bytes)
    }
}

/// An archive being read: a stream, whose tables have to be copied out of it,
/// or bytes to share.
pub(crate) trait Archive: BufRead {
    /// The next `len` bytes, or `None` when the archive ends before them.
    fn take(&mut self, len: usize) -> Option<Bytes>;

    /// Everything from here to the end.
    fn rest(&mut self) -> std::io::Result<Bytes>;
}

/// The next table of `archive`, which its header says has `len` entries.
pub(crate) fn read_table<T: TableEntry>(
    archive: &mut dyn Archive,
    len: TransitionTableIndex,
) -> Option<EntryTable<T>> {
    let bytes = archive.take((len as usize).checked_mul(T::SIZE)?)?;
    Some(EntryTable::new(bytes))
}

/// An archive whose bytes are shared by everything read out of it.
// [spec:hfst:req:table-residency.in-place]
type Shared = bytes::buf::Reader<Bytes>;

impl Archive for Shared {
    fn take(&mut self, len: usize) -> Option<Bytes> {
        let rest = self.get_mut();
        (len <= rest.len()).then(|| rest.split_to(len))
    }

    fn rest(&mut self) -> std::io::Result<Bytes> {
        Ok(std::mem::take(self.get_mut()))
    }
}

pub(crate) struct Streamed<'a>(pub(crate) &'a mut dyn BufRead);

impl std::io::Read for Streamed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl BufRead for Streamed<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.0.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.0.consume(amount);
    }
}

impl Archive for Streamed<'_> {
    // [spec:hfst:req:table-residency.untrusted-size-fields]
    // [spec:hfst:req:table-residency.single-copy-load]
    fn take(&mut self, len: usize) -> Option<Bytes> {
        // 'len' comes from a header field that may claim anything, so the
        // allocation keeps to what has been read, a batch ahead at most.
        const BATCH: usize = 1 << 20;
        let mut bytes = Vec::new();
        while bytes.len() < len {
            let start = bytes.len();
            bytes.resize(len.min(start + BATCH), 0);
            self.0.read_exact(&mut bytes[start..]).ok()?;
        }
        // Growing without knowing where it ends leaves up to twice the bytes.
        bytes.shrink_to_fit();
        Some(bytes.into())
    }

    fn rest(&mut self) -> std::io::Result<Bytes> {
        let mut bytes = Vec::new();
        self.0.read_to_end(&mut bytes)?;
        bytes.shrink_to_fit();
        Ok(bytes.into())
    }
}

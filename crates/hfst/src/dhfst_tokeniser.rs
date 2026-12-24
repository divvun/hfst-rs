//! DHFST tokenisers (type 3): a pmatch archive whose states borrow the arcs
//! they repeat from rows they share. Authored greenfield against
//! `docs/spec/port/back-ends/dhfst/dhfst.md`. [`crate::pmatch_core`] reads
//! them, and [`crate::dhfst_tokeniser_writer`] writes them out of an
//! optimized-lookup archive.
//!
//! A tokeniser asks a state for one thing: its arcs on one input symbol, in
//! their order. So that is what a state stores, borrows or blocks here. An
//! entry, four bytes, stands for all the arcs of a state on a symbol; a state
//! has entries of its own, and a row that answers for the symbols it has none
//! for. The arcs behind an entry are never split or merged, which is what
//! keeps them in the order the archive had them.

use std::ops::Range;

use bytes::Bytes;

use crate::dhfst::{corrupt, parse_symbols, u16_at, u32_at, u64_at};
use crate::dhfst_header::{DhfstType, parse_sections};
use crate::pmatch::{ArcTables, NetTables, PmatchTransducer};
use crate::transducer::{SymbolNumber, TransitionW, Weight};

/// Bytes per `STAT` record.
pub const STATE_LEN: usize = 8;
/// Bytes per `ARCS` record.
pub const ARC_LEN: usize = 12;
/// Bytes per `GRPS` record.
pub const GROUP_LEN: usize = 8;
/// The first field of a `STAT` record that points into `OWNS`: this for a
/// state that is not final, and [`STATE_FINAL`] for one that is.
pub const STATE_PLAIN: u16 = 0xFFFF;
pub const STATE_FINAL: u16 = 0xFFFE;
/// The most symbols a tokeniser can have: the two numbers above are no
/// symbol's.
pub const MAX_SYMBOLS: u32 = STATE_FINAL as u32;
/// The row of a state that borrows from none.
pub const NO_ROW: u32 = u32::MAX;
/// The entry for no arcs. As one of a state's own entries it blocks its row's.
pub const NO_ARCS: u32 = u32::MAX;
/// Set in an entry for one arc that writes the symbol it reads, at no weight:
/// the other bits are its target.
pub const COPY_ARC: u32 = 1 << 31;

/// Section tags. An upper-case tag is critical, a lower-case one ancillary.
// [spec:hfst:def:dhfst.tokeniser-layout]
pub mod tag {
    /// symbol table
    pub const SYMS: [u8; 4] = *b"SYMS";
    /// the archive's properties
    pub const PROP: [u8; 4] = *b"PROP";
    /// the nets: their names and start states
    pub const NETS: [u8; 4] = *b"NETS";
    /// the symbols some arc reads
    pub const READ: [u8; 4] = *b"READ";
    /// the states
    pub const STAT: [u8; 4] = *b"STAT";
    /// the entries of states with other than one
    pub const OWNS: [u8; 4] = *b"OWNS";
    /// the rows states borrow from
    pub const ROWS: [u8; 4] = *b"ROWS";
    /// arcs
    pub const ARCS: [u8; 4] = *b"ARCS";
    /// runs of arcs on one symbol
    pub const GRPS: [u8; 4] = *b"GRPS";
    /// the net that undoes a composition on the left
    pub const UNCL: [u8; 4] = *b"UNCL";
    /// the net that undoes a composition on the right
    pub const UNCR: [u8; 4] = *b"UNCR";
    /// provenance, as JSON
    pub const META: [u8; 4] = *b"meta";
}

const KNOWN: [[u8; 4]; 11] = [
    tag::SYMS,
    tag::PROP,
    tag::NETS,
    tag::READ,
    tag::STAT,
    tag::OWNS,
    tag::ROWS,
    tag::ARCS,
    tag::GRPS,
    tag::UNCL,
    tag::UNCR,
];

/// The column of a symbol no row has arcs on.
pub const NO_COLUMN: u16 = u16::MAX;

/// A state with its record read, to be asked for its arcs on several symbols.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TokeniserState {
    /// Arcs on one symbol alone.
    One { symbol: SymbolNumber, entry: u32 },
    /// Entries of its own, their symbols at `symbols` in `OWNS`, and a row.
    Many {
        symbols: usize,
        count: usize,
        row: u32,
        is_final: bool,
    },
}

/// Arcs of one state on one symbol, still to be walked.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TokeniserArcs {
    Copy { symbol: SymbolNumber, target: u32 },
    Listed { next: u32, left: u32 },
}

impl TokeniserArcs {
    pub(crate) const NONE: TokeniserArcs = TokeniserArcs::Listed { next: 0, left: 0 };
}

/// The tables of a tokeniser, read where they lie. They hold the states of
/// all its nets.
// [spec:hfst:req:table-residency.in-place]
#[derive(Clone)]
pub(crate) struct TokeniserTables {
    states: Bytes,
    owns: Bytes,
    /// The column of every symbol in `rows`.
    columns: Bytes,
    /// An entry for each row and column, row by row.
    rows: Bytes,
    row_len: usize,
    arcs: Bytes,
    groups: Bytes,
    single_arcs: u32,
}

impl TokeniserTables {
    pub(crate) fn state_count(&self) -> u32 {
        (self.states.len() / STATE_LEN) as u32
    }

    /// The entry of a state for `symbol`: its own if it has one, else its
    /// row's.
    // [spec:hfst:sem:dhfst.tokeniser-reader]
    #[inline(always)]
    fn entry(&self, state: TokeniserState, symbol: SymbolNumber) -> u32 {
        match state {
            TokeniserState::One { symbol: own, entry } if own == symbol => entry,
            TokeniserState::One { .. } => NO_ARCS,
            TokeniserState::Many {
                symbols,
                count,
                row,
                ..
            } => {
                let own = &self.owns[symbols..symbols + 2 * count];
                if let Some(k) = position(own, symbol) {
                    u32_at(&self.owns, entries_after(symbols, count) + 4 * k)
                } else if row == NO_ROW {
                    NO_ARCS
                } else {
                    self.row_entry(row, symbol)
                }
            }
        }
    }

    #[inline(always)]
    fn row_entry(&self, row: u32, symbol: SymbolNumber) -> u32 {
        // A match can ask for a symbol it has made up, which is numbered past
        // the alphabet's.
        let (columns, _) = self.columns.as_chunks::<2>();
        match columns.get(symbol as usize) {
            Some(&column) if u16::from_le_bytes(column) != NO_COLUMN => {
                let column = usize::from(u16::from_le_bytes(column));
                u32_at(&self.rows, 4 * (self.row_len * row as usize + column))
            }
            _ => NO_ARCS,
        }
    }
}

/// A net of a tokeniser, in the tables that hold the states of all its nets.
// [spec:hfst:sem:dhfst.tokeniser-runtime]
pub(crate) struct TokeniserNet {
    pub(crate) tables: TokeniserTables,
    pub(crate) start: u32,
}

// A match asks for several of these for every symbol of a text at every state
// it comes to. Called rather than inlined, they make it a tenth slower.
impl ArcTables for TokeniserNet {
    type State = TokeniserState;
    type Arcs = TokeniserArcs;

    fn of(net: &PmatchTransducer) -> &Self {
        match &net.tables {
            NetTables::Tokeniser(net) => net,
            NetTables::Optimized(_) => {
                unreachable!("the nets of a DHFST tokeniser are all in its tables")
            }
        }
    }

    #[inline(always)]
    fn start(&self) -> u32 {
        self.start
    }

    // [spec:hfst:sem:dhfst.tokeniser-reader]
    #[inline(always)]
    fn open(&self, state: u32) -> TokeniserState {
        let record = u64_at(&self.tables.states, STATE_LEN * state as usize);
        let (kind, value) = (record as u16, (record >> 32) as u32);
        if kind < STATE_FINAL {
            return TokeniserState::One {
                symbol: kind,
                entry: value,
            };
        }
        let at = 4 * value as usize;
        let is_final = kind == STATE_FINAL;
        TokeniserState::Many {
            symbols: at + if is_final { 8 } else { 4 },
            count: usize::from((record >> 16) as u16),
            row: u32_at(&self.tables.owns, at),
            is_final,
        }
    }

    /// The final weight of an opened state, if it is final.
    #[inline(always)]
    fn final_weight(&self, state: TokeniserState) -> Option<Weight> {
        match state {
            TokeniserState::Many {
                symbols,
                is_final: true,
                ..
            } => Some(f32::from_bits(u32_at(&self.tables.owns, symbols - 4))),
            TokeniserState::One { .. } | TokeniserState::Many { .. } => None,
        }
    }

    /// The arcs of an opened state on `symbol`, in their order.
    // [spec:hfst:sem:dhfst.tokeniser-reader]
    #[inline(always)]
    fn arcs(&self, state: TokeniserState, symbol: SymbolNumber) -> TokeniserArcs {
        let entry = self.tables.entry(state, symbol);
        if entry == NO_ARCS {
            TokeniserArcs::NONE
        } else if entry & COPY_ARC != 0 {
            TokeniserArcs::Copy {
                symbol,
                target: entry & !COPY_ARC,
            }
        } else if entry < self.tables.single_arcs {
            TokeniserArcs::Listed {
                next: entry,
                left: 1,
            }
        } else {
            let at = GROUP_LEN * (entry - self.tables.single_arcs) as usize;
            TokeniserArcs::Listed {
                next: u32_at(&self.tables.groups, at),
                left: u32_at(&self.tables.groups, at + 4),
            }
        }
    }

    #[inline(always)]
    fn next(&self, arcs: &mut TokeniserArcs) -> Option<TransitionW> {
        match arcs {
            TokeniserArcs::Copy { symbol, target } => {
                let arc = TransitionW::new_values(*symbol, *symbol, *target, 0.0);
                *arcs = TokeniserArcs::NONE;
                Some(arc)
            }
            TokeniserArcs::Listed { left: 0, .. } => None,
            TokeniserArcs::Listed { next, left } => {
                let at = ARC_LEN * *next as usize;
                *next += 1;
                *left -= 1;
                Some(TransitionW::new_values(
                    u16_at(&self.tables.arcs, at),
                    u16_at(&self.tables.arcs, at + 2),
                    u32_at(&self.tables.arcs, at + 4),
                    f32::from_bits(u32_at(&self.tables.arcs, at + 8)),
                ))
            }
        }
    }
}

/// Where the entries of a state start whose `count` symbols start at
/// `symbols`: at the next multiple of four.
fn entries_after(symbols: usize, count: usize) -> usize {
    (symbols + 2 * count).next_multiple_of(4)
}

/// Where `symbol` is among sorted symbols.
#[inline(always)]
fn position(symbols: &[u8], symbol: SymbolNumber) -> Option<usize> {
    /// Up to here, reading them all is faster than searching.
    const SCANNED: usize = 16;
    if symbol == 0 {
        return symbols.starts_with(&[0, 0]).then_some(0);
    }
    let at = |k: usize| u16::from_le_bytes([symbols[2 * k], symbols[2 * k + 1]]);
    if symbols.len() <= 2 * SCANNED {
        let symbol = symbol.to_le_bytes();
        return symbols.as_chunks().0.iter().position(|own| *own == symbol);
    }
    let (mut low, mut high) = (0, symbols.len() / 2);
    while low < high {
        let middle = low.midpoint(high);
        match at(middle).cmp(&symbol) {
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Equal => return Some(middle),
            std::cmp::Ordering::Greater => high = middle,
        }
    }
    None
}

pub(crate) struct Tokeniser {
    pub(crate) symbols: Vec<String>,
    /// The archive's properties, as an HFST3 header gives them.
    pub(crate) properties: Vec<(String, String)>,
    /// Every net's name and start state, the first being the top level.
    pub(crate) nets: Vec<(String, u32)>,
    /// Whether some arc of the archive reads each symbol.
    pub(crate) read: Vec<bool>,
    pub(crate) tables: TokeniserTables,
    /// The optimized-lookup nets that undo a composition, left and right.
    pub(crate) uncompose: [Option<Bytes>; 2],
}

// [spec:hfst:def:dhfst.tokeniser-reader]
// [spec:hfst:sem:dhfst.tokeniser-reader]
/// Reads the tokeniser in `bytes`, checking everything a run over it relies
/// on.
pub(crate) fn parse(bytes: &Bytes) -> crate::error::Result<Tokeniser> {
    let b: &[u8] = bytes;
    let sections = parse_sections(b, DhfstType::Tokeniser, &KNOWN)?;
    let optional = |tag: [u8; 4]| {
        (sections.iter())
            .find(|(t, _, _)| *t == tag)
            .map(|&(_, start, end)| start..end)
    };
    let section = |tag: [u8; 4]| {
        optional(tag).ok_or_else(|| {
            corrupt(format!(
                "there is no {} section",
                String::from_utf8_lossy(&tag)
            ))
        })
    };
    let syms = section(tag::SYMS)?;
    let symbols = parse_symbols(b, (syms.start, syms.end), MAX_SYMBOLS)?;
    let read = parse_read(&b[section(tag::READ)?], symbols.len())?;
    let states = counted(bytes, section(tag::STAT)?, STATE_LEN, "STAT")?;
    let (columns, rows, row_len) = parse_rows(bytes, section(tag::ROWS)?, symbols.len())?;
    let owns = counted(bytes, section(tag::OWNS)?, 4, "OWNS")?;
    let groups = counted(bytes, section(tag::GRPS)?, GROUP_LEN, "GRPS")?;
    let arcs = section(tag::ARCS)?;
    if arcs.len() < 8 {
        return Err(corrupt("ARCS is truncated"));
    }
    let single_arcs = u32_at(b, arcs.start + 4);
    let arcs = records(bytes, arcs, ARC_LEN, "ARCS")?;
    let tables = TokeniserTables {
        states,
        owns,
        columns,
        rows,
        row_len,
        arcs,
        groups,
        single_arcs,
    };
    Check {
        tables: &tables,
        symbols: symbols.len() as u32,
        states: tables.state_count(),
    }
    .run()?;
    let nets = parse_nets(&b[section(tag::NETS)?], tables.state_count())?;
    Ok(Tokeniser {
        symbols,
        properties: parse_properties(&b[section(tag::PROP)?])?,
        nets,
        read,
        tables,
        uncompose: [tag::UNCL, tag::UNCR].map(|tag| optional(tag).map(|at| bytes.slice(at))),
    })
}

/// The records of a section that is a `u32` count, a `u32` for the caller,
/// and that many records of `size` bytes.
fn records(
    bytes: &Bytes,
    at: Range<usize>,
    size: usize,
    name: &str,
) -> crate::error::Result<Bytes> {
    if at.len() < 8 {
        return Err(corrupt(format!("{name} is truncated")));
    }
    let count = u32_at(bytes, at.start) as usize;
    if count.checked_mul(size) != Some(at.len() - 8) {
        return Err(corrupt(format!(
            "{name} holds {} bytes, which is not {count} records of {size}",
            at.len() - 8
        )));
    }
    Ok(bytes.slice(at.start + 8..at.end))
}

/// [`records`] whose second `u32` is zero.
fn counted(
    bytes: &Bytes,
    at: Range<usize>,
    size: usize,
    name: &str,
) -> crate::error::Result<Bytes> {
    let start = at.start;
    let records = records(bytes, at, size, name)?;
    if u32_at(bytes, start + 4) != 0 {
        return Err(corrupt(format!(
            "{name} has a reserved field that is not 0"
        )));
    }
    Ok(records)
}

/// `ROWS`: `u32 rows; u32 row_len; u16 columns[symbols]`, zeros to a multiple
/// of 4, and `u32 entries[rows * row_len]`. Answers the columns, the entries
/// and `row_len`.
fn parse_rows(
    bytes: &Bytes,
    at: Range<usize>,
    symbols: usize,
) -> crate::error::Result<(Bytes, Bytes, usize)> {
    let columns = at.start + 8;
    let entries = entries_after(columns, symbols);
    if entries > at.end {
        return Err(corrupt("ROWS is truncated"));
    }
    let (count, row_len) = (u32_at(bytes, at.start), u32_at(bytes, at.start + 4));
    let len = (count as usize)
        .checked_mul(row_len as usize)
        .and_then(|cells| cells.checked_mul(4));
    if len != Some(at.end - entries) {
        return Err(corrupt(format!(
            "ROWS holds {} bytes, which is not {count} rows of {row_len} entries",
            at.end - entries
        )));
    }
    let columns = bytes.slice(columns..columns + 2 * symbols);
    let known = |column: &[u8; 2]| {
        let column = u16::from_le_bytes(*column);
        column == NO_COLUMN || u32::from(column) < row_len
    };
    if !columns.as_chunks().0.iter().all(known) {
        return Err(corrupt("a symbol has a column that ROWS does not have"));
    }
    Ok((columns, bytes.slice(entries..at.end), row_len as usize))
}

/// `READ`: a bit for each symbol, in bytes.
fn parse_read(b: &[u8], symbols: usize) -> crate::error::Result<Vec<bool>> {
    if b.len() != symbols.div_ceil(8) {
        return Err(corrupt(format!(
            "READ is {} bytes for {symbols} symbols",
            b.len()
        )));
    }
    Ok((0..symbols).map(|s| b[s / 8] >> (s % 8) & 1 == 1).collect())
}

/// `PROP`: names and values, each ending with a NUL.
fn parse_properties(b: &[u8]) -> crate::error::Result<Vec<(String, String)>> {
    let Some(texts) = b.strip_suffix(b"\0") else {
        return if b.is_empty() {
            Ok(Vec::new())
        } else {
            Err(corrupt("PROP does not end with a NUL"))
        };
    };
    let texts = std::str::from_utf8(texts).map_err(|_| corrupt("PROP is not UTF-8"))?;
    let mut texts = texts.split('\0').map(str::to_string);
    let mut properties = Vec::new();
    while let Some(name) = texts.next() {
        let value = (texts.next())
            .ok_or_else(|| corrupt(format!("the property {name} has no value in PROP")))?;
        properties.push((name, value));
    }
    Ok(properties)
}

/// `NETS`: `u32 n; u32 starts[n]`, then the names, each ending with a NUL.
fn parse_nets(b: &[u8], states: u32) -> crate::error::Result<Vec<(String, u32)>> {
    if b.len() < 4 {
        return Err(corrupt("NETS is truncated"));
    }
    let count = u32_at(b, 0) as usize;
    let names = (count.checked_mul(4))
        .and_then(|len| b.get(len.checked_add(4)?..))
        .ok_or_else(|| corrupt("NETS is truncated"))?;
    let names: Vec<&[u8]> = names.split_inclusive(|&byte| byte == 0).collect();
    if count == 0 || names.len() != count {
        return Err(corrupt(format!(
            "NETS has {} names for {count} nets",
            names.len()
        )));
    }
    let net = |(k, name): (usize, &[u8])| {
        let start = u32_at(b, 4 + 4 * k);
        if start >= states {
            return Err(corrupt(format!(
                "net {k} starts at state {start} of {states}"
            )));
        }
        (name.strip_suffix(b"\0"))
            .and_then(|name| String::from_utf8(name.to_vec()).ok())
            .map(|name| (name, start))
            .ok_or_else(|| corrupt(format!("the name of net {k} is not NUL-terminated UTF-8")))
    };
    names.into_iter().enumerate().map(net).collect()
}

/// The checks that let a run read the tables without any.
struct Check<'a> {
    tables: &'a TokeniserTables,
    symbols: u32,
    states: u32,
}

impl Check<'_> {
    fn run(&self) -> crate::error::Result<()> {
        if self.states == 0 || self.states > COPY_ARC - 1 {
            return Err(corrupt(format!("{} states is out of range", self.states)));
        }
        self.arcs()?;
        self.rows()?;
        (0..self.states).try_for_each(|state| self.state(state))
    }

    fn arcs(&self) -> crate::error::Result<()> {
        let t = self.tables;
        let count = t.arcs.len() / ARC_LEN;
        if t.single_arcs as usize > count || t.single_arcs >= COPY_ARC {
            return Err(corrupt(format!(
                "{} arcs of {count} are said to stand alone",
                t.single_arcs
            )));
        }
        for (k, arc) in t.arcs.as_chunks::<ARC_LEN>().0.iter().enumerate() {
            let symbols = u32::from(u16_at(arc, 0).max(u16_at(arc, 2)));
            if symbols >= self.symbols || u32_at(arc, 4) >= self.states {
                return Err(corrupt(format!(
                    "arc {k} has a symbol or target that does not exist"
                )));
            }
        }
        for (k, group) in t.groups.as_chunks::<GROUP_LEN>().0.iter().enumerate() {
            let end = u32_at(group, 0).checked_add(u32_at(group, 4));
            if u32_at(group, 4) == 0 || end.is_none_or(|end| end as usize > count) {
                return Err(corrupt(format!("group {k} holds arcs that do not exist")));
            }
        }
        Ok(())
    }

    fn entry(&self, entry: [u8; 4], what: impl Fn() -> String) -> crate::error::Result<()> {
        let entry = u32::from_le_bytes(entry);
        let t = self.tables;
        let groups = (t.groups.len() / GROUP_LEN) as u64;
        let known = if entry & COPY_ARC != 0 {
            entry == NO_ARCS || entry & !COPY_ARC < self.states
        } else {
            u64::from(entry) < u64::from(t.single_arcs) + groups
        };
        if known {
            Ok(())
        } else {
            Err(corrupt(format!(
                "{} has the entry {entry:#x}, which stands for nothing",
                what()
            )))
        }
    }

    fn rows(&self) -> crate::error::Result<()> {
        (self.tables.rows.as_chunks().0.iter().enumerate())
            .try_for_each(|(k, entry)| self.entry(*entry, || format!("row entry {k}")))
    }

    fn state(&self, q: u32) -> crate::error::Result<()> {
        let t = self.tables;
        let record = &t.states[STATE_LEN * q as usize..][..STATE_LEN];
        let (kind, count) = (u16_at(record, 0), u16_at(record, 2) as usize);
        let what = || format!("state {q}");
        if kind != STATE_PLAIN && kind != STATE_FINAL {
            if u32::from(kind) >= self.symbols || count != 0 {
                return Err(corrupt(format!("state {q} has a malformed record")));
            }
            return self.entry(u32_at(record, 4).to_le_bytes(), what);
        }
        let past_the_end = || corrupt(format!("state {q} has entries past the last one"));
        let position = u32_at(record, 4) as usize;
        if position >= t.owns.len() / 4 {
            return Err(past_the_end());
        }
        let head = 4 * position;
        let symbols = head + if kind == STATE_FINAL { 8 } else { 4 };
        let entries = entries_after(symbols, count);
        if entries + 4 * count > t.owns.len() {
            return Err(past_the_end());
        }
        let row = u32_at(&t.owns, head);
        let rows = t.rows.len().checked_div(4 * t.row_len).unwrap_or(0);
        if row != NO_ROW && row as usize >= rows {
            return Err(corrupt(format!(
                "state {q} borrows from row {row}, which does not exist"
            )));
        }
        let mut next = 0u32;
        for symbol in t.owns[symbols..symbols + 2 * count].as_chunks().0 {
            let symbol = u32::from(u16::from_le_bytes(*symbol));
            if symbol < next || symbol >= self.symbols {
                return Err(corrupt(format!(
                    "state {q} has symbols that do not exist or are out of order"
                )));
            }
            next = symbol + 1;
        }
        (t.owns[entries..entries + 4 * count].as_chunks().0.iter())
            .try_for_each(|entry| self.entry(*entry, what))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tokeniser of two nets, whose three states between them have every
    /// kind of record.
    fn file() -> Vec<u8> {
        let words = |words: &[u32]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        let symbols = ["@_EPSILON_SYMBOL_@", "a", "b", "c", "d"].map(str::to_string);
        let to = |state: u32| COPY_ARC | state;
        let arc = |input: u32, output: u32, target: u32| [input | output << 16, target, 0];
        let sections = [
            (tag::SYMS, crate::dhfst_writer::symbols_section(&symbols)),
            (tag::PROP, b"need-separators\0off\0".to_vec()),
            (
                tag::NETS,
                [words(&[2, 0, 2]), b"TOP\0Net\0".to_vec()].concat(),
            ),
            (tag::READ, vec![0b1_1110]),
            // A final state with entries for a (none) and d and row 0; a state
            // with one entry, for b; and one with no entries of its own.
            (
                tag::STAT,
                words(&[3, 0, 2 << 16 | 0xFFFE, 0, 2, 0, 0xFFFF, 5]),
            ),
            (
                tag::OWNS,
                words(&[6, 0, 0, 1.5f32.to_bits(), 1 | 4 << 16, NO_ARCS, 1, 0]),
            ),
            // Columns for a and c.
            (
                tag::ROWS,
                words(&[1, 2, 0xFFFF, 0xFFFF | 1 << 16, 0xFFFF, to(1), to(2)]),
            ),
            (
                tag::ARCS,
                [
                    words(&[3, 1]),
                    words(&arc(2, 3, 2)),
                    words(&arc(4, 1, 0)),
                    words(&arc(4, 2, 1)),
                ]
                .concat(),
            ),
            (tag::GRPS, words(&[1, 0, 1, 2])),
        ];
        crate::dhfst_header::assemble(DhfstType::Tokeniser, &sections)
    }

    fn parsed(file: Vec<u8>) -> crate::error::Result<Tokeniser> {
        parse(&Bytes::from(file))
    }

    /// Every arc of a state on every symbol, those past the alphabet too, as
    /// (symbol, output, target).
    fn arcs(net: &TokeniserNet, state: u32) -> Vec<(u16, u16, u32)> {
        let state = net.open(state);
        let mut found = Vec::new();
        for symbol in (0..200).chain([u16::MAX]) {
            let mut arcs = net.arcs(state, symbol);
            while let Some(arc) = net.next(&mut arcs) {
                found.push((symbol, arc.get_output_symbol(), arc.get_target()));
            }
        }
        found
    }

    // [spec:hfst:sem:dhfst.tokeniser-reader/test]
    #[test]
    fn states_answer_from_entries_then_rows() -> Result<(), String> {
        #[derive(Debug, PartialEq)]
        struct Read {
            nets: Vec<(String, u32)>,
            properties: Vec<(String, String)>,
            read: Vec<bool>,
            arcs: Vec<Vec<(u16, u16, u32)>>,
            weights: Vec<Option<f32>>,
        }
        fn as_written(found: crate::error::Result<Read>) -> Result<(), String> {
            let Read {
                nets,
                properties,
                read,
                arcs,
                weights,
            } = found.map_err(|e| e.to_string())?;
            if nets != [("TOP".into(), 0), ("Net".into(), 2)]
                || properties != [("need-separators".into(), "off".into())]
                || read != [false, true, true, true, true]
            {
                return Err(format!("{nets:?}, {properties:?}, {read:?}"));
            }
            // In state 0, a is blocked, c is the row's, and d has two arcs in
            // their order.
            let expected = [
                vec![(3, 3, 2), (4, 1, 0), (4, 2, 1)],
                vec![(2, 3, 2)],
                vec![(1, 1, 1), (3, 3, 2)],
            ];
            if arcs != expected || weights != [Some(1.5), None, None] {
                return Err(format!("{arcs:?}, {weights:?}"));
            }
            Ok(())
        }
        fn step() -> crate::error::Result<Read> {
            let Tokeniser {
                nets,
                properties,
                read,
                tables,
                ..
            } = parsed(file())?;
            let net = TokeniserNet { tables, start: 0 };
            Ok(Read {
                nets,
                properties,
                read,
                arcs: (0..3).map(|state| arcs(&net, state)).collect(),
                weights: (0..3)
                    .map(|state| net.final_weight(net.open(state)))
                    .collect(),
            })
        }
        as_written(step())
    }

    // [spec:hfst:sem:dhfst.tokeniser-reader/test]
    #[test]
    fn what_parses_answers_for_every_state() -> Result<(), String> {
        /// How many of the files made by changing one byte were refused, and
        /// which of those cut short were not. The others are asked for every
        /// arc of every state, which must not panic.
        struct Broken {
            changed: usize,
            refused: usize,
            read_though_cut: Vec<usize>,
        }
        fn mostly_refused(
            Broken {
                changed,
                refused,
                read_though_cut,
            }: Broken,
        ) -> Result<(), String> {
            if 5 * refused < 2 * changed || !read_though_cut.is_empty() {
                return Err(format!(
                    "{refused} of {changed} refused, and cut to {read_though_cut:?} read"
                ));
            }
            Ok(())
        }
        fn step() -> Broken {
            let whole = file();
            let mut refused = 0;
            for at in 0..whole.len() {
                for bits in 1..=u8::MAX {
                    let mut bytes = whole.clone();
                    bytes[at] ^= bits;
                    match parsed(bytes) {
                        Ok(read) => {
                            let (tables, start) = (read.tables, 0);
                            let net = TokeniserNet { tables, start };
                            for state in 0..net.tables.state_count() {
                                arcs(&net, state);
                                net.final_weight(net.open(state));
                            }
                        }
                        Err(_) => refused += 1,
                    }
                }
            }
            Broken {
                changed: 255 * whole.len(),
                refused,
                read_though_cut: (0..whole.len())
                    .filter(|end| parsed(whole[..*end].to_vec()).is_ok())
                    .collect(),
            }
        }
        mostly_refused(step())
    }
}

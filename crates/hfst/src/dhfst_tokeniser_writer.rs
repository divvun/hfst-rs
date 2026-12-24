//! Writes a pmatch archive as a DHFST tokeniser ([`crate::dhfst_tokeniser`]).
//!
//! The source is the archive in optimized lookup, as `hfst pmatch2fst`
//! compiles or has written it, read as a match reads it: what a state answers
//! when asked for its arcs that read nothing, and for those on each symbol.
//! Each answer becomes one entry, whole and in order, so nothing a match
//! could tell apart changes. Nothing is written unless every answer of every
//! state, read back from the bytes, is the source's.

use std::collections::{BTreeMap, HashMap};

use bytes::Bytes;

use crate::dhfst_header::{DhfstType, assemble};
use crate::dhfst_tokeniser::{
    COPY_ARC, MAX_SYMBOLS, NO_ARCS, NO_COLUMN, NO_ROW, STATE_FINAL, STATE_PLAIN, TokeniserNet,
    parse, tag,
};
use crate::dhfst_tokeniser_rows::{Row, Rows, StateEntries, choose, differences};
use crate::dhfst_writer::{
    WRITER, counted_section, in_chunks, symbols_section, verification, worker_threads,
};
use crate::pmatch::{ArcTables, OptimizedTables, PmatchAlphabet, PmatchContainer};
use crate::pmatch_compiler::ArchiveMember;
use crate::pmatch_core::PmatchCore;
use crate::transducer::{
    NO_SYMBOL_NUMBER, SymbolNumber, TRANSITION_TARGET_TABLE_START, Transducer, TransducerHeader,
    TransitionTableIndex, TransitionW, TransitionWIndex, Weight, WeightedTables,
};

fn unsupported(detail: impl std::fmt::Display) -> crate::error::Error {
    crate::err!(
        Hfst,
        format!("the archive cannot be written as a DHFST tokeniser: {detail}")
    )
}

/// The tables of a net of the source, where they are held.
#[derive(Clone, Copy)]
pub(crate) enum SourceTables<'a> {
    Read(&'a OptimizedTables),
    Compiled(&'a WeightedTables),
}

impl SourceTables<'_> {
    #[inline]
    fn index_at(self, i: TransitionTableIndex) -> Option<TransitionWIndex> {
        match self {
            SourceTables::Read(tables) => tables.index_at(i),
            SourceTables::Compiled(tables) => tables.tables().0.at(i).cloned(),
        }
    }

    #[inline]
    fn transition_at(self, i: TransitionTableIndex) -> Option<TransitionW> {
        match self {
            SourceTables::Read(tables) => tables.transition_at(i),
            SourceTables::Compiled(tables) => tables.tables().1.at(i).cloned(),
        }
    }

    fn transition_count(self) -> usize {
        match self {
            SourceTables::Read(tables) => tables.transition_count(),
            SourceTables::Compiled(tables) => tables.tables().1.as_slice().len(),
        }
    }

    fn final_weight(self, state: TransitionTableIndex) -> Option<Weight> {
        if state >= TRANSITION_TARGET_TABLE_START {
            (self.transition_at(state - TRANSITION_TARGET_TABLE_START))
                .filter(TransitionW::is_final)
                .map(|t| t.get_weight())
        } else {
            (self.index_at(state))
                .filter(TransitionWIndex::is_final)
                .map(|e| e.final_weight())
        }
    }
}

pub(crate) struct SourceNet<'a> {
    pub(crate) name: String,
    pub(crate) tables: SourceTables<'a>,
}

pub(crate) struct Source<'a> {
    pub(crate) properties: BTreeMap<String, String>,
    pub(crate) symbols: Vec<String>,
    /// Whether a match takes an arc on each symbol without reading: epsilon,
    /// the flag diacritics and the calls of nets the archive has.
    pub(crate) unread: Vec<bool>,
    /// The top level, then the others.
    pub(crate) nets: Vec<SourceNet<'a>>,
    /// The nets that undo a composition, as optimized-lookup bytes.
    pub(crate) uncompose: [Option<Vec<u8>>; 2],
}

/// Which symbols a match takes arcs on without reading, in an archive with
/// `alphabet` and nets called `nets`.
pub(crate) fn unread_symbols(alphabet: &PmatchAlphabet, nets: &[&str]) -> Vec<bool> {
    (alphabet.get_symbol_table().iter().enumerate())
        .map(|(number, symbol)| {
            number == 0
                || alphabet.is_flag_diacritic(number as SymbolNumber)
                || PmatchAlphabet::is_insertion(symbol)
                    && nets.contains(&PmatchAlphabet::name_from_insertion(symbol).as_str())
        })
        .collect()
}

/// Arcs that follow one another in a transition table.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Run {
    first: TransitionTableIndex,
    len: u32,
}

impl Source<'_> {
    /// The arcs from `first` on that a match goes through when it asks for
    /// those on `symbol`.
    // [spec:hfst:sem:dhfst.tokeniser-source]
    fn run(&self, net: usize, first: TransitionTableIndex, symbol: SymbolNumber) -> Run {
        let tables = self.nets[net].tables;
        let goes_on = |arc: &TransitionW| {
            let input = arc.get_input_symbol();
            if symbol == 0 {
                self.unread.get(input as usize) == Some(&true)
            } else {
                input == symbol
            }
        };
        let len = (first..)
            .take_while(|&i| tables.transition_at(i).as_ref().is_some_and(goes_on))
            .count();
        Run {
            first,
            len: len as u32,
        }
    }

    /// What `state` answers when asked for its arcs on `symbol`: the ones a
    /// match finds by probing the index table, or the head of a state that
    /// has no place in it.
    // [spec:hfst:sem:dhfst.tokeniser-source]
    fn arcs_on(&self, net: usize, state: TransitionTableIndex, symbol: SymbolNumber) -> Run {
        let first = if state >= TRANSITION_TARGET_TABLE_START {
            Some(state - TRANSITION_TARGET_TABLE_START + 1)
        } else {
            (self.nets[net].tables)
                .index_at(state + 1 + TransitionTableIndex::from(symbol))
                .filter(|entry| entry.get_input_symbol() == symbol)
                .map(|entry| entry.get_target() - TRANSITION_TARGET_TABLE_START)
        };
        first.map_or(Run { first: 0, len: 0 }, |first| {
            self.run(net, first, symbol)
        })
    }

    /// Hands `visit` every symbol `state` has arcs on, 0 standing for those
    /// that read nothing, in order.
    fn for_each_run(
        &self,
        net: usize,
        state: TransitionTableIndex,
        mut visit: impl FnMut(SymbolNumber, Run),
    ) {
        if state >= TRANSITION_TARGET_TABLE_START {
            let first = state - TRANSITION_TARGET_TABLE_START + 1;
            let Some(arc) = self.nets[net].tables.transition_at(first) else {
                return;
            };
            let input = arc.get_input_symbol();
            if input != NO_SYMBOL_NUMBER {
                let unread = self.unread.get(input as usize) == Some(&true);
                let symbol = if unread { 0 } else { input };
                visit(symbol, self.run(net, first, symbol));
            }
            return;
        }
        for symbol in 0..self.symbols.len() as u32 {
            let symbol = symbol as SymbolNumber;
            let run = self.arcs_on(net, state, symbol);
            if run.len > 0 {
                visit(symbol, run);
            }
        }
    }

    fn arcs(&self, net: usize, run: Run) -> impl Iterator<Item = TransitionW> {
        let tables = self.nets[net].tables;
        (run.first..run.first + run.len).filter_map(move |i| tables.transition_at(i))
    }
}

/// The states of every net, numbered from 0 as a walk from each net's start,
/// deeper states first, comes upon them.
struct Numbering {
    /// The net and the place in its tables of each state.
    states: Vec<(u32, TransitionTableIndex)>,
    /// The number of the state at each place, for each net.
    numbers: Vec<HashMap<TransitionTableIndex, u32>>,
}

impl Numbering {
    // [spec:hfst:sem:dhfst.tokeniser-source]
    fn of(source: &Source<'_>) -> crate::error::Result<Numbering> {
        let mut states = Vec::new();
        let mut numbers = Vec::new();
        for net in 0..source.nets.len() {
            let mut known: HashMap<TransitionTableIndex, u32> = HashMap::from([(0, 0)]);
            let mut waiting = vec![0];
            let mut next = Vec::new();
            while let Some(place) = waiting.pop() {
                let number = u32::try_from(states.len()).unwrap_or(u32::MAX);
                if number >= COPY_ARC - 1 {
                    return Err(unsupported("it has 2^31 states or more"));
                }
                known.insert(place, number);
                states.push((net as u32, place));
                source.for_each_run(net, place, |_, run| {
                    for arc in source.arcs(net, run) {
                        known.entry(arc.get_target()).or_insert_with(|| {
                            next.push(arc.get_target());
                            0
                        });
                    }
                });
                waiting.extend(next.drain(..).rev());
            }
            numbers.push(known);
        }
        Ok(Numbering { states, numbers })
    }

    fn number(&self, net: usize, place: TransitionTableIndex) -> u32 {
        self.numbers[net][&place]
    }
}

/// An arc as `ARCS` has it: its symbols, its target and its weight's bits.
type ArcRecord = [u32; 3];

fn arc_record(arc: &TransitionW, target: u32) -> ArcRecord {
    let symbols = u32::from(arc.get_input_symbol()) | u32::from(arc.get_output_symbol()) << 16;
    [symbols, target, arc.get_weight().to_bits()]
}

/// What entries stand for, each once. Until all are known, a run of more than
/// one arc is numbered from [`Self::GROUPS`].
#[derive(Default)]
struct Arcs {
    single: Vec<ArcRecord>,
    single_numbers: HashMap<ArcRecord, u32>,
    groups: Vec<Vec<ArcRecord>>,
    group_numbers: HashMap<Vec<ArcRecord>, u32>,
}

impl Arcs {
    const GROUPS: u32 = 1 << 30;

    // [spec:hfst:sem:dhfst.tokeniser-layout]
    fn entry(&mut self, symbol: SymbolNumber, arcs: Vec<ArcRecord>) -> crate::error::Result<u32> {
        let copy = u32::from(symbol) | u32::from(symbol) << 16;
        if let [[symbols, target, 0]] = arcs[..]
            && symbols == copy
        {
            return Ok(target | COPY_ARC);
        }
        if let [arc] = arcs[..] {
            let next = self.single.len() as u32;
            let number = *self.single_numbers.entry(arc).or_insert(next);
            if number == next {
                self.single.push(arc);
            }
        } else {
            let next = self.groups.len() as u32;
            let number = *self.group_numbers.entry(arcs.clone()).or_insert(next);
            if number == next {
                self.groups.push(arcs.clone());
            }
        }
        if self.single.len().max(self.groups.len()) >= Self::GROUPS as usize {
            return Err(unsupported("it has 2^30 different arcs or more"));
        }
        Ok(match arcs[..] {
            [arc] => self.single_numbers[&arc],
            _ => self.group_numbers[&arcs] + Self::GROUPS,
        })
    }

    /// Numbers the groups in `entries` after the single arcs, as `ARCS` and
    /// `GRPS` have them.
    fn settle(&self, entries: &mut [u32]) {
        let singles = self.single.len() as u32;
        for entry in entries {
            if *entry & COPY_ARC == 0 && *entry >= Self::GROUPS {
                *entry = *entry - Self::GROUPS + singles;
            }
        }
    }

    fn sections(&self) -> (Vec<u8>, Vec<u8>) {
        let grouped: usize = self.groups.iter().map(Vec::len).sum();
        let mut arcs = Vec::with_capacity(8 + 12 * (self.single.len() + grouped));
        let singles = self.single.len() as u32;
        push(&mut arcs, &[singles + grouped as u32, singles]);
        let mut groups = Vec::new();
        let mut first = singles;
        for group in &self.groups {
            push(&mut groups, &[first, group.len() as u32]);
            first += group.len() as u32;
        }
        for arc in self.single.iter().chain(self.groups.iter().flatten()) {
            push(&mut arcs, arc);
        }
        (arcs, counted_section(self.groups.len() as u32, &groups))
    }
}

fn push(out: &mut Vec<u8>, words: &[u32]) {
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
}

/// The record of `entries` as `OWNS` has it: the row, a final weight, the
/// symbols and the entries.
fn push_own(out: &mut Vec<u8>, row: u32, weight: Option<Weight>, own: &[(SymbolNumber, u32)]) {
    push(out, &[row]);
    if let Some(weight) = weight {
        push(out, &[weight.to_bits()]);
    }
    for (symbol, _) in own {
        out.extend_from_slice(&symbol.to_le_bytes());
    }
    out.resize(out.len().next_multiple_of(4), 0);
    for (_, entry) in own {
        push(out, &[*entry]);
    }
}

/// `STAT` and `OWNS`.
// [spec:hfst:sem:dhfst.tokeniser-layout]
fn state_sections(
    entries: &StateEntries,
    rows: &Rows,
    finals: &[Option<Weight>],
) -> crate::error::Result<(Vec<u8>, Vec<u8>)> {
    let mut states = Vec::with_capacity(8 * entries.len());
    let mut owns = Vec::new();
    for (state, weight) in finals.iter().enumerate() {
        let all = entries.of(state);
        let row = rows.of_state[state];
        if let ([symbol], [entry], None, NO_ROW) = (all.symbols, all.values, weight, row) {
            states.extend_from_slice(&symbol.to_le_bytes());
            states.extend_from_slice(&0u16.to_le_bytes());
            push(&mut states, &[*entry]);
            continue;
        }
        let mut own = Vec::new();
        if row == NO_ROW {
            own.extend(all.iter());
        } else {
            let borrowed = rows.rows[row as usize].entries();
            differences(all, borrowed, |symbol, entry| own.push((symbol, entry)));
        }
        let kind = if weight.is_some() {
            STATE_FINAL
        } else {
            STATE_PLAIN
        };
        states.extend_from_slice(&kind.to_le_bytes());
        states.extend_from_slice(&(own.len() as u16).to_le_bytes());
        let at = u32::try_from(owns.len() / 4)
            .map_err(|_| unsupported("its states' own entries take 16 GiB or more"))?;
        push(&mut states, &[at]);
        push_own(&mut owns, row, *weight, &own);
    }
    Ok((
        counted_section(entries.len() as u32, &states),
        counted_section((owns.len() / 4) as u32, &owns),
    ))
}

/// `ROWS`, with a column for each symbol some row has arcs on.
// [spec:hfst:sem:dhfst.tokeniser-layout]
fn row_section(rows: &[Row], symbols: usize) -> Vec<u8> {
    let mut columns = vec![NO_COLUMN; symbols];
    let mut used: Vec<u16> = (rows.iter())
        .flat_map(|row| row.symbols.iter().copied())
        .collect();
    used.sort_unstable();
    used.dedup();
    for (column, symbol) in used.iter().enumerate() {
        columns[*symbol as usize] = column as u16;
    }
    let mut out = Vec::with_capacity(12 + 2 * symbols + 4 * rows.len() * used.len());
    push(&mut out, &[rows.len() as u32, used.len() as u32]);
    for column in &columns {
        out.extend_from_slice(&column.to_le_bytes());
    }
    out.resize(out.len().next_multiple_of(4), 0);
    for row in rows {
        let mut cells = vec![NO_ARCS; used.len()];
        for (symbol, entry) in row.entries().iter() {
            cells[usize::from(columns[symbol as usize])] = entry;
        }
        push(&mut out, &cells);
    }
    out
}

/// `READ`: the symbols on the arcs of the source, whether or not a match can
/// come to them.
fn read_section(source: &Source<'_>) -> Vec<u8> {
    let mut read = vec![0u8; source.symbols.len().div_ceil(8)];
    for net in &source.nets {
        for i in 0..net.tables.transition_count() as TransitionTableIndex {
            let symbol = (net.tables.transition_at(i)).map(|arc| arc.get_input_symbol() as usize);
            if let Some(symbol) = symbol.filter(|s| *s < source.symbols.len()) {
                read[symbol / 8] |= 1 << (symbol % 8);
            }
        }
    }
    read
}

fn property_section(properties: &BTreeMap<String, String>) -> Vec<u8> {
    let mut out = Vec::new();
    for text in (properties.iter())
        .filter(|(name, _)| !["name", "type", "version"].contains(&name.as_str()))
        .flat_map(|(name, value)| [name, value])
    {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }
    out
}

fn net_section(source: &Source<'_>, numbering: &Numbering) -> Vec<u8> {
    let mut out = Vec::new();
    push(&mut out, &[source.nets.len() as u32]);
    for net in 0..source.nets.len() {
        push(&mut out, &[numbering.number(net, 0)]);
    }
    for net in &source.nets {
        out.extend_from_slice(net.name.as_bytes());
        out.push(0);
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct TokeniserOptions {
    /// Worker threads for the check; `0` for all cores. The bytes do not
    /// depend on it.
    pub threads: usize,
    /// What `meta` calls the source: a file's name, or nothing.
    pub source_name: String,
}

// [spec:hfst:def:dhfst.tokeniser-write]
#[derive(Clone, Debug)]
pub struct WrittenTokeniser {
    pub bytes: Vec<u8>,
    pub states: usize,
    /// Answers with arcs in them, over all states.
    pub entries: usize,
    pub rows: usize,
    pub borrowing_states: usize,
    /// Answers read back and compared, those without arcs included.
    pub answers_checked: u64,
}

impl WrittenTokeniser {
    /// What the tools print of it when asked to say more.
    pub fn report(&self) -> String {
        format!(
            "DHFST tokeniser: {} states with {} entries; {} states borrow from {} rows\n\
             checked: {} answers read back from the written bytes, all equal to the source\n\
             wrote {} bytes of DHFST\n",
            self.states,
            self.entries,
            self.borrowing_states,
            self.rows,
            self.answers_checked,
            self.bytes.len(),
        )
    }
}

// [spec:hfst:def:dhfst.tokeniser-write]
// [spec:hfst:sem:dhfst.tokeniser-write]
/// Writes `source` as a DHFST tokeniser, reads the bytes back and checks them
/// against it.
pub(crate) fn write(
    source: &Source<'_>,
    options: &TokeniserOptions,
) -> crate::error::Result<WrittenTokeniser> {
    let symbols = source.symbols.len();
    if symbols > MAX_SYMBOLS as usize {
        return Err(unsupported(format!(
            "it has {symbols} symbols, more than {MAX_SYMBOLS}"
        )));
    }
    let numbering = Numbering::of(source)?;
    let mut entries = StateEntries::default();
    let mut arcs = Arcs::default();
    let mut finals = Vec::with_capacity(numbering.states.len());
    for &(net, place) in &numbering.states {
        let net = net as usize;
        let mut own = Vec::new();
        source.for_each_run(net, place, |symbol, run| own.push((symbol, run)));
        let own: Vec<(SymbolNumber, u32)> = (own.into_iter())
            .map(|(symbol, run)| {
                let records = (source.arcs(net, run))
                    .map(|arc| arc_record(&arc, numbering.number(net, arc.get_target())))
                    .collect();
                Ok((symbol, arcs.entry(symbol, records)?))
            })
            .collect::<crate::error::Result<_>>()?;
        entries.push(own.into_iter());
        finals.push(source.nets[net].tables.final_weight(place));
    }
    if entries.total() >= u32::MAX as usize {
        return Err(unsupported("its states have 2^32 entries or more"));
    }
    arcs.settle(entries.values_mut());
    let rows = choose(&entries, symbols);
    let (stat, owns) = state_sections(&entries, &rows, &finals)?;
    let row_section = row_section(&rows.rows, symbols);
    let (arc_section, groups) = arcs.sections();
    let mut written = WrittenTokeniser {
        bytes: Vec::new(),
        states: entries.len(),
        entries: entries.total(),
        rows: rows.rows.len(),
        borrowing_states: rows.of_state.iter().filter(|row| **row != NO_ROW).count(),
        answers_checked: 0,
    };
    drop((entries, rows, arcs));

    let mut sections = vec![
        (tag::SYMS, symbols_section(&source.symbols)),
        (tag::PROP, property_section(&source.properties)),
        (tag::NETS, net_section(source, &numbering)),
        (tag::READ, read_section(source)),
        (tag::STAT, stat),
        (tag::OWNS, owns),
        (tag::ROWS, row_section),
        (tag::ARCS, arc_section),
        (tag::GRPS, groups),
    ];
    for (tag, net) in [tag::UNCL, tag::UNCR].into_iter().zip(&source.uncompose) {
        if let Some(net) = net {
            sections.push((tag, net.clone()));
        }
    }
    sections.push((tag::META, meta_section(&written, &options.source_name)?));
    let bytes = Bytes::from(assemble(DhfstType::Tokeniser, &sections));
    drop(sections);
    written.answers_checked = check(source, &numbering, &bytes, options.threads)?;
    written.bytes = bytes.into();
    Ok(written)
}

/// The `meta` section: one line of JSON, its keys in alphabetical order.
// [spec:hfst:def:dhfst.tokeniser-meta]
// [spec:hfst:sem:dhfst.tokeniser-meta]
fn meta_section(written: &WrittenTokeniser, source: &str) -> crate::error::Result<Vec<u8>> {
    let quote = |s: &str| {
        serde_json::to_string(s)
            .map_err(|e| crate::err!(Hfst, format!("cannot write the meta section: {e}")))
    };
    Ok(format!(
        "{{\"borrowing_states\":{},\"entries\":{},\"rows\":{},\"source\":{},\"states\":{},\"writer\":{}}}",
        written.borrowing_states,
        written.entries,
        written.rows,
        quote(source)?,
        written.states,
        quote(WRITER)?,
    )
    .into_bytes())
}

/// Compares every answer of every state of the file `bytes` with the
/// source's, asking both as a match does, and answers how many those are.
// [spec:hfst:sem:dhfst.tokeniser-self-check]
fn check(
    source: &Source<'_>,
    numbering: &Numbering,
    bytes: &Bytes,
    threads: usize,
) -> crate::error::Result<u64> {
    let net = TokeniserNet {
        tables: parse(bytes)?.tables,
        start: 0,
    };
    let results = in_chunks(numbering.states.len(), worker_threads(threads), |range| {
        let mut checked = 0;
        for number in range {
            checked += check_state(source, numbering, &net, number)?;
        }
        Ok(checked)
    });
    let mut checked = 0;
    for result in results {
        checked += result.map_err(verification)?;
    }
    Ok(checked)
}

fn check_state(
    source: &Source<'_>,
    numbering: &Numbering,
    written: &TokeniserNet,
    number: usize,
) -> Result<u64, String> {
    let (net, place) = numbering.states[number];
    let net = net as usize;
    let state = written.open(number as u32);
    let bits = |weight: Option<Weight>| weight.map(f32::to_bits);
    let weight = source.nets[net].tables.final_weight(place);
    if bits(weight) != bits(written.final_weight(state)) {
        return Err(format!("state {number} has another final weight"));
    }
    // A match asks for the arcs it takes without reading as symbol 0, never as
    // their own symbols; and it can ask for a symbol it has made up, which is
    // numbered past the alphabet's.
    let asked = |symbol: &usize| *symbol == 0 || source.unread.get(*symbol) != Some(&true);
    let mut checked = 0;
    for symbol in (0..=source.symbols.len()).filter(asked) {
        checked += 1;
        let symbol = symbol as SymbolNumber;
        let mut answered = written.arcs(state, symbol);
        let run = source.arcs_on(net, place, symbol);
        let same = (source.arcs(net, run)).all(|arc| {
            let expected = arc_record(&arc, numbering.number(net, arc.get_target()));
            (written.next(&mut answered))
                .is_some_and(|arc| arc_record(&arc, arc.get_target()) == expected)
        });
        if !same || written.next(&mut answered).is_some() {
            return Err(format!(
                "state {number} has other arcs on symbol {symbol}, or has them in another order"
            ));
        }
    }
    Ok(checked)
}

// [spec:hfst:sem:dhfst.tokeniser-source]
/// Writes the pmatch archive in `archive`, as `hfst pmatch2fst` writes one in
/// optimized lookup, as a DHFST tokeniser.
pub fn write_archive<A: AsRef<[u8]> + Send + 'static>(
    archive: A,
    options: &TokeniserOptions,
) -> crate::error::Result<WrittenTokeniser> {
    with_source(Bytes::from_owner(archive), |source| write(source, options))
}

/// Does `with` the archive in `archive`, whose tables are read in place.
fn with_source<T>(
    archive: Bytes,
    with: impl FnOnce(&Source<'_>) -> crate::error::Result<T>,
) -> crate::error::Result<T> {
    if crate::dhfst_header::has_magic(&archive) {
        return Err(unsupported("it is DHFST already"));
    }
    let mut head = &archive[..];
    let properties = PmatchContainer::parse_hfst3_header(&mut head)?;
    let header = TransducerHeader::read_from(&mut head)?;
    let symbols = read_symbols(head, header.symbol_count() as usize)?;
    let core = PmatchCore::from_bytes(archive)?;
    let nets: Vec<SourceNet<'_>> = (core.nets())
        .filter_map(|net| {
            Some(SourceNet {
                name: net.name.clone(),
                tables: SourceTables::Read(net.optimized()?),
            })
        })
        .collect();
    let names: Vec<&str> = nets.iter().map(|net| net.name.as_str()).collect();
    let uncompose = [&core.uncompose_left, &core.uncompose_right]
        .map(|net| net.as_deref().map(optimized_bytes));
    with(&Source {
        properties,
        symbols,
        unread: unread_symbols(&core.alphabet, &names),
        nets,
        uncompose,
    })
}

// [spec:hfst:sem:dhfst.tokeniser-source]
/// Writes the nets of an archive as [`crate::pmatch_compiler`] compiles them.
pub(crate) fn write_members(
    members: &[ArchiveMember],
    options: &TokeniserOptions,
) -> crate::error::Result<WrittenTokeniser> {
    let top = (members.first()).ok_or_else(|| unsupported("it has no nets"))?;
    let undoes = |member: &&ArchiveMember, side: &str| member.name.starts_with(side);
    let [left, right] = ["UNCOMPOSE LEFT", "UNCOMPOSE RIGHT"].map(|side| {
        (members.iter().rfind(|member| undoes(member, side)))
            .map(|member| optimized_bytes(&member.net))
    });
    let nets: Vec<SourceNet<'_>> = (members.iter())
        .filter(|member| !undoes(member, "UNCOMPOSE LEFT") && !undoes(member, "UNCOMPOSE RIGHT"))
        .map(|member| {
            Ok(SourceNet {
                name: member.name.clone(),
                tables: SourceTables::Compiled(member.net.weighted_tables()?),
            })
        })
        .collect::<crate::error::Result<_>>()?;
    let names: Vec<&str> = nets.iter().map(|net| net.name.as_str()).collect();
    let alphabet = top.net.get_alphabet();
    let pmatch = PmatchAlphabet::new_from_alphabet(alphabet, &mut PmatchCore::new());
    let source = Source {
        properties: top.properties.clone(),
        symbols: (alphabet.get_symbol_table().iter())
            .map(ToString::to_string)
            .collect(),
        unread: unread_symbols(&pmatch, &names),
        nets,
        uncompose: [left, right],
    };
    write(&source, options)
}

/// The names in an optimized-lookup alphabet, each ending with a NUL.
fn read_symbols(alphabet: &[u8], count: usize) -> crate::error::Result<Vec<String>> {
    let names: Vec<String> = (alphabet.split(|byte| *byte == 0).take(count))
        .map(|name| String::from_utf8(name.to_vec()))
        .collect::<Result<_, _>>()
        .map_err(|_| unsupported("a symbol is not UTF-8"))?;
    if names.len() == count {
        Ok(names)
    } else {
        Err(unsupported("its alphabet ends early"))
    }
}

/// `net` as an archive holds one after its HFST3 header.
pub(crate) fn optimized_bytes(net: &Transducer) -> Vec<u8> {
    let mut bytes = Vec::new();
    net.write(&mut bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_resolver::{FileResolver, MemoryFiles};
    use crate::hfst_data_types::ImplementationType;
    use crate::hfst_output_stream::HfstOutputStream;
    use crate::pmatch_compiler::{PmatchCompiler, write_archive};
    use hfst_openfst::StdVectorFst;

    fn archive(grammar: &str) -> Vec<u8> {
        let mut definitions = PmatchCompiler::<StdVectorFst>::new()
            .compile(grammar)
            .expect("the grammar compiles");
        let files = MemoryFiles::default();
        let sink = files.create("archive").expect("memory takes a file");
        let mut stream =
            HfstOutputStream::from_writer(sink, ImplementationType::HFST_OLW_TYPE, true)
                .expect("an optimized-lookup stream");
        write_archive(&mut definitions, &mut stream, false, &mut std::io::sink())
            .expect("the archive writes");
        stream.close();
        files.get("archive").expect("the archive was written")
    }

    fn records(bytes: &[u8], tag: [u8; 4]) -> std::ops::Range<usize> {
        let sections = crate::dhfst_header::parse_sections(
            bytes,
            DhfstType::Tokeniser,
            &[
                tag::SYMS,
                tag::PROP,
                tag::NETS,
                tag::READ,
                tag::STAT,
                tag::OWNS,
                tag::ROWS,
                tag::ARCS,
                tag::GRPS,
            ],
        )
        .expect("the file is whole");
        let found = sections.iter().find(|(t, _, _)| *t == tag);
        let &(_, start, end) = found.expect("the section is there");
        start + 8..end
    }

    // [spec:hfst:sem:dhfst.tokeniser-self-check/test]
    #[test]
    fn the_check_sees_any_other_answer() -> Result<(), String> {
        fn all_seen(unseen: crate::error::Result<Vec<String>>) -> Result<(), String> {
            match unseen.map_err(|e| e.to_string())?.as_slice() {
                [] => Ok(()),
                unseen => Err(format!("not seen: {unseen:?}")),
            }
        }
        /// The changes to a state, an arc or a group that the check let by.
        fn step() -> crate::error::Result<Vec<String>> {
            // Readings of one weight, whose order only a group's arcs say, and
            // letters that most states go on.
            let grammar = "Define TOP [{saw}:{see+V} | {saw}:{saw+N} | {saw}:{saw+V}::2 \
                           | [a|b|c|d|e|f|g|h|i|s|w]+] EndTag(w) ;\n";
            with_source(archive(grammar).into(), |source| {
                let numbering = Numbering::of(source)?;
                let whole = write(source, &TokeniserOptions::default())?.bytes;
                let mut unseen = Vec::new();
                for tag in [tag::STAT, tag::ARCS, tag::GRPS] {
                    for at in records(&whole, tag) {
                        let mut bytes = whole.clone();
                        bytes[at] ^= 1;
                        if check(source, &numbering, &bytes.into(), 1).is_ok() {
                            unseen.push(format!("byte {at}, in {tag:?}"));
                        }
                    }
                }
                Ok(unseen)
            })
        }
        all_seen(step())
    }
}

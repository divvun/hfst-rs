//! Choosing the rows a DHFST tokeniser's states borrow from
//! ([`crate::dhfst_tokeniser_writer`]).
//!
//! Many states of an analyser with patterns such as "any letters" repeat the
//! same arcs and differ in a few. States that repeat the same frequent
//! entries start out together; groups that are nearly alike are put on one
//! row; and each row is then set to what most of its states have, which is
//! the cheapest row for them. Nothing here decides what a state answers: a
//! state keeps, of its own, whatever its row would get wrong.

use std::collections::HashMap;

use crate::dhfst_tokeniser::{NO_ARCS, NO_ROW};

/// Entries of a state, sorted by symbol.
#[derive(Clone, Copy)]
pub(crate) struct Entries<'a> {
    pub(crate) symbols: &'a [u16],
    pub(crate) values: &'a [u32],
}

impl<'a> Entries<'a> {
    pub(crate) fn len(self) -> usize {
        self.symbols.len()
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = (u16, u32)> + 'a {
        self.symbols
            .iter()
            .copied()
            .zip(self.values.iter().copied())
    }
}

#[derive(Default)]
pub(crate) struct StateEntries {
    /// Where each state's entries start, and where the last one's end.
    starts: Vec<u32>,
    symbols: Vec<u16>,
    values: Vec<u32>,
}

impl StateEntries {
    pub(crate) fn push(&mut self, entries: impl Iterator<Item = (u16, u32)>) {
        if self.starts.is_empty() {
            self.starts.push(0);
        }
        for (symbol, value) in entries {
            self.symbols.push(symbol);
            self.values.push(value);
        }
        self.starts
            .push(u32::try_from(self.symbols.len()).unwrap_or(u32::MAX));
    }

    pub(crate) fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    /// How many entries the states have between them.
    pub(crate) fn total(&self) -> usize {
        self.symbols.len()
    }

    pub(crate) fn of(&self, state: usize) -> Entries<'_> {
        let range = self.starts[state] as usize..self.starts[state + 1] as usize;
        Entries {
            symbols: &self.symbols[range.clone()],
            values: &self.values[range],
        }
    }

    pub(crate) fn values_mut(&mut self) -> &mut [u32] {
        &mut self.values
    }
}

/// Rows, and which of them each state borrows from.
pub(crate) struct Rows {
    pub(crate) rows: Vec<Row>,
    /// A row of `rows` for each state, or [`NO_ROW`].
    pub(crate) of_state: Vec<u32>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) symbols: Vec<u16>,
    pub(crate) values: Vec<u32>,
}

impl Row {
    pub(crate) fn entries(&self) -> Entries<'_> {
        Entries {
            symbols: &self.symbols,
            values: &self.values,
        }
    }
}

/// Hands `visit` what a state must have of its own to answer as `state` while
/// it borrows from `row`: the entries that differ, and [`NO_ARCS`] for each
/// symbol only the row has arcs on. In order of symbol.
pub(crate) fn differences(state: Entries<'_>, row: Entries<'_>, mut visit: impl FnMut(u16, u32)) {
    let mut borrowed = row.iter().peekable();
    for (symbol, value) in state.iter() {
        while let Some((only_row, _)) = borrowed.next_if(|(s, _)| *s < symbol) {
            visit(only_row, NO_ARCS);
        }
        let same = borrowed.next_if(|(s, _)| *s == symbol);
        if same.is_none_or(|(_, v)| v != value) {
            visit(symbol, value);
        }
    }
    for (only_row, _) in borrowed {
        visit(only_row, NO_ARCS);
    }
}

fn difference_count(state: Entries<'_>, row: Entries<'_>) -> usize {
    let mut count = 0;
    differences(state, row, |_, _| count += 1);
    count
}

/// Bytes a state's own entry takes.
const OWN_ENTRY: usize = 6;
/// Bytes a row takes for each symbol that it or any other row has arcs on.
const ROW_ENTRY: usize = 4;
/// States with fewer entries keep them: a row would save next to nothing.
const FEWEST_TO_BORROW: usize = 8;
/// How many states have to repeat an entry for it to say which states are
/// alike.
const FREQUENT: u32 = 16;
/// Independent hashes that rows and states are looked up by. Two that share
/// two thirds of their entries agree on none of them once in six thousand
/// times.
const HASHES: usize = 8;
/// How many rows each hash keeps for one value.
const KEPT_PER_HASH: usize = 24;
/// How many rows a state is compared with.
const COMPARED: usize = 8;
/// Times the rows are set to what their states have and the states choose
/// again.
const ROUNDS: usize = 3;

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn entry_hash(symbol: u16, value: u32) -> u64 {
    mix((u64::from(symbol) << 32 | u64::from(value)).wrapping_add(0x9e37_79b9_7f4a_7c15))
}

/// The least of each hash over some entries: two lists of entries agree on
/// one as often as they share entries.
fn sketch(hashes: impl Iterator<Item = u64>) -> [u64; HASHES] {
    let mut least = [u64::MAX; HASHES];
    for hash in hashes {
        for (k, least) in least.iter_mut().enumerate() {
            *least = (*least).min(mix(
                hash ^ (k as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ));
        }
    }
    least
}

/// About how many states have each entry, by its hash. Entries that share a
/// place are counted together.
struct Counts(Vec<u32>);

impl Counts {
    const PLACES: usize = 1 << 22;

    fn of(entries: &StateEntries, states: &[u32]) -> Counts {
        let mut counts = vec![0u32; Self::PLACES];
        for &state in states {
            for (symbol, value) in entries.of(state as usize).iter() {
                let place = entry_hash(symbol, value) as usize % Self::PLACES;
                counts[place] = counts[place].saturating_add(1);
            }
        }
        Counts(counts)
    }

    /// How many of `symbols` some entry that many states have is on.
    fn columns(&self, entries: &StateEntries, states: &[u32], symbols: usize) -> usize {
        let mut used = vec![false; symbols];
        for &state in states {
            for (symbol, value) in entries.of(state as usize).iter() {
                used[symbol as usize] |= self.is_frequent(entry_hash(symbol, value));
            }
        }
        used.into_iter().filter(|used| *used).count()
    }

    fn is_frequent(&self, hash: u64) -> bool {
        self.0[hash as usize % Self::PLACES] >= FREQUENT
    }

    /// The hashes of the entries many states have, or of all of them if none
    /// is.
    fn frequent(&self, entries: Entries<'_>) -> Vec<u64> {
        let hashes = || entries.iter().map(|(s, v)| entry_hash(s, v));
        let frequent: Vec<u64> = hashes().filter(|hash| self.is_frequent(*hash)).collect();
        if frequent.is_empty() {
            hashes().collect()
        } else {
            frequent
        }
    }
}

#[derive(Default)]
struct RowIndex(HashMap<(usize, u64), Vec<u32>>);

impl RowIndex {
    fn insert(&mut self, sketch: &[u64; HASHES], row: u32) {
        for (k, hash) in sketch.iter().enumerate() {
            let rows = self.0.entry((k, *hash)).or_default();
            if rows.len() < KEPT_PER_HASH {
                rows.push(row);
            }
        }
    }

    /// The rows that agree on the most hashes, those first.
    fn alike(&self, sketch: &[u64; HASHES]) -> Vec<u32> {
        let mut found: Vec<u32> = (sketch.iter().enumerate())
            .filter_map(|(k, hash)| self.0.get(&(k, *hash)))
            .flatten()
            .copied()
            .collect();
        found.sort_unstable();
        let mut counted: Vec<(usize, u32)> = (found.chunk_by(|a, b| a == b))
            .map(|same| (same.len(), same[0]))
            .collect();
        counted.sort_unstable_by_key(|&(agreed, row)| (std::cmp::Reverse(agreed), row));
        counted.truncate(COMPARED);
        counted.into_iter().map(|(_, row)| row).collect()
    }
}

struct Choice<'a> {
    entries: &'a StateEntries,
    counts: Counts,
    /// The states that may borrow.
    states: Vec<u32>,
    rows: Vec<Row>,
    /// A row for each of `states`.
    chosen: Vec<u32>,
    /// How many symbols some row has arcs on, or may come to have.
    columns: usize,
}

/// Rows for `entries`, whose symbols are below `symbols`.
// [spec:hfst:sem:dhfst.tokeniser-rows]
pub(crate) fn choose(entries: &StateEntries, symbols: usize) -> Rows {
    let states: Vec<u32> = (0..entries.len() as u32)
        .filter(|state| entries.of(*state as usize).len() >= FEWEST_TO_BORROW)
        .collect();
    let counts = Counts::of(entries, &states);
    let mut choice = Choice {
        columns: counts.columns(entries, &states, symbols),
        counts,
        entries,
        chosen: vec![NO_ROW; states.len()],
        states,
        rows: Vec::new(),
    };
    choice.start();
    for _ in 0..ROUNDS {
        choice.settle_rows(symbols);
        choice.choose_again();
    }
    choice.settle_rows(symbols);
    choice.drop_poor_rows();
    choice.choose_again();
    choice.finish()
}

impl Choice<'_> {
    fn of(&self, k: usize) -> Entries<'_> {
        self.entries.of(self.states[k] as usize)
    }

    /// Groups the states with the same frequent entries, and gives each group
    /// the row nearest to it, or one of its own where that is cheaper.
    fn start(&mut self) {
        let mut groups: HashMap<(u64, usize), Vec<u32>> = HashMap::new();
        for k in 0..self.states.len() {
            let frequent = self.counts.frequent(self.of(k));
            let signature = (frequent.iter()).fold(0u64, |sum, hash| sum.wrapping_add(mix(*hash)));
            (groups.entry((signature, frequent.len())).or_default()).push(k as u32);
        }
        let mut groups: Vec<Vec<u32>> = groups.into_values().collect();
        groups.sort_unstable_by_key(|members| {
            let size = members.len() * self.of(members[0] as usize).len();
            (std::cmp::Reverse(size), members[0])
        });
        let mut index = RowIndex::default();
        for members in groups {
            let first = self.of(members[0] as usize);
            let sketch = sketch(self.counts.frequent(first).into_iter());
            let nearest = self.nearest(first, &index.alike(&sketch));
            let borrowed = nearest.filter(|&(_, differences)| {
                members.len() * OWN_ENTRY * differences <= ROW_ENTRY * self.columns
            });
            let row = borrowed.map_or(self.rows.len() as u32, |(row, _)| row);
            if borrowed.is_none() {
                let row_entries = Row {
                    symbols: first.symbols.to_vec(),
                    values: first.values.to_vec(),
                };
                self.rows.push(row_entries);
                index.insert(&sketch, row);
            }
            for k in members {
                self.chosen[k as usize] = row;
            }
        }
    }

    /// The row of `rows` with the fewest differences from `state`, and how
    /// many those are.
    fn nearest(&self, state: Entries<'_>, rows: &[u32]) -> Option<(u32, usize)> {
        (rows.iter())
            .map(|&row| {
                let row_entries = self.rows[row as usize].entries();
                (row, difference_count(state, row_entries))
            })
            .min_by_key(|&(_, differences)| differences)
    }

    /// Sets each row to the entries more than half of its states have.
    fn settle_rows(&mut self, symbols: usize) {
        let mut members: Vec<Vec<u32>> = vec![Vec::new(); self.rows.len()];
        for (k, &row) in self.chosen.iter().enumerate() {
            if row != NO_ROW {
                members[row as usize].push(k as u32);
            }
        }
        // By symbol: the value ahead so far, and by how much, which leaves
        // the value that more than half have, if one is; then how many have
        // it.
        let mut ahead = vec![(NO_ARCS, 0u32); symbols];
        let mut have = vec![0u32; symbols];
        for (row, members) in members.iter().enumerate() {
            ahead.fill((NO_ARCS, 0));
            have.fill(0);
            for &k in members {
                for (symbol, value) in self.of(k as usize).iter() {
                    let ahead = &mut ahead[symbol as usize];
                    match ahead {
                        (candidate, lead) if *candidate == value => *lead += 1,
                        (_, 0) => *ahead = (value, 1),
                        (_, lead) => *lead -= 1,
                    }
                }
            }
            for &k in members {
                for (symbol, value) in self.of(k as usize).iter() {
                    have[symbol as usize] += u32::from(ahead[symbol as usize].0 == value);
                }
            }
            let mut settled = Row::default();
            for symbol in 0..symbols {
                if 2 * have[symbol] as usize > members.len() {
                    settled.symbols.push(symbol as u16);
                    settled.values.push(ahead[symbol].0);
                }
            }
            self.rows[row] = settled;
        }
    }

    /// Moves each state to the nearest row, or to none.
    fn choose_again(&mut self) {
        let mut index = RowIndex::default();
        for (row, entries) in self.rows.iter().enumerate() {
            if !entries.symbols.is_empty() {
                let hashes = entries.entries().iter().map(|(s, v)| entry_hash(s, v));
                index.insert(&sketch(hashes), row as u32);
            }
        }
        for k in 0..self.states.len() {
            let state = self.of(k);
            let mut rows = index.alike(&sketch(self.counts.frequent(state).into_iter()));
            if self.chosen[k] != NO_ROW {
                rows.push(self.chosen[k]);
            }
            self.chosen[k] = self.worthwhile(state, &rows);
        }
    }

    /// The nearest of `rows`, or none if the state is as small without.
    fn worthwhile(&self, state: Entries<'_>, rows: &[u32]) -> u32 {
        (self.nearest(state, rows))
            .filter(|&(_, differences)| differences < state.len())
            .map_or(NO_ROW, |(row, _)| row)
    }

    /// Takes away the rows that cost more than they save. Their states go
    /// without.
    fn drop_poor_rows(&mut self) {
        let mut symbols: Vec<u16> = (self.rows.iter())
            .flat_map(|row| row.symbols.iter().copied())
            .collect();
        symbols.sort_unstable();
        symbols.dedup();
        self.columns = symbols.len();
        let mut saved = vec![0usize; self.rows.len()];
        for (k, &row) in self.chosen.iter().enumerate() {
            if row != NO_ROW {
                let state = self.of(k);
                let differences = difference_count(state, self.rows[row as usize].entries());
                saved[row as usize] += OWN_ENTRY * state.len().saturating_sub(differences);
            }
        }
        for (row, saved) in saved.into_iter().enumerate() {
            if saved <= ROW_ENTRY * self.columns {
                self.rows[row] = Row::default();
            }
        }
        for k in 0..self.states.len() {
            if self.chosen[k] != NO_ROW {
                self.chosen[k] = self.worthwhile(self.of(k), &[self.chosen[k]]);
            }
        }
    }

    /// The rows some state borrows from, numbered as the states first do.
    fn finish(mut self) -> Rows {
        let mut of_state = vec![NO_ROW; self.entries.len()];
        let mut numbers = vec![NO_ROW; self.rows.len()];
        let mut rows: Vec<Row> = Vec::new();
        for (&state, &chosen) in self.states.iter().zip(&self.chosen) {
            if chosen == NO_ROW {
                continue;
            }
            let number = &mut numbers[chosen as usize];
            if *number == NO_ROW {
                *number = rows.len() as u32;
                rows.push(std::mem::take(&mut self.rows[chosen as usize]));
            }
            of_state[state as usize] = *number;
        }
        Rows { rows, of_state }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(of: &[(u16, u32)]) -> Row {
        Row {
            symbols: of.iter().map(|(symbol, _)| *symbol).collect(),
            values: of.iter().map(|(_, value)| *value).collect(),
        }
    }

    // [spec:hfst:sem:dhfst.tokeniser-rows/test]
    #[test]
    fn differences_restore_the_state() -> Result<(), String> {
        fn blocked_or_kept(own: Vec<(u16, u32)>) -> Result<(), String> {
            let expected = [
                (0, NO_ARCS),
                (1, 10),
                (4, 40),
                (7, NO_ARCS),
                (9, 90),
                (12, NO_ARCS),
            ];
            if own == expected {
                Ok(())
            } else {
                Err(format!("{own:?}"))
            }
        }
        fn step() -> Vec<(u16, u32)> {
            let state = entries(&[(1, 10), (3, 30), (4, 40), (9, 90)]);
            let row = entries(&[(0, 5), (3, 30), (4, 41), (7, 70), (12, 1)]);
            let mut own = Vec::new();
            differences(state.entries(), row.entries(), |symbol, value| {
                own.push((symbol, value));
            });
            own
        }
        blocked_or_kept(step())
    }

    /// Rows as their entries, and the row of each state.
    struct Chosen {
        rows: Vec<Vec<(u16, u32)>>,
        of_state: Vec<u32>,
    }

    fn chosen(states: &StateEntries, symbols: usize) -> Chosen {
        let Rows { rows, of_state } = choose(states, symbols);
        Chosen {
            rows: rows
                .iter()
                .map(|row| row.entries().iter().collect())
                .collect(),
            of_state,
        }
    }

    fn kind(k: u32) -> impl Iterator<Item = (u16, u32)> {
        (0..40u16).map(move |s| (s, 1000 * k + u32::from(s)))
    }

    // [spec:hfst:sem:dhfst.tokeniser-rows/test]
    #[test]
    fn rows_have_what_most_states_have() -> Result<(), String> {
        fn one_row_a_kind(Chosen { rows, of_state }: Chosen) -> Result<(), String> {
            let expected = [0, 1].map(|k| kind(k).collect::<Vec<_>>());
            let borrowed: Vec<u32> = (0..400).map(|n| n % 2).chain([NO_ROW]).collect();
            if rows == expected && of_state == borrowed {
                Ok(())
            } else {
                Err(format!("{rows:?} for {of_state:?}"))
            }
        }
        /// Two hundred states of each of two kinds, which differ from their
        /// kind on a symbol of their own, and one too small to borrow.
        fn step() -> Chosen {
            let mut states = StateEntries::default();
            for n in 0..400u16 {
                let own = n % 40;
                states.push(kind(u32::from(n % 2)).map(|(s, v)| (s, if s == own { 7 } else { v })));
            }
            states.push((0..7).map(|s| (s, u32::from(s))));
            chosen(&states, 50)
        }
        one_row_a_kind(step())
    }

    // [spec:hfst:sem:dhfst.tokeniser-rows/test]
    #[test]
    fn rows_dearer_than_their_states_go() -> Result<(), String> {
        fn none_borrows(Chosen { rows, of_state }: Chosen) -> Result<(), String> {
            if rows.is_empty() && of_state == [NO_ROW; 20] {
                Ok(())
            } else {
                Err(format!("{} rows for {of_state:?}", rows.len()))
            }
        }
        /// No two states have a symbol in common, so every row would have a
        /// cell for each symbol of the other states.
        fn step() -> Chosen {
            let mut states = StateEntries::default();
            for n in 0..20u16 {
                states.push((30 * n..30 * n + 30).map(|s| (s, u32::from(s))));
            }
            chosen(&states, 600)
        }
        none_borrows(step())
    }
}
